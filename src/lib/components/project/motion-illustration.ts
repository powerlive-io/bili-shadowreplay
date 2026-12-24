// Keep the SVG contours, paint order and timing in sync with cover/motion/illustration.rs.
// Only fixed contours are cached: no frame, object transform or playhead state is retained.
const paths = new Map<string, Path2D>();
function path(d: string) {
  let shape = paths.get(d);
  if (!shape) {
    shape = new Path2D(d);
    paths.set(d, shape);
  }
  return shape;
}

const palettes = {
  orbit: {
    ink: "#fff9e9", light: "#f6ffff", rim: "#85e3ff", mid: "#4999ff", deep: "#244bb0", night: "#101c55",
    green: "#8be9ac", forest: "#21ae97", sand: "#ffe09a", hot: "#ff754e", rust: "#ad304e",
    spectrum: ["#ff6059", "#ff983e", "#ffe473", "#8ff696", "#42efff", "#489aff", "#a189ff"],
  },
  paper: {
    ink: "#232b35", light: "#fff7dc", rim: "#9ed8cf", mid: "#4798a2", deep: "#21586a", night: "#192936",
    green: "#e4ca73", forest: "#9eae62", sand: "#f7bf79", hot: "#d34428", rust: "#912938",
    spectrum: ["#c22e21", "#e86523", "#eea627", "#74a54b", "#149485", "#216b99", "#64487a"],
  },
  signal: {
    ink: "#f3ffe9", light: "#edffda", rim: "#5effd1", mid: "#19ba99", deep: "#08766e", night: "#063939",
    green: "#d3fa70", forest: "#77ce51", sand: "#ffeb80", hot: "#dcff53", rust: "#629e28",
    spectrum: ["#ff7964", "#ffb550", "#f4fc60", "#adff65", "#4affba", "#38e6f3", "#859aff"],
  },
};

type Point = [number, number];
type Paint = string | CanvasGradient;
const turn = Math.PI * 2;
const unit = (t: number) => Math.min(1, Math.max(0, t));

