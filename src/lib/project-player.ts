// Seamless preview of a project timeline with two <video> elements: while one
// shows a clip, the other is already loaded at the next clip's in point, and
// they swap at the cut. The player itself behaves like a media element whose
// time is project time, so components that follow a <video> (the native
// subtitle preview) can follow the whole project instead. The project may go
// on past its last clip, with overlays and sounds running on: there the clock
// goes on and the last clip holds its last frame, which the editor hides.
//
// As in an editing application, the sound is the clock. Every sound of the
// project, clips' own included, plays from a `PlaybackClock` (the preview's
// Web Audio), and the videos, always muted, only show pictures: they follow
// the clock as a `VideoFollower` keeps them, and one that falls behind loses
// frames, never the sound. Playing starts once the sound and the picture
// there are loaded, rather than starting and stuttering.
//
// While paused, an element still seeking is not sent elsewhere: a seek dropped
// halfway shows nothing, and when one follows the pointer every frame, as
// scrubbing does, few would land. It goes on to the last time asked once it
// lands.

export interface PlayerSegment {
  clipId: string;
  materialId: number;
  url: string;
  /** In and out points within the material. */
  start: number;
  end: number;
  /** Project time where the segment starts. */
  offset: number;
}

/** Project seconds: play through the last frame, stopping on it or looping at its end. */
export interface PreviewRange {
  start: number;
  last: number;
  end: number;
}

/** What plays the project's sound and tells the time it is at, while started. */
export interface PlaybackClock {
  /** Project time heard now; held where it started until the sound is heard. */
  readonly time: number;
  /** Load what is heard from project time `time`, to start there without a gap. */
  prepare(time: number): Promise<void>;
  start(time: number, end?: number): void;
  stop(): void;
  /** Called while handling a user's input: browsers start sound only then. */
  resume?(): void;
  /** Load, without playing, what is heard from `time`, so that playing starts there at once. */
  preload?(time: number): void;
}

/** The parts of HTMLMediaElement that followers of a media clock read. */
export interface MediaClock extends EventTarget {
  readonly currentTime: number;
  readonly paused: boolean;
  readonly seeking: boolean;
  readonly readyState: number;
  readonly playbackRate: number;
}

// The frame grid and sums of segment lengths can differ by floating-point noise at a cut.
const EPSILON = 1e-6;
const TIME_UPDATE_INTERVAL_MS = 100;
/** Playing starts without the picture once it has waited this long for it. */
const READY_TIMEOUT_MS = 3000;
const READY_POLL_MS = 30;

// A seek of a playing video stops its picture until the frame is decoded from
// the keyframe before it, which in recordings with keyframes seconds apart
// takes WebKit long enough that the clock has moved on by more than a seek
// corrects: seeking on drift alone keeps it seeking, a slideshow. So a video
// is kept in step by playing a little faster or slower, and seeked only when
// far off, then to where the clock will be once the seek lands. Muted, neither
// is heard.
//
// Further off than `SEEK_DRIFT` a playing video is seeked. Further off than
// `CATCH_UP_DRIFT` it plays faster or slower, by `CATCH_UP_RATES` for each
// `CATCH_UP_STEP` off, until within `IN_STEP_DRIFT` again. Media elements tell
// their time in steps, which the two apart leave room for.
const SEEK_DRIFT = 1;
const PAUSED_DRIFT = 0.001;
const CATCH_UP_DRIFT = 0.04;
const IN_STEP_DRIFT = 0.01;
const CATCH_UP_STEP = 0.1;
const CATCH_UP_RATES = [0.05, 0.1, 0.2, 0.3];
/** How long a seek is taken to last before one has, and the most it is taken to. */
const FIRST_SEEK_TIME = 0.3;
const LONGEST_SEEK_TIME = 1.5;

/** Keeps a muted video showing what a clock is at. */
export class VideoFollower {
  private catchingUp = false;
  /** How long seeks of this element have lately taken, in seconds. */
  private seekTime = FIRST_SEEK_TIME;
  /** When the seek of ours going on was made, by `performance.now()`. */
  private seekStarted: number | null = null;
  private readonly seeked = () => {
    if (this.seekStarted === null) return;
    // The longer of the last and the one before, gently: one quick seek near
    // a keyframe says little about the next.
    const took = (performance.now() - this.seekStarted) / 1000;
    this.seekTime = Math.min(LONGEST_SEEK_TIME, Math.max(took, (this.seekTime + took) / 2));
    this.seekStarted = null;
  };

