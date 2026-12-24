//! Mirror of src/lib/components/project/motion-illustration.ts, in 1000-unit artwork space.
use skia_safe::{gradient_shader, paint, Canvas, ClipOp, Color, Paint, Path, Rect, TileMode};
use std::{
    cell::RefCell,
    collections::HashMap,
    f32::consts::{PI, TAU},
};

struct Palette {
    ink: u32,
    light: u32,
    rim: u32,
    mid: u32,
    deep: u32,
    night: u32,
    green: u32,
    forest: u32,
    sand: u32,
    hot: u32,
    rust: u32,
    spectrum: [u32; 7],
}

const ORBIT: Palette = Palette {
    ink: 0xfff9e9,
    light: 0xf6ffff,
    rim: 0x85e3ff,
    mid: 0x4999ff,
    deep: 0x244bb0,
    night: 0x101c55,
    green: 0x8be9ac,
    forest: 0x21ae97,
    sand: 0xffe09a,
    hot: 0xff754e,
    rust: 0xad304e,
    spectrum: [
        0xff6059, 0xff983e, 0xffe473, 0x8ff696, 0x42efff, 0x489aff, 0xa189ff,
    ],
};
const PAPER: Palette = Palette {
    ink: 0x232b35,
    light: 0xfff7dc,
    rim: 0x9ed8cf,
    mid: 0x4798a2,
    deep: 0x21586a,
    night: 0x192936,
    green: 0xe4ca73,
    forest: 0x9eae62,
    sand: 0xf7bf79,
    hot: 0xd34428,
    rust: 0x912938,
    spectrum: [
        0xc22e21, 0xe86523, 0xeea627, 0x74a54b, 0x149485, 0x216b99, 0x64487a,
    ],
};
const SIGNAL: Palette = Palette {
    ink: 0xf3ffe9,
    light: 0xedffda,
    rim: 0x5effd1,
    mid: 0x19ba99,
    deep: 0x08766e,
    night: 0x063939,
    green: 0xd3fa70,
    forest: 0x77ce51,
    sand: 0xffeb80,
    hot: 0xdcff53,
    rust: 0x629e28,
    spectrum: [
        0xff7964, 0xffb550, 0xf4fc60, 0xadff65, 0x4affba, 0x38e6f3, 0x859aff,
    ],
};

struct Art<'a> {
    canvas: &'a Canvas,
    p: &'static Palette,
    paper: bool,
    signal: bool,
    edge: u32,
}

pub(super) fn draw(canvas: &Canvas, preset: &str, theme: &str, progress: f64) {
    let p = match theme {
        "paper" => &PAPER,
        "signal" => &SIGNAL,
        _ => &ORBIT,
    };
    let art = Art {
        canvas,
        p,
        paper: theme == "paper",
        signal: theme == "signal",
        edge: if theme == "paper" { p.ink } else { p.rim },
    };
    let t = progress.clamp(0., 1.) as f32;
    canvas.save();
    match preset {
        "flight" => art.flight(t),
        "orbit" => art.orbit(t),
        "prism" => art.prism(t),
        _ => {}
    }
    canvas.restore();
}

// SkPath clones share the immutable contour. Never cache a playhead-dependent path.
fn path(d: &'static str) -> Path {
    thread_local! {
        static PATHS: RefCell<HashMap<&'static str, Path>> = RefCell::default();
    }
    PATHS.with(|paths| {
        paths
            .borrow_mut()
            .entry(d)
            .or_insert_with(|| Path::from_svg(d).expect("bundled illustration path"))
            .clone()
    })
}

fn rgb(c: u32) -> Color {
    Color::from_rgb((c >> 16) as u8, (c >> 8) as u8, c as u8)
}

fn paint(color: u32, width: f32, alpha: f32) -> Paint {
    let mut pen = Paint::default();
    pen.set_anti_alias(true)
        .set_color(rgb(color))
        .set_alpha_f(alpha);
    if width > 0. {
        pen.set_style(paint::Style::Stroke)
            .set_stroke_width(width)
            .set_stroke_cap(paint::Cap::Round)
            .set_stroke_join(paint::Join::Round);
    }
    pen
}