export function drawIllustration(ctx: CanvasRenderingContext2D, preset: string, theme: string, progress: number) {
  const paper = theme === "paper", signal = theme === "signal";
  const p = paper ? palettes.paper : signal ? palettes.signal : palettes.orbit;
  const edge = paper ? p.ink : p.rim;
  const t = unit(progress);
  const opacity = ctx.globalAlpha;

  function fill(d: string | Path2D, color: Paint, alpha = 1) {
    ctx.globalAlpha = opacity * alpha;
    ctx.fillStyle = color;
    ctx.fill(typeof d === "string" ? path(d) : d);
  }
  function stroke(d: string | Path2D, color: Paint, width: number, alpha = 1) {
    ctx.globalAlpha = opacity * alpha;
    ctx.strokeStyle = color;
    ctx.lineWidth = width;
    ctx.stroke(typeof d === "string" ? path(d) : d);
  }
  function disc(x: number, y: number, r: number) {
    const d = new Path2D();
    d.arc(x, y, r, 0, turn);
    return d;
  }
  function dot(x: number, y: number, r: number, color: Paint, alpha = 1) {
    fill(disc(x, y, r), color, alpha);
  }
  function ramp(g: CanvasGradient, a: string, b: string, c: string) {
    g.addColorStop(0, a);
    g.addColorStop(0.5, b);
    g.addColorStop(1, c);
    return g;
  }
  function sphere(r: number, a: string, b: string, c: string) {
    const x = -0.48 * r, y = -0.58 * r;
    dot(0, 0, r, ramp(ctx.createRadialGradient(x, y, 0, x, y, r * 1.68), a, b, c));
  }
  function local(x: number, y: number, degrees = 0) {
    ctx.save();
    ctx.translate(x, y);
    if (degrees) ctx.rotate(degrees * Math.PI / 180);
  }
  // A cut-paper hatch on cream, a finer luminous screen on dark backgrounds.
  function texture(d: string, color: string) {
    ctx.save();
    ctx.clip(path(d));
    const h = new Path2D();
    for (let x = -680; x <= 420; x += paper ? 12 : 17) {
      h.moveTo(x, 360);
      h.lineTo(x + 480, -360);
    }
    stroke(h, color, paper ? 4 : 2, paper ? 0.48 : 0.23);
    ctx.restore();
  }
  function spark(x: number, y: number, r: number, color: string) {
    local(x, y);
    ctx.scale(r / 40, r / 40);
    fill(signal ? "M-29 -4H-5V-34H5V-4H29V4H5V34H-5V4H-29Z"
      : "M0 -40Q3 -4 32 0Q3 4 0 40Q-3 4 -32 0Q-3 -4 0 -40", color);
    ctx.restore();
  }
  function sky(stars: number[][]) {
    for (const [x, y, size] of stars) {
      if (size > 10) spark(x, y, size, p.ink);
      else dot(x, y, size, size > 6 ? p.hot : p.ink, 0.85);
    }
    if (signal) stroke("M65 130V65H130M870 935H935V870M890 65H935V110M65 890V935H110", p.mid, 5);
  }

  function moon() {
    local(216, 219);
    ctx.save();
    ctx.clip(disc(0, 0, 157));
    const rock = paper ? p.sand : p.rim;
    sphere(157, p.light, paper ? p.light : rock, p.deep);
    fill("M-173 -51Q-128 -46 -102 -73C-77 -96 -44 -70 -36 -48S11 -35 15 -8Q19 29 -33 24C-80 18 -63 84 -117 64L-169 37ZM-54 -158Q-31 -96 3 -111C45 -124 24 -66 57 -65L122 -114Z", p.mid, 0.48);
    fill("M30 -91C64 -96 60 -68 84 -49S121 3 94 28C60 60 8 28 25 5S17 -83 30 -91M-121 93Q-46 71 -16 158L-102 132Z", p.deep, 0.39);
    fill("M-42 43L-112 -7 -37 30 -51 -72 -21 33 43 -25 -11 45 94 64 -15 59 12 144 -32 72 -78 117 -50 63 -119 79Z", p.light, 0.8);
    for (const [x, y, size, angle, squash] of [
      [-89, -76, 23, -45, 0.63], [-12, -100, 12, -12, 0.69], [39, -48, 26, 34, 0.9],
      [-105, 8, 15, 80, 0.7], [-34, 50, 32, 15, 0.94], [15, 12, 9, 0, 1],
      [45, 91, 20, -32, 0.71], [-68, 94, 10, 40, 0.75], [105, 22, 17, -65, 0.79],
    ]) {
      local(x, y, angle);
      ctx.scale(size / 32, squash * size / 32);
      fill("M-34 -3C-30 -46 28 -43 34 -5Q37 31 3 34Q-32 36 -34 -3", p.light);
      dot(0, -2, 28, p.deep);
      fill("M-23 11C-27 -9 4 -29 23 -16Q36 6 10 22Q-13 30 -23 11", rock);
      fill("M-17 14Q9 22 23 1Q11 35 -17 14M-7 5L0 -6 8 5Z", p.light);
      ctx.restore();
    }
    fill("M13 -163Q93 -112 75 -55Q98 -14 74 6Q71 47 28 69Q27 92 -7 98Q-56 129 -132 93L-76 174H168V-164Z", p.night, 0.66);
    texture("M36 -161C174 -14 49 161 -111 116L30 173H171V-165Z", p.rim);
    ctx.restore();
    stroke(disc(0, 0, 157), edge, paper ? 6 : 4);
    stroke("M-152 -30A155 155 0 0 1 -18 -154", p.light, 6);
    ctx.restore();
  }

  function earth() {
    local(660, 660);
    stroke(disc(0, 0, 282), p.mid, 24, 0.26);
    ctx.save();
    ctx.clip(disc(0, 0, 280));
    sphere(280, p.rim, p.mid, p.deep);
    fill("M-298 -132Q-141 -30 -16 -64T302 -112V-84Q65 2 -47 -34T-300 -82ZM-288 30Q-100 111 36 67T292 33V78Q62 135 -83 115T-288 58Z", p.deep, 0.3);
    // Atlantic-facing hemisphere: continental shelf, land, forest and desert.
    const land = "M-45 -63L-6 -78 10 -61 44 -60 62 -40 85 6 109 3 95 29 75 43 80 61 63 79 60 102 31 139 7 141 -3 111 -2 89 -20 64 -22 35 -45 24 -77 27 -99 1 -91 -29 -72 -41 -66 -57ZM-73 -80L-69 -100 -49 -102 -53 -115 -35 -119 -22 -139 -3 -134 19 -149 1 -167 -22 -150 -27 -164 -7 -195 18 -202 45 -181 85 -184 110 -206 202 -207 294 -133 272 -42 247 -27 220 -47 207 -16 188 -38 191 -59 173 -55 150 -16 135 -23 120 -56 98 -61 113 -39 87 -20 67 -52 41 -76 21 -80 10 -93 3 -80 -6 -81 -28 -101 -41 -91 -52 -75ZM-304 -5L-241 3 -222 22 -194 32 -183 59 -154 69 -165 95 -198 116 -211 159 -239 169 -266 122 -253 82 -286 68ZM-204 -204L-154 -254 -88 -254 -72 -232 -100 -208 -117 -172 -141 -163 -152 -197ZM92 74L106 59 101 96 90 104 87 93ZM-65 -121L-77 -127 -66 -148 -55 -132ZM201 144L219 102 242 95 264 72 249 158 224 174Z";
    stroke(land, p.rim, 10, 0.55);
    fill(land, p.green);
    fill("M-91 -27L-71 -43 -42 -43 -34 -58 -11 -67 8 -53 39 -54 52 -37 69 -2 43 -4 15 6 -16 -8 -45 0 -71 -11ZM88 -131L157 -163 193 -142 165 -119 112 -101 78 -108Z", p.sand);
    fill("M-78 25L-92 6 -58 12 -27 5 -6 20 25 13 53 28 37 64 8 75 -11 56 -22 32 -43 20ZM-244 19L-212 37 -189 56 -194 85 -223 94 -243 62ZM31 -166L99 -175 124 -151 74 -143 58 -122 14 -123ZM207 -59L240 -79 258 -61 246 -36 218 -49 206 -22Z", p.forest);
    stroke("M40 -49L28 -22 34 -9 25 8M-26 -110L-12 -98 -9 -86M141 -46L153 -59 173 -58", p.mid, 3);
    // Tapered, discontinuous cloud bands and a spiral over open water.
    fill("M-267 -124Q-164 -228 -39 -211Q-107 -208 -130 -190Q-67 -203 -12 -182Q-108 -198 -170 -162L-153 -178Q-201 -165 -267 -124M-223 -72Q-137 -131 -30 -126Q-158 -101 -223 -72M26 -241Q102 -231 180 -173Q127 -208 43 -209L77 -220Z", p.light, 0.92);
    fill("M-299 -34C-231 -76 -218 -26 -170 -39Q-123 -56 -140 -66Q-154 -75 -172 -54Q-157 -93 -124 -77C-83 -52 -173 -8 -207 -22Q-263 -49 -299 -34M-201 -66Q-167 -112 -102 -86Q-153 -99 -201 -66M-169 -9Q-105 -25 -112 -57Q-91 -16 -169 -9M94 -98Q162 -131 278 -94Q230 -100 205 -96L234 -87Q145 -109 94 -98", p.light);
    fill("M-290 70Q-193 49 -88 93C-39 113 -16 102 11 91Q-18 123 -72 112L-47 126Q-152 77 -290 70M-220 132Q-111 125 -32 172Q-109 141 -220 132M-173 180Q-49 223 71 161Q35 195 9 199Q72 197 178 158Q14 262 -173 180M111 75Q168 0 282 14Q191 27 111 75M173 72Q241 32 290 40L289 69Q249 54 173 72", p.light, 0.9);
    fill("M68 -292C215 -137 124 164 -169 230L-58 297H300V-297Z", p.night, 0.38);
    fill("M168 -243C289 -36 152 226 -120 262L15 299H299V-245Z", p.night, 0.54);
    texture("M90 -293C246 -109 130 186 -163 238L23 302H301V-293Z", p.rim);
    ctx.restore();
    stroke(disc(0, 0, 280), edge, paper ? 7 : 5);
    stroke("M-266 -77A277 277 0 0 1 129 -245", p.light, 9);
    ctx.restore();
  }

  function flight() {
    sky([[64, 467, 4], [310, 455, 6], [233, 590, 32], [451, 110, 4], [510, 266, 45],
      [650, 147, 8], [823, 98, 5], [898, 242, 26], [756, 253, 5], [237, 906, 6], [85, 838, 25]]);
    stroke("M389 249A176 176 0 0 0 261 49M565 358A317 317 0 0 1 954 545M355 563A320 320 0 0 0 345 713", edge, 3, 0.68);
    dot(861, 415, 12, p.hot);
    moon();
    earth();
    // Exact prefix of the cubic, including its tangent at the playhead.
    const u = 1 - t;
    const position = (s: number): Point => {
      const v = 1 - s;
      return [148 * v ** 3 + 90 * v * v * s + 468 * v * s * s + 410 * s ** 3,
        360 * v ** 3 + 1836 * v * v * s + 2625 * v * s * s + 786 * s ** 3];
    };
    for (let i = 1; i < 33; i++) dot(...position(i / 33), 4, edge, 0.65);
    for (const [x, y] of [[148, 360], [410, 786]]) {
      dot(x, y, 14, p.night);
      dot(x, y, 9, p.light);
    }
    const [x, y] = position(t);
    if (t > 0) {
      const d = new Path2D();
      d.moveTo(148, 360);
      d.bezierCurveTo(148 - 118 * t, 360 + 252 * t, 148 * u * u + 60 * u * t + 156 * t * t,
        360 * u * u + 1224 * u * t + 875 * t * t, x, y);
      stroke(d, p.hot, 28, 0.15);
      stroke(d, p.hot, 12);
      stroke(d, p.light, 4);
    }
    dot(x, y, 49, p.hot, 0.2);
    dot(x, y, 34, p.hot, 0.4);
    dot(x, y, 23, p.hot);
    dot(x, y, 14, p.light);
    spark(x, y, 40, p.light);
  }

  function rings(front: boolean) {
    ctx.save();
    if (!front) ctx.scale(1, -1);
    const band = "M-482 0C-482 202 482 202 482 0H389C389 126 -389 126 -389 0Z";
    fill(band, ramp(ctx.createLinearGradient(-482, 0, 482, 0), p.mid, paper ? p.hot : p.light, p.mid));
    fill("M-468 0C-468 189 468 189 468 0H444C444 171 -444 171 -444 0Z", paper ? p.sand : p.rim);
    stroke("M-482 0C-482 202 482 202 482 0M-389 0C-389 126 389 126 389 0", edge, 4);
    stroke("M-435 0C-435 163 435 163 435 0", p.night, 6);
    stroke("M-503 0C-503 224 503 224 503 0M-363 0C-363 106 363 106 363 0", edge, 3);
    stroke("M-450 0C-450 177 450 177 450 0", p.light, 3, 0.8);
    if (front) fill("M-448 51Q-360 138 -83 142Q-336 125 -448 51", p.light);
    ctx.restore();
  }

  function giant() {
    local(500, 500, -32);
    rings(false);
    ctx.save();
    ctx.clip(disc(0, 0, 322));
    sphere(322, p.light, paper ? p.sand : p.mid, p.deep);
    fill("M-280 -257Q-38 -128 292 -253V-189Q-18 -80 -287 -197ZM-344 -151C-166 -55 -112 -115 -32 -82S223 -85 345 -146V-101Q4 25 -335 -106Z", p.deep, 0.8);
    fill("M-299 -216Q-75 -97 282 -207Q-15 -70 -299 -216M-336 -51C-221 -1 -121 -39 -24 -12Q85 12 339 -68L336 -14Q184 27 79 18C-81 6 -192 54 -338 -20Z", p.light, 0.84);
    fill("M-323 2C-152 77 -79 3 21 40S245 28 336 -18V75Q-12 174 -334 64ZM-284 175Q-40 286 284 165Q31 329 -284 175", paper ? p.hot : p.rim, 0.86);
    fill("M-324 23Q-188 64 -121 45C-41 18 -36 70 85 61Q32 81 -55 59C-127 40 -126 100 -324 23M-298 183Q-146 255 182 211Q-114 277 -298 183", p.deep);
    stroke("M-265 -263Q-12 -143 275 -273M-334 -170Q-105 -93 44 -115M-312 -80Q-81 -6 274 -86M-286 156Q-143 221 240 174M-174 245Q20 299 224 222", p.light, 5, 0.8);
    stroke("M-179 -245Q-78 -197 125 -233M-302 -20Q-172 13 -101 -13M-330 86Q-119 158 285 83M-102 262Q66 294 212 229", p.deep, 9, 0.7);
    // A lenticular storm shearing into the adjacent jet stream.
    fill("M-251 -147C-149 -120 -164 -191 -71 -149C-28 -126 -67 -86 67 -106Q-20 -75 -68 -93C-134 -113 -177 -74 -251 -147", p.light);
    fill("M-187 -130C-136 -129 -155 -168 -91 -143Q-40 -113 -111 -105Q-162 -99 -187 -130", p.hot);
    fill("M-155 -127Q-122 -148 -96 -122Q-125 -109 -155 -127", p.rust);
    fill("M121 -322C289 -70 74 219 -242 229L-32 340H346V-340Z", p.night, 0.43);
    fill("M204 -277C331 -51 125 240 -168 278L127 345H339V-321Z", p.night, 0.51);
    texture("M156 -322C309 -48 79 242 -218 246L-31 340H338V-331Z", p.rim);
    stroke("M-455 41C-455 224 455 224 455 41", p.night, 40, 0.56);
    ctx.restore();
    stroke(disc(0, 0, 322), edge, paper ? 8 : 4);
    stroke("M-285 -143A319 319 0 0 1 60 -313", p.light, 7);
    rings(true);
    ctx.restore();
  }

  function orbit() {
    sky([[112, 198, 38], [275, 105, 5], [77, 406, 5], [614, 91, 8], [851, 181, 22],
      [905, 589, 5], [685, 896, 34], [453, 934, 4], [132, 851, 8], [343, 843, 5]]);
    function pass(front: boolean) {
      local(500, 500, 34);
      for (let i = 0; i < 72; i++) {
        const a = (front ? 0 : Math.PI) + i * Math.PI / 72;
        dot(467 * Math.cos(a), 224 * Math.sin(a), 2.7, edge, 0.66);
      }
      for (const [a, size] of [[turn * t + 0.32, 45], [turn * t + 0.32 + Math.PI, 20]]) {
        const depth = Math.sin(a);
        if ((depth >= 0) !== front) continue;
        local(467 * Math.cos(a), 224 * depth, -34);
        const scale = size * (1 + 0.25 * depth) / 45;
        ctx.scale(scale, scale);
        sphere(45, p.sand, p.hot, p.rust);
        fill("M-40 20Q27 36 32 -31A45 45 0 0 1 -40 20", p.rust, 0.8);
        stroke(disc(0, 0, 45), paper ? p.ink : p.light, 4);
        stroke("M-36 -7Q-29 -32 -7 -35", p.light, 6);
        dot(-12, 2, 10, p.rust, 0.58);
        dot(6, -16, 5, p.rust, 0.62);
        ctx.restore();
      }
      ctx.restore();
    }
    pass(false);
    giant();
    pass(true);
  }

  function prism() {
    sky([[103, 363, 6], [233, 158, 33], [620, 105, 5], [817, 178, 35], [915, 252, 7],
      [329, 903, 6], [567, 890, 27], [824, 820, 5]]);
    stroke(disc(446, 493, 393), edge, 3, 0.36);
    for (let i = 0; i < 96; i++) {
      local(446, 493, i * 3.75);
      stroke(i % 4 ? "M0 -391V-384" : "M0 -401V-376", edge, i % 4 ? 3 : 5, 0.68);
      ctx.restore();
    }
    const front = "M400 169L94 781H706Z";
    const side = "M400 169L494 104 800 716 706 781Z";
    const base = "M94 781L188 716H800L706 781Z";
    fill(side, ramp(ctx.createLinearGradient(510, 155, 745, 730), p.light, p.mid, p.deep), 0.82);
    fill(front, ramp(ctx.createLinearGradient(200, 285, 543, 791), p.rim, p.mid, p.deep), 0.53);
    fill(base, p.mid, 0.63);
    fill("M400 169L494 104 188 716 94 781Z", p.rim, 0.37);
    fill("M494 104L706 781 800 716Z", p.deep, 0.43);
    fill("M400 169L334 601 188 716 94 781ZM706 781L334 601 494 104Z", p.light, 0.19);
    fill("M400 169L435 239 401 205 122 750 94 781ZM188 716L510 744 94 781ZM494 104L800 716 768 679Z", p.light, 0.8);
    fill("M188 716L334 601 706 781 527 741Z", p.rim, 0.52);
    fill("M334 601L412 325 361 590 552 693Z", p.light, 0.32);
    stroke("M494 104L188 716H800M334 601L494 104M188 716L334 601 706 781", p.light, 3, 0.76);
    stroke(side, edge, 5);
    stroke(base, edge, 4);
    stroke(front, paper ? p.ink : p.light, 7);
    stroke("M400 169L494 104 568 252M94 781H355", p.light, 5);

    // The incoming wave reaches the left face at 24%; each colour then
    // passes through its own point on the right face x = 400 + (y-169)/2.
    const input = unit(t / 0.24);
    const beam = new Path2D();
    beam.moveTo(56, 615);
    beam.lineTo(56 + 190 * input, 615 - 138 * input);
    stroke(beam, paper ? p.hot : p.rim, 32, 0.24);
    stroke(beam, paper ? p.hot : p.light, 13);
    stroke(beam, p.light, 5);
    for (let i = 0; i < p.spectrum.length; i++) {
      const s = t - 0.24 - i * 0.025;
      if (s <= 0) continue;
      const inside = unit(s / 0.25), outside = unit((s - 0.25) / 0.3);
      const y = 393 + 24 * i;
      const x = 400 + (y - 169) / 2;
      const endY = 290 + 76 * i;
      const ray = new Path2D();
      ray.moveTo(246, 477);
      ray.lineTo(246 + (x - 246) * inside, 477 + (y - 477) * inside);
      if (outside > 0) {
        ray.lineTo(x + (946 - x) * outside, y + (endY - y) * outside);
        ray.lineTo(x + 11 + (935 - x) * outside, y + 22 + (endY + 40 - y) * outside);
      }
      ray.lineTo(246 + (x + 11 - 246) * inside, 477 + (y + 22 - 477) * inside);
      ray.closePath();
      fill(ray, p.spectrum[i]);
      if (outside > 0) dot(x + 5.5, y + 11, 6, p.light, 0.88);
    }
    if (t >= 0.24) {
      dot(246, 477, 36, p.light, 0.19);
      spark(246, 477, 57, p.light);
      dot(246, 477, 10, p.light);
    }
    spark(494, 104, 38, paper ? p.hot : p.light);
    spark(706, 781, 27, p.light);
  }

  ctx.save();
  ctx.lineCap = "round";
  ctx.lineJoin = "round";
  ctx.setLineDash([]);
  if (preset === "flight") flight();
  else if (preset === "orbit") orbit();
  else if (preset === "prism") prism();
  ctx.restore();
}