  constructor(private readonly element: HTMLVideoElement) {
    element.addEventListener("seeked", this.seeked);
  }

  dispose() {
    this.element.removeEventListener("seeked", this.seeked);
  }

  /** Play in step with the clock at media time `target`; at `last`, its last frame is held. */
  play(target: number, last = Number.POSITIVE_INFINITY, baseRate = 1) {
    const element = this.element;
    if (element.readyState < 1) return;
    const to = Math.min(target, last);
    if (baseRate === 0 || to >= last) return this.rest(to);
    // Drift thresholds and seek latency are wall-clock seconds, not source seconds.
    const drift = Math.abs(element.currentTime - to) / baseRate;
    if (drift > SEEK_DRIFT && !element.seeking) {
      this.rate(baseRate);
      this.seek(Math.min(to + this.seekTime * baseRate, last));
    } else if (drift > CATCH_UP_DRIFT || (this.catchingUp && drift > IN_STEP_DRIFT)) {
      const step = CATCH_UP_RATES[Math.min(CATCH_UP_RATES.length - 1, Math.floor(drift / CATCH_UP_STEP))];
      this.rate(baseRate * (element.currentTime > to ? 1 - step : 1 + step), true);
    } else {
      this.rate(baseRate);
    }
    if (element.paused) element.play().catch(() => {});
  }

  /** Stop on the frame it shows. */
  hold() {
    this.rate(1);
    if (!this.element.paused) this.element.pause();
  }

  /** Stop on media time `target`. */
  rest(target: number) {
    this.hold();
    const element = this.element;
    if (element.readyState >= 1 && !element.seeking && Math.abs(element.currentTime - target) > PAUSED_DRIFT) {
      this.seek(target);
    }
  }

  private seek(to: number) {
    this.seekStarted = performance.now();
    this.element.currentTime = to;
  }

  private rate(value: number, catchingUp = false) {
    this.catchingUp = catchingUp;
    if (this.element.playbackRate !== value) this.element.playbackRate = value;
  }
}

/** The time in its material a segment shows at project time `time`; past its end, its last. */
function sourceTime(segment: PlayerSegment, time: number) {
  return Math.min(segment.start + Math.max(0, time - segment.offset), segment.end);
}

export class ProjectPlayer extends EventTarget implements MediaClock {
  private segments: PlayerSegment[] = [];
  private videoStarts: Record<number, number> = {};
  /** How long the project lasts, at least until the end of the last segment. */
  private length = 0;
  private elements: [HTMLVideoElement, HTMLVideoElement];
  private followers: [VideoFollower, VideoFollower];
  private active = 0;
  private index = -1;
  private time = 0;
  private playing = false;
  private preview: PreviewRange | null = null;
  private looping = false;
  /** A subtitle audition takes precedence over the preview until paused or seeked. */
  private auditionEnd: number | null = null;
  /** Playing, but waiting for the sound and the picture to load before the clock starts. */
  private waiting = false;
  /** Counts each start of playing, so one waiting to start knows it was overtaken. */
  private run = 0;
  private pendingSeeks = 0;
  /** Where each element seeking goes once it lands, and whether that is a seek of the player's. */
  private queued = new Map<HTMLVideoElement, { segment: PlayerSegment; time: number; report: boolean }>();
  /** The seeks counted in `pendingSeeks` of each element, to end with its file. */
  private tracked = new Map<HTMLVideoElement, Set<() => void>>();
  /** The seek each element makes once its file's metadata is in: only the last asked. */
  private onMetadata = new Map<HTMLVideoElement, () => void>();
  private frame = 0;
  private heldVideoTimer: ReturnType<typeof setTimeout> | undefined;
  private lastTimeUpdate = 0;
  private disposed = false;
  private readonly forward = (event: Event) => {
    if (event.target === this.elements[this.active]) {
      this.dispatchEvent(new Event(event.type));
    }
  };
  // Animation frames stop in hidden windows; media events still arrive there.
  private readonly fallback = (event: Event) => {
    if (this.playing && event.target === this.elements[this.active]) this.step();
  };