fn disc(r: f32) -> Path {
    Path::oval(Rect::from_xywh(-r, -r, 2. * r, 2. * r), None)
}

impl Art<'_> {
    fn fill(&self, d: &'static str, color: u32, alpha: f32) {
        self.canvas.draw_path(&path(d), &paint(color, 0., alpha));
    }

    fn stroke(&self, d: &'static str, color: u32, width: f32, alpha: f32) {
        self.canvas.draw_path(&path(d), &paint(color, width, alpha));
    }

    fn dot(&self, x: f32, y: f32, r: f32, color: u32, alpha: f32) {
        self.canvas.draw_circle((x, y), r, &paint(color, 0., alpha));
    }

    fn ramp(
        &self,
        d: &'static str,
        from: (f32, f32),
        to: (f32, f32),
        colors: [u32; 3],
        alpha: f32,
    ) {
        let shader = gradient_shader::linear(
            (from, to),
            &colors.map(rgb)[..],
            None,
            TileMode::Clamp,
            None,
            None,
        );
        self.canvas
            .draw_path(&path(d), paint(0, 0., alpha).set_shader(shader));
    }

    fn sphere(&self, r: f32, a: u32, b: u32, c: u32) {
        let shader = gradient_shader::radial(
            (-0.48 * r, -0.58 * r),
            r * 1.68,
            &[rgb(a), rgb(b), rgb(c)][..],
            None,
            TileMode::Clamp,
            None,
            None,
        );
        self.canvas
            .draw_circle((0., 0.), r, paint(0, 0., 1.).set_shader(shader));
    }

    fn local(&self, x: f32, y: f32, degrees: f32) {
        self.canvas.save();
        self.canvas.translate((x, y));
        if degrees != 0. {
            self.canvas.rotate(degrees, None);
        }
    }

    fn texture(&self, d: &'static str, color: u32) {
        self.canvas.save();
        self.canvas.clip_path(&path(d), ClipOp::Intersect, true);
        let mut hatch = Path::new();
        for x in (-680..=420).step_by(if self.paper { 12 } else { 17 }) {
            hatch
                .move_to((x as f32, 360.))
                .line_to(((x + 480) as f32, -360.));
        }
        let (width, alpha) = if self.paper { (4., 0.48) } else { (2., 0.23) };
        self.canvas.draw_path(&hatch, &paint(color, width, alpha));
        self.canvas.restore();
    }

    fn spark(&self, x: f32, y: f32, r: f32, color: u32) {
        self.local(x, y, 0.);
        self.canvas.scale((r / 40., r / 40.));
        let d = if self.signal {
            "M-29 -4H-5V-34H5V-4H29V4H5V34H-5V4H-29Z"
        } else {
            "M0 -40Q3 -4 32 0Q3 4 0 40Q-3 4 -32 0Q-3 -4 0 -40"
        };
        self.fill(d, color, 1.);
        self.canvas.restore();
    }

    fn sky(&self, stars: &[(i32, i32, i32)]) {
        let p = self.p;
        for &(x, y, size) in stars {
            if size > 10 {
                self.spark(x as f32, y as f32, size as f32, p.ink);
            } else {
                self.dot(
                    x as f32,
                    y as f32,
                    size as f32,
                    if size > 6 { p.hot } else { p.ink },
                    0.85,
                );
            }
        }
        if self.signal {
            self.stroke(
                "M65 130V65H130M870 935H935V870M890 65H935V110M65 890V935H110",
                p.mid,
                5.,
                1.,
            );
        }
    }

    fn moon(&self) {
        let (c, p) = (self.canvas, self.p);
        self.local(216., 219., 0.);
        c.save();
        c.clip_path(&disc(157.), ClipOp::Intersect, true);
        let rock = if self.paper { p.sand } else { p.rim };
        self.sphere(
            157.,
            p.light,
            if self.paper { p.light } else { rock },
            p.deep,
        );
        self.fill("M-173 -51Q-128 -46 -102 -73C-77 -96 -44 -70 -36 -48S11 -35 15 -8Q19 29 -33 24C-80 18 -63 84 -117 64L-169 37ZM-54 -158Q-31 -96 3 -111C45 -124 24 -66 57 -65L122 -114Z", p.mid, 0.48);
        self.fill("M30 -91C64 -96 60 -68 84 -49S121 3 94 28C60 60 8 28 25 5S17 -83 30 -91M-121 93Q-46 71 -16 158L-102 132Z", p.deep, 0.39);
        self.fill("M-42 43L-112 -7 -37 30 -51 -72 -21 33 43 -25 -11 45 94 64 -15 59 12 144 -32 72 -78 117 -50 63 -119 79Z", p.light, 0.8);
        for (x, y, size, angle, squash) in [
            (-89., -76., 23., -45., 0.63),
            (-12., -100., 12., -12., 0.69),
            (39., -48., 26., 34., 0.9),
            (-105., 8., 15., 80., 0.7),
            (-34., 50., 32., 15., 0.94),
            (15., 12., 9., 0., 1.),
            (45., 91., 20., -32., 0.71),
            (-68., 94., 10., 40., 0.75),
            (105., 22., 17., -65., 0.79),
        ] {
            self.local(x, y, angle);
            c.scale((size / 32., squash * size / 32.));
            self.fill(
                "M-34 -3C-30 -46 28 -43 34 -5Q37 31 3 34Q-32 36 -34 -3",
                p.light,
                1.,
            );
            self.dot(0., -2., 28., p.deep, 1.);
            self.fill(
                "M-23 11C-27 -9 4 -29 23 -16Q36 6 10 22Q-13 30 -23 11",
                rock,
                1.,
            );
            self.fill("M-17 14Q9 22 23 1Q11 35 -17 14M-7 5L0 -6 8 5Z", p.light, 1.);
            c.restore();
        }
        self.fill("M13 -163Q93 -112 75 -55Q98 -14 74 6Q71 47 28 69Q27 92 -7 98Q-56 129 -132 93L-76 174H168V-164Z", p.night, 0.66);
        self.texture("M36 -161C174 -14 49 161 -111 116L30 173H171V-165Z", p.rim);
        c.restore();
        c.draw_path(
            &disc(157.),
            &paint(self.edge, if self.paper { 6. } else { 4. }, 1.),
        );
        self.stroke("M-152 -30A155 155 0 0 1 -18 -154", p.light, 6., 1.);
        c.restore();
    }

    fn earth(&self) {
        let (c, p) = (self.canvas, self.p);
        self.local(660., 660., 0.);
        c.draw_path(&disc(282.), &paint(p.mid, 24., 0.26));
        c.save();
        c.clip_path(&disc(280.), ClipOp::Intersect, true);
        self.sphere(280., p.rim, p.mid, p.deep);
        self.fill("M-298 -132Q-141 -30 -16 -64T302 -112V-84Q65 2 -47 -34T-300 -82ZM-288 30Q-100 111 36 67T292 33V78Q62 135 -83 115T-288 58Z", p.deep, 0.3);
        let land = "M-45 -63L-6 -78 10 -61 44 -60 62 -40 85 6 109 3 95 29 75 43 80 61 63 79 60 102 31 139 7 141 -3 111 -2 89 -20 64 -22 35 -45 24 -77 27 -99 1 -91 -29 -72 -41 -66 -57ZM-73 -80L-69 -100 -49 -102 -53 -115 -35 -119 -22 -139 -3 -134 19 -149 1 -167 -22 -150 -27 -164 -7 -195 18 -202 45 -181 85 -184 110 -206 202 -207 294 -133 272 -42 247 -27 220 -47 207 -16 188 -38 191 -59 173 -55 150 -16 135 -23 120 -56 98 -61 113 -39 87 -20 67 -52 41 -76 21 -80 10 -93 3 -80 -6 -81 -28 -101 -41 -91 -52 -75ZM-304 -5L-241 3 -222 22 -194 32 -183 59 -154 69 -165 95 -198 116 -211 159 -239 169 -266 122 -253 82 -286 68ZM-204 -204L-154 -254 -88 -254 -72 -232 -100 -208 -117 -172 -141 -163 -152 -197ZM92 74L106 59 101 96 90 104 87 93ZM-65 -121L-77 -127 -66 -148 -55 -132ZM201 144L219 102 242 95 264 72 249 158 224 174Z";
        self.stroke(land, p.rim, 10., 0.55);
        self.fill(land, p.green, 1.);
        self.fill("M-91 -27L-71 -43 -42 -43 -34 -58 -11 -67 8 -53 39 -54 52 -37 69 -2 43 -4 15 6 -16 -8 -45 0 -71 -11ZM88 -131L157 -163 193 -142 165 -119 112 -101 78 -108Z", p.sand, 1.);
        self.fill("M-78 25L-92 6 -58 12 -27 5 -6 20 25 13 53 28 37 64 8 75 -11 56 -22 32 -43 20ZM-244 19L-212 37 -189 56 -194 85 -223 94 -243 62ZM31 -166L99 -175 124 -151 74 -143 58 -122 14 -123ZM207 -59L240 -79 258 -61 246 -36 218 -49 206 -22Z", p.forest, 1.);
        self.stroke(
            "M40 -49L28 -22 34 -9 25 8M-26 -110L-12 -98 -9 -86M141 -46L153 -59 173 -58",
            p.mid,
            3.,
            1.,
        );
        self.fill("M-267 -124Q-164 -228 -39 -211Q-107 -208 -130 -190Q-67 -203 -12 -182Q-108 -198 -170 -162L-153 -178Q-201 -165 -267 -124M-223 -72Q-137 -131 -30 -126Q-158 -101 -223 -72M26 -241Q102 -231 180 -173Q127 -208 43 -209L77 -220Z", p.light, 0.92);
        self.fill("M-299 -34C-231 -76 -218 -26 -170 -39Q-123 -56 -140 -66Q-154 -75 -172 -54Q-157 -93 -124 -77C-83 -52 -173 -8 -207 -22Q-263 -49 -299 -34M-201 -66Q-167 -112 -102 -86Q-153 -99 -201 -66M-169 -9Q-105 -25 -112 -57Q-91 -16 -169 -9M94 -98Q162 -131 278 -94Q230 -100 205 -96L234 -87Q145 -109 94 -98", p.light, 1.);
        self.fill("M-290 70Q-193 49 -88 93C-39 113 -16 102 11 91Q-18 123 -72 112L-47 126Q-152 77 -290 70M-220 132Q-111 125 -32 172Q-109 141 -220 132M-173 180Q-49 223 71 161Q35 195 9 199Q72 197 178 158Q14 262 -173 180M111 75Q168 0 282 14Q191 27 111 75M173 72Q241 32 290 40L289 69Q249 54 173 72", p.light, 0.9);
        self.fill(
            "M68 -292C215 -137 124 164 -169 230L-58 297H300V-297Z",
            p.night,
            0.38,
        );
        self.fill(
            "M168 -243C289 -36 152 226 -120 262L15 299H299V-245Z",
            p.night,
            0.54,
        );
        self.texture("M90 -293C246 -109 130 186 -163 238L23 302H301V-293Z", p.rim);
        c.restore();
        c.draw_path(
            &disc(280.),
            &paint(self.edge, if self.paper { 7. } else { 5. }, 1.),
        );
        self.stroke("M-266 -77A277 277 0 0 1 129 -245", p.light, 9., 1.);
        c.restore();
    }

    fn flight(&self, t: f32) {
        let (c, p) = (self.canvas, self.p);
        self.sky(&[
            (64, 467, 4),
            (310, 455, 6),
            (233, 590, 32),
            (451, 110, 4),
            (510, 266, 45),
            (650, 147, 8),
            (823, 98, 5),
            (898, 242, 26),
            (756, 253, 5),
            (237, 906, 6),
            (85, 838, 25),
        ]);
        self.stroke("M389 249A176 176 0 0 0 261 49M565 358A317 317 0 0 1 954 545M355 563A320 320 0 0 0 345 713", self.edge, 3., 0.68);
        self.dot(861., 415., 12., p.hot, 1.);
        self.moon();
        self.earth();
        let position = |s: f32| {
            let v = 1. - s;
            (
                148. * v.powi(3) + 90. * v * v * s + 468. * v * s * s + 410. * s.powi(3),
                360. * v.powi(3) + 1836. * v * v * s + 2625. * v * s * s + 786. * s.powi(3),
            )
        };
        for i in 1..33 {
            let (x, y) = position(i as f32 / 33.);
            self.dot(x, y, 4., self.edge, 0.65);
        }
        for (x, y) in [(148., 360.), (410., 786.)] {
            self.dot(x, y, 14., p.night, 1.);
            self.dot(x, y, 9., p.light, 1.);
        }
        let (x, y) = position(t);
        if t > 0. {
            // de Casteljau split: the trail and beacon always end at the same point.
            let u = 1. - t;
            let mut d = Path::new();
            d.move_to((148., 360.)).cubic_to(
                (148. - 118. * t, 360. + 252. * t),
                (
                    148. * u * u + 60. * u * t + 156. * t * t,
                    360. * u * u + 1224. * u * t + 875. * t * t,
                ),
                (x, y),
            );
            c.draw_path(&d, &paint(p.hot, 28., 0.15));
            c.draw_path(&d, &paint(p.hot, 12., 1.));
            c.draw_path(&d, &paint(p.light, 4., 1.));
        }
        self.dot(x, y, 49., p.hot, 0.2);
        self.dot(x, y, 34., p.hot, 0.4);
        self.dot(x, y, 23., p.hot, 1.);
        self.dot(x, y, 14., p.light, 1.);
        self.spark(x, y, 40., p.light);
    }

    fn rings(&self, front: bool) {
        let (c, p) = (self.canvas, self.p);
        c.save();
        if !front {
            c.scale((1., -1.));
        }
        let band = "M-482 0C-482 202 482 202 482 0H389C389 126 -389 126 -389 0Z";
        self.ramp(
            band,
            (-482., 0.),
            (482., 0.),
            [p.mid, if self.paper { p.hot } else { p.light }, p.mid],
            1.,
        );
        self.fill(
            "M-468 0C-468 189 468 189 468 0H444C444 171 -444 171 -444 0Z",
            if self.paper { p.sand } else { p.rim },
            1.,
        );
        self.stroke(
            "M-482 0C-482 202 482 202 482 0M-389 0C-389 126 389 126 389 0",
            self.edge,
            4.,
            1.,
        );
        self.stroke("M-435 0C-435 163 435 163 435 0", p.night, 6., 1.);
        self.stroke(
            "M-503 0C-503 224 503 224 503 0M-363 0C-363 106 363 106 363 0",
            self.edge,
            3.,
            1.,
        );
        self.stroke("M-450 0C-450 177 450 177 450 0", p.light, 3., 0.8);
        if front {
            self.fill("M-448 51Q-360 138 -83 142Q-336 125 -448 51", p.light, 1.);
        }
        c.restore();
    }

    fn giant(&self) {
        let (c, p) = (self.canvas, self.p);
        self.local(500., 500., -32.);
        self.rings(false);
        c.save();
        c.clip_path(&disc(322.), ClipOp::Intersect, true);
        self.sphere(
            322.,
            p.light,
            if self.paper { p.sand } else { p.mid },
            p.deep,
        );
        self.fill("M-280 -257Q-38 -128 292 -253V-189Q-18 -80 -287 -197ZM-344 -151C-166 -55 -112 -115 -32 -82S223 -85 345 -146V-101Q4 25 -335 -106Z", p.deep, 0.8);
        self.fill("M-299 -216Q-75 -97 282 -207Q-15 -70 -299 -216M-336 -51C-221 -1 -121 -39 -24 -12Q85 12 339 -68L336 -14Q184 27 79 18C-81 6 -192 54 -338 -20Z", p.light, 0.84);
        self.fill("M-323 2C-152 77 -79 3 21 40S245 28 336 -18V75Q-12 174 -334 64ZM-284 175Q-40 286 284 165Q31 329 -284 175", if self.paper { p.hot } else { p.rim }, 0.86);
        self.fill("M-324 23Q-188 64 -121 45C-41 18 -36 70 85 61Q32 81 -55 59C-127 40 -126 100 -324 23M-298 183Q-146 255 182 211Q-114 277 -298 183", p.deep, 1.);
        self.stroke("M-265 -263Q-12 -143 275 -273M-334 -170Q-105 -93 44 -115M-312 -80Q-81 -6 274 -86M-286 156Q-143 221 240 174M-174 245Q20 299 224 222", p.light, 5., 0.8);
        self.stroke("M-179 -245Q-78 -197 125 -233M-302 -20Q-172 13 -101 -13M-330 86Q-119 158 285 83M-102 262Q66 294 212 229", p.deep, 9., 0.7);
        self.fill("M-251 -147C-149 -120 -164 -191 -71 -149C-28 -126 -67 -86 67 -106Q-20 -75 -68 -93C-134 -113 -177 -74 -251 -147", p.light, 1.);
        self.fill(
            "M-187 -130C-136 -129 -155 -168 -91 -143Q-40 -113 -111 -105Q-162 -99 -187 -130",
            p.hot,
            1.,
        );
        self.fill(
            "M-155 -127Q-122 -148 -96 -122Q-125 -109 -155 -127",
            p.rust,
            1.,
        );
        self.fill(
            "M121 -322C289 -70 74 219 -242 229L-32 340H346V-340Z",
            p.night,
            0.43,
        );
        self.fill(
            "M204 -277C331 -51 125 240 -168 278L127 345H339V-321Z",
            p.night,
            0.51,
        );
        self.texture("M156 -322C309 -48 79 242 -218 246L-31 340H338V-331Z", p.rim);
        self.stroke("M-455 41C-455 224 455 224 455 41", p.night, 40., 0.56);
        c.restore();
        c.draw_path(
            &disc(322.),
            &paint(self.edge, if self.paper { 8. } else { 4. }, 1.),
        );
        self.stroke("M-285 -143A319 319 0 0 1 60 -313", p.light, 7., 1.);
        self.rings(true);
        c.restore();
    }

    fn orbit(&self, t: f32) {
        let (c, p) = (self.canvas, self.p);
        self.sky(&[
            (112, 198, 38),
            (275, 105, 5),
            (77, 406, 5),
            (614, 91, 8),
            (851, 181, 22),
            (905, 589, 5),
            (685, 896, 34),
            (453, 934, 4),
            (132, 851, 8),
            (343, 843, 5),
        ]);
        // The orbit and the planet's rings are on different planes. Paint the far
        // half first so both moons disappear behind the limb without a visibility cut.
        let pass = |front: bool| {
            self.local(500., 500., 34.);
            for i in 0..72 {
                let a = (if front { 0. } else { PI }) + i as f32 * PI / 72.;
                self.dot(467. * a.cos(), 224. * a.sin(), 2.7, self.edge, 0.66);
            }
            for (a, size) in [(TAU * t + 0.32, 45.), (TAU * t + 0.32 + PI, 20.)] {
                let depth = a.sin();
                if (depth >= 0.) != front {
                    continue;
                }
                self.local(467. * a.cos(), 224. * depth, -34.);
                let scale = size * (1. + 0.25 * depth) / 45.;
                c.scale((scale, scale));
                self.sphere(45., p.sand, p.hot, p.rust);
                self.fill("M-40 20Q27 36 32 -31A45 45 0 0 1 -40 20", p.rust, 0.8);
                c.draw_path(
                    &disc(45.),
                    &paint(if self.paper { p.ink } else { p.light }, 4., 1.),
                );
                self.stroke("M-36 -7Q-29 -32 -7 -35", p.light, 6., 1.);
                self.dot(-12., 2., 10., p.rust, 0.58);
                self.dot(6., -16., 5., p.rust, 0.62);
                c.restore();
            }
            c.restore();
        };
        pass(false);
        self.giant();
        pass(true);
    }

    fn prism(&self, t: f32) {
        let (c, p) = (self.canvas, self.p);
        self.sky(&[
            (103, 363, 6),
            (233, 158, 33),
            (620, 105, 5),
            (817, 178, 35),
            (915, 252, 7),
            (329, 903, 6),
            (567, 890, 27),
            (824, 820, 5),
        ]);
        c.draw_circle((446., 493.), 393., &paint(self.edge, 3., 0.36));
        for i in 0..96 {
            self.local(446., 493., i as f32 * 3.75);
            if i % 4 == 0 {
                self.stroke("M0 -401V-376", self.edge, 5., 0.68);
            } else {
                self.stroke("M0 -391V-384", self.edge, 3., 0.68);
            }
            c.restore();
        }
        let front = "M400 169L94 781H706Z";
        let side = "M400 169L494 104 800 716 706 781Z";
        let base = "M94 781L188 716H800L706 781Z";
        self.ramp(
            side,
            (510., 155.),
            (745., 730.),
            [p.light, p.mid, p.deep],
            0.82,
        );
        self.ramp(
            front,
            (200., 285.),
            (543., 791.),
            [p.rim, p.mid, p.deep],
            0.53,
        );
        self.fill(base, p.mid, 0.63);
        self.fill("M400 169L494 104 188 716 94 781Z", p.rim, 0.37);
        self.fill("M494 104L706 781 800 716Z", p.deep, 0.43);
        self.fill(
            "M400 169L334 601 188 716 94 781ZM706 781L334 601 494 104Z",
            p.light,
            0.19,
        );
        self.fill("M400 169L435 239 401 205 122 750 94 781ZM188 716L510 744 94 781ZM494 104L800 716 768 679Z", p.light, 0.8);
        self.fill("M188 716L334 601 706 781 527 741Z", p.rim, 0.52);
        self.fill("M334 601L412 325 361 590 552 693Z", p.light, 0.32);
        self.stroke(
            "M494 104L188 716H800M334 601L494 104M188 716L334 601 706 781",
            p.light,
            3.,
            0.76,
        );
        self.stroke(side, self.edge, 5., 1.);
        self.stroke(base, self.edge, 4., 1.);
        self.stroke(front, if self.paper { p.ink } else { p.light }, 7., 1.);
        self.stroke("M400 169L494 104 568 252M94 781H355", p.light, 5., 1.);

        let input = (t / 0.24).clamp(0., 1.);
        let mut beam = Path::new();
        beam.move_to((56., 615.))
            .line_to((56. + 190. * input, 615. - 138. * input));
        c.draw_path(
            &beam,
            &paint(if self.paper { p.hot } else { p.rim }, 32., 0.24),
        );
        c.draw_path(
            &beam,
            &paint(if self.paper { p.hot } else { p.light }, 13., 1.),
        );
        c.draw_path(&beam, &paint(p.light, 5., 1.));
        for (i, &color) in p.spectrum.iter().enumerate() {
            let i = i as f32;
            let s = t - 0.24 - i * 0.025;
            if s <= 0. {
                continue;
            }
            let inside = (s / 0.25).clamp(0., 1.);
            let outside = ((s - 0.25) / 0.3).clamp(0., 1.);
            let y = 393. + 24. * i;
            let x = 400. + (y - 169.) / 2.;
            let end_y = 290. + 76. * i;
            let mut ray = Path::new();
            ray.move_to((246., 477.))
                .line_to((246. + (x - 246.) * inside, 477. + (y - 477.) * inside));
            if outside > 0. {
                ray.line_to((x + (946. - x) * outside, y + (end_y - y) * outside))
                    .line_to((
                        x + 11. + (935. - x) * outside,
                        y + 22. + (end_y + 40. - y) * outside,
                    ));
            }
            ray.line_to((
                246. + (x + 11. - 246.) * inside,
                477. + (y + 22. - 477.) * inside,
            ))
            .close();
            c.draw_path(&ray, &paint(color, 0., 1.));
            if outside > 0. {
                self.dot(x + 5.5, y + 11., 6., p.light, 0.88);
            }
        }
        if t >= 0.24 {
            self.dot(246., 477., 36., p.light, 0.19);
            self.spark(246., 477., 57., p.light);
            self.dot(246., 477., 10., p.light, 1.);
        }
        self.spark(494., 104., 38., if self.paper { p.hot } else { p.light });
        self.spark(706., 781., 27., p.light);
    }
}