  constructor(
    first: HTMLVideoElement,
    second: HTMLVideoElement,
    private readonly clock: PlaybackClock,
  ) {
    super();
    this.elements = [first, second];
    this.followers = [new VideoFollower(first), new VideoFollower(second)];
    for (const element of this.elements) {
      element.preload = "auto";
      element.playsInline = true;
      // The clock plays the sound.
      element.muted = true;
      element.addEventListener("loadedmetadata", this.forward);
      element.addEventListener("timeupdate", this.fallback);
      element.addEventListener("ended", this.fallback);
    }
  }

  get currentTime() {
    return this.time;
  }

  get paused() {
    return !this.playing;
  }

  get seeking() {
    return this.pendingSeeks > 0 || this.queuedReport();
  }

  get readyState() {
    return this.index < 0 ? 0 : this.elements[this.active].readyState;
  }

  get playbackRate() {
    return 1;
  }

  get duration() {
    const last = this.segments[this.segments.length - 1];
    return last ? Math.max(last.offset + (last.end - last.start), this.length) : 0;
  }

  /** The element showing the current clip. */
  get activeElement() {
    return this.elements[this.active];
  }

  get activeClipId() {
    return this.segments[this.index]?.clipId ?? null;
  }

  /** Replace the timeline, keeping the current position where possible. */
  setSegments(segments: PlayerSegment[]) {
    this.segments = segments;
    this.seek(Math.min(this.time, this.duration));
  }

  /** Metadata can arrive after the videos. Reposition only pictures still in
   * a leading gap, never the project playhead or its running audio clock. */
  setVideoStarts(starts: Record<number, number>) {
    if (this.disposed) return;
    this.videoStarts = starts;
    const active = this.segments[this.index];
    if (!active) return;
    const target = sourceTime(active, this.time);
    if (target < this.firstPicture(active)) {
      this.followers[this.active].hold();
      this.load(this.activeElement, active, target, true);
      // A late probe can put a playing element on hold between clock ticks.
      this.step();
    }
    const next = this.segments[this.index + 1];
    if (next && next.start < this.firstPicture(next)) this.preloadNext();
  }

  private firstPicture(segment: PlayerSegment) {
    const start = this.videoStarts[segment.materialId];
    // A seek exactly on a fractional PTS can round to the preceding empty
    // interval in WebKit. Land just inside the frame, within the clip.
    return start > 0 && start < segment.end ? start + Math.min(0.001, (segment.end - start) / 2) : 0;
  }

  /** Let the project go on past its last segment until `length`, as overlays and sounds running on past it do. */
  setLength(length: number) {
    this.length = length;
    // Only when it gets shorter than where it is: it plays on otherwise.
    if (this.time > this.duration) this.seek(this.duration);
  }

  setPreviewRange(range: PreviewRange | null, loop: boolean) {
    const previous = this.preview;
    this.preview = range;
    this.looping = loop;
    if (!this.playing || this.auditionEnd !== null) return;
    // The clock can already be past an out point set on the displayed frame.
    if (range && this.time >= range.end) return this.finishPreview(range);
    // An end change invalidates audio already scheduled. Toggling loop alone doesn't.
    if (previous?.end !== range?.end || (range && this.time < range.start)) this.seek(this.time);
  }

  async play(auditionEnd: number | null = null) {
    if (this.disposed || this.segments.length === 0 || this.playing) return;
    this.clock.resume?.();
    if (auditionEnd === null) {
      if (this.preview) {
        if (this.time < this.preview.start || this.time >= this.preview.last) this.seek(this.preview.start);
      } else if (this.time >= this.duration) this.seek(0);
    }
    this.auditionEnd = auditionEnd;
    this.playing = true;
    this.dispatchEvent(new Event("play"));
    await this.begin();
  }

  pause() {
    if (!this.playing) return;
    let time = this.waiting ? this.time : this.clock.time;
    if (this.auditionEnd !== null) time = Math.min(time, this.auditionEnd);
    else if (this.preview && time >= this.preview.end) time = this.preview.last;
    this.stopAt(time);
  }

  private stopAt(time: number) {
    this.run += 1;
    this.clock.stop();
    this.playing = false;
    this.auditionEnd = null;
    this.waiting = false;
    this.cancelLoop();
    // The clock may have crossed a cut since the last animation frame.
    this.position(time);
    this.dispatchEvent(new Event("pause"));
  }

  toggle() {
    if (this.playing) this.pause();
    else void this.play();
  }

  seek(time: number) {
    if (this.disposed) return;
    this.auditionEnd = null;
    // Let manual seeks inspect any frame, rather than snapping the playhead back.
    const outside = this.preview && (time < this.preview.start || time >= this.preview.end);
    if (this.playing && (!this.segments.length || outside)) this.stopAt(time);
    else this.position(time);
  }

  private position(time: number) {
    const target = Math.max(0, Math.min(time, this.duration));
    this.time = target;
    const index = this.segmentAt(target);
    this.index = index;
    if (index < 0) {
      this.queued.clear();
      let ended = false;
      for (const element of this.elements) {
        ended = this.endSeeks(element) || ended;
        this.whenLoaded(element, null);
        element.pause();
        // Loaded again when it comes back.
        delete element.dataset.src;
        element.removeAttribute("src");
        element.load();
      }
      if (ended && this.pendingSeeks === 0) this.dispatchEvent(new Event("seeked"));
      this.emitActive();
      this.emitTime(true);
      return;
    }
    const segment = this.segments[index];
    const element = this.elements[this.active];
    this.followers[this.active].hold();
    this.load(element, segment, sourceTime(segment, target), true);
    this.followers[1 - this.active].hold();
    this.preloadNext();
    this.emitActive();
    this.emitTime(true);
    // Started again from here once it is loaded.
    if (this.playing) void this.begin();
    else this.clock.preload?.(target);
  }

  dispose() {
    this.disposed = true;
    this.queued.clear();
    this.cancelLoop();
    this.clock.stop();
    for (const element of this.elements) {
      this.endSeeks(element);
      this.whenLoaded(element, null);
      element.removeEventListener("loadedmetadata", this.forward);
      element.removeEventListener("timeupdate", this.fallback);
      element.removeEventListener("ended", this.fallback);
      element.pause();
    }
    for (const follower of this.followers) follower.dispose();
  }

  /**
   * Start the clock at the current time once the sound and the picture there
   * are loaded, unless pausing or seeking overtook it meanwhile.
   */
  private async begin() {
    const run = ++this.run;
    this.clock.stop();
    this.cancelLoop();
    if (!this.waiting) {
      this.waiting = true;
      this.dispatchEvent(new Event("waiting"));
    }
    const time = this.time;
    await Promise.all([this.clock.prepare(time), this.ready(run)]);
    if (run !== this.run || !this.playing || this.disposed) return;
    this.waiting = false;
    this.clock.start(time, this.auditionEnd ?? this.preview?.end);
    this.dispatchEvent(new Event("playing"));
    this.emitTime(true);
    this.loop();
  }

  /**
   * Settles once the element showing the current clip can play on, with no
   * seek of the player's going on, or the wait is too long or overtaken.
   */
  private ready(run: number): Promise<void> {
    const started = performance.now();
    return new Promise((resolve) => {
      const check = () => {
        const element = this.elements[this.active];
        const loaded = element.readyState >= 3 && !element.seeking && !this.seeking;
        if (loaded || run !== this.run || this.disposed || performance.now() - started > READY_TIMEOUT_MS) {
          resolve();
        } else {
          setTimeout(check, READY_POLL_MS);
        }
      };
      check();
    });
  }

  private segmentAt(time: number) {
    for (let index = 0; index < this.segments.length; index++) {
      const segment = this.segments[index];
      if (time < segment.offset + (segment.end - segment.start) - EPSILON) return index;
    }
    return this.segments.length - 1;
  }

  private load(element: HTMLVideoElement, segment: PlayerSegment, sourceTime: number, report: boolean) {
    const seek = () => this.seekElement(element, segment, sourceTime, report);
    if (element.dataset.src !== segment.url) {
      // A seek queued in the file before is of no use in this one, and one
      // going on ends without its "seeked".
      this.queued.delete(element);
      const ended = this.endSeeks(element);
      element.dataset.src = segment.url;
      element.src = segment.url;
      if (report) {
        this.trackSeek(element, "loadeddata", ended);
      } else if (ended && this.pendingSeeks === 0 && !this.queuedReport()) {
        this.dispatchEvent(new Event("seeked"));
        this.emitTime(true);
      }
      this.whenLoaded(element, seek);
    } else if (element.readyState >= 1) {
      this.whenLoaded(element, null);
      seek();
    } else {
      this.whenLoaded(element, seek);
    }
  }

  /** Make `seek` once `element` has its file's metadata, instead of any asked before; none for null. */
  private whenLoaded(element: HTMLVideoElement, seek: (() => void) | null) {
    const before = this.onMetadata.get(element);
    if (before) element.removeEventListener("loadedmetadata", before);
    this.onMetadata.delete(element);
    if (!seek) return;
    const run = () => {
      this.onMetadata.delete(element);
      seek();
    };
    this.onMetadata.set(element, run);
    element.addEventListener("loadedmetadata", run, { once: true });
  }

  /** Whether a seek of the player's waits on an element still seeking. The standby's preloading is not one. */
  private queuedReport(element?: HTMLVideoElement) {
    if (element) return this.queued.get(element)?.report ?? false;
    return [...this.queued.values()].some((queued) => queued.report);
  }

  /**
   * Seek `element` to `sourceTime`, or once it lands if it is seeking. A seek
   * `resumed` from the queue goes on with the one before, not a new one.
   * Returns whether it seeks now.
   */
  private seekElement(
    element: HTMLVideoElement,
    segment: PlayerSegment,
    sourceTime: number,
    report: boolean,
    resumed = false,
  ): boolean {
    if (element.seeking) {
      if (!this.queued.has(element)) {
        // Also on an error, so that it never stays seeking.
        const resume = () => {
          element.removeEventListener("seeked", resume);
          element.removeEventListener("error", resume);
          this.resumeSeek(element);
        };
        element.addEventListener("seeked", resume);
        element.addEventListener("error", resume);
      }
      const before = this.queued.get(element);
      this.queued.set(element, { segment, time: sourceTime, report: report || (before?.report ?? false) });
      return false;
    }
    const first = this.firstPicture(segment);
    const target = Math.max(sourceTime, first);
    if (element.currentTime >= first && Math.abs(element.currentTime - target) < EPSILON) return false;
    if (report) this.trackSeek(element, "seeked", resumed);
    element.currentTime = target;
    return true;
  }

  /** Go on to where `element` was asked to go while it was seeking. */
  private resumeSeek(element: HTMLVideoElement) {
    if (this.disposed) return;
    const queued = this.queued.get(element);
    if (!queued) return;
    this.queued.delete(element);
    // Queued again if it is still seeking, as after an error.
    const seeking = this.seekElement(element, queued.segment, queued.time, queued.report, true);
    if (!seeking && queued.report && this.pendingSeeks === 0 && !this.queuedReport()) {
      this.dispatchEvent(new Event("seeked"));
      this.emitTime(true);
    }
  }

  /**
   * End the seeks counted on `element`, without their "seeked": its file is
   * replaced, which drops them. Returns whether there were any.
   */
  private endSeeks(element: HTMLVideoElement): boolean {
    const seeks = this.tracked.get(element);
    if (!seeks?.size) return false;
    for (const end of [...seeks]) end();
    return true;
  }

  /** Count a seek on `element` as pending until it lands. */
  private trackSeek(element: HTMLVideoElement, done = "seeked", resumed = false) {
    this.pendingSeeks += 1;
    // One seek going on to the next is not a new one.
    if (this.pendingSeeks === 1 && !resumed && !this.queuedReport()) this.dispatchEvent(new Event("seeking"));
    const seeks = this.tracked.get(element) ?? new Set<() => void>();
    this.tracked.set(element, seeks);
    const stop = () => {
      clearTimeout(timer);
      element.removeEventListener(done, finish);
      element.removeEventListener("error", finish);
      seeks.delete(stop);
      this.pendingSeeks = Math.max(0, this.pendingSeeks - 1);
    };
    seeks.add(stop);
    const finish = () => {
      stop();
      if (this.pendingSeeks === 0 && !this.queuedReport(element)) {
        this.dispatchEvent(new Event("seeked"));
        this.emitTime(true);
      }
    };
    // Never stay "seeking" forever when an event goes missing, nor wait on
    // the seek queued behind this one.
    const timer = setTimeout(() => {
      this.queued.delete(element);
      finish();
    }, 3000);
    element.addEventListener(done, finish);
    element.addEventListener("error", finish);
  }

  private preloadNext() {
    const next = this.segments[this.index + 1];
    if (next) this.load(this.elements[1 - this.active], next, next.start, false);
  }

  private cancelLoop() {
    cancelAnimationFrame(this.frame);
    clearTimeout(this.heldVideoTimer);
    this.heldVideoTimer = undefined;
  }

  // A held video emits no timeupdate in a hidden window where animation frames
  // have stopped. Recheck the audio clock when the picture or playback is due.
  private wakeForHeldVideo(gap = Infinity) {
    if (this.heldVideoTimer !== undefined) return;
    const end = Math.min(this.duration, this.auditionEnd ?? this.preview?.end ?? Infinity);
    const delay = Math.min(gap, end - this.time);
    this.heldVideoTimer = setTimeout(() => {
      this.heldVideoTimer = undefined;
      this.step();
    }, Math.ceil(delay * 1000));
  }

  private loop = () => {
    if (!this.playing || this.disposed) return;
    this.step();
    // A loop seek starts its own animation chain when the clock is ready.
    if (this.playing && !this.waiting) this.frame = requestAnimationFrame(this.loop);
  };

  private finishPreview(range: PreviewRange) {
    if (this.looping) this.seek(range.start);
    else this.stopAt(range.last);
  }

  /** Follow the clock: show the clip at its time, switching at a cut. */
  private step() {
    if (!this.playing || this.waiting || this.index < 0) return;
    const time = this.clock.time;
    if (this.auditionEnd !== null) {
      if (time >= this.auditionEnd) return this.stopAt(this.auditionEnd);
    } else if (this.preview && time >= this.preview.end) return this.finishPreview(this.preview);
    if (time >= this.duration) {
      this.stopAt(this.duration);
      this.dispatchEvent(new Event("ended"));
      return;
    }
    this.time = time;
    const index = this.segmentAt(time);
    if (index !== this.index) this.switchTo(index);
    const segment = this.segments[this.index];
    const target = sourceTime(segment, time);
    const first = this.firstPicture(segment);
    if (target < first) {
      this.followers[this.active].hold();
      this.wakeForHeldVideo(first - target);
    } else {
      // Don't let the muted picture run past a single-frame preview while the sound starts.
      const last = this.preview && this.auditionEnd === null
        ? sourceTime(segment, this.preview.last)
        : segment.end;
      this.followers[this.active].play(target, last);
      if (target >= last) this.wakeForHeldVideo();
    }
    this.emitTime(false);
  }

  /** Show clip `index`, reached while playing, on the standby element, which normally has it loaded. */
  private switchTo(index: number) {
    const next = this.segments[index];
    const previous = this.active;
    this.active = 1 - this.active;
    this.index = index;
    const element = this.elements[this.active];
    const to = sourceTime(next, this.time);
    if (element.dataset.src !== next.url || Math.abs(element.currentTime - to) > 0.25) {
      this.load(element, next, to, false);
    }
    this.followers[previous].hold();
    this.preloadNext();
    this.emitActive();
    this.emitTime(true);
  }

  private emitActive() {
    this.dispatchEvent(new Event("activechange"));
  }

  private emitTime(force: boolean) {
    const now = performance.now();
    if (!force && now - this.lastTimeUpdate < TIME_UPDATE_INTERVAL_MS) return;
    this.lastTimeUpdate = now;
    this.dispatchEvent(new Event("timeupdate"));
  }
}
