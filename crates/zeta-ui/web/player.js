// player.js: a service's compressed picture (plan 50, spec 5.3) in a muted `<video>` through
// Media Source. The node sends an `fmp4` stream as an `init` frame (the initialisation
// segment, with its MIME string) and then one fragment (`moof` + `mdat`) per picture, each
// with the node's wall-clock release time (`start_ns`). The fragments carry the broadcast's
// own decode times, so the element's timeline starts wherever the broadcast is, never at zero.
// The player maps media time to the node's clock by each fragment (its `tfdt` and the init's
// `mdhd` timescale, read here, against its `start_ns`), and video.js hands it the clock the
// picture is to follow (clockChooser's, as for the canvas).
//
//   canMse(mime) -> bool   MediaSource.isTypeSupported(mime); false without Media Source.
//   codecOf(mime) -> string   the `codecs` parameter of a MIME string (the whole string
//       without one).
//   new MsePlayer(videoEl, {onStatus, onShown, onFailed, canPlay = canMse})
//       onStatus(text | null): a sentence for the tile (null clears it): `this browser cannot
//       play <codec>`, or a failure's words, which go once a picture plays again.
//       onFailed(text): the element or its SourceBuffer failed (a decode error, a SourceBuffer
//       that could not be made or would not take the pictures, a second full buffer): it lets
//       every fragment go until the next init, which the caller gets by opening its socket
//       again (the node gives a new socket the kept init). onShown(frameNs, nowMs, count): `count`
//       new pictures were presented, the newest of span `frameNs` (null before a mapping),
//       at `nowMs` on performance.now()'s clock: per requestVideoFrameCallback where the
//       browser has it (`nowMs` its expectedDisplayTime), else from getVideoPlaybackQuality()
//       at each tick (`nowMs` the tick's; `shownBy` says which).
//     init(mime, bytes, afresh = false) -> bool   starts afresh on an initialisation segment:
//         what was buffered is removed (or a new MediaSource is made: the first time, after a
//         failure, while none is open with its SourceBuffer, for a new MIME string the
//         SourceBuffer cannot changeType to, or `afresh`: the init of another program, a new
//         generation). false (and onStatus) when `canPlay(mime)` refuses it: the element is
//         left as it is.
//     append(bytes, startNs)   one fragment; queued while the SourceBuffer updates, at most
//         OPS_MAX waiting (more fails the player); let go after a failure. Trims as tick does.
//     tick(clockNs, clockRate = 1)   per animation frame, `clockNs` the span to show now and
//         `clockRate` the pace that clock keeps (clockChooser's `rate`: SLEW_RATE while it
//         joins the sound). The target media position is the one whose span is clockNs. Within
//         SEEK_S of it the error is taken up by playbackRate, clockRate times [RATE_MIN,
//         RATE_MAX]. It seeks to the target, held within what is buffered (the newest buffered
//         picture when the target is past it), but only forward (the first seek after an init
//         excepted: a new timeline): more than SEEK_S out, or JUMP_S behind (a clock that
//         jumped ahead), after the tab returns to `visible`, when the position is in no
//         buffered range, or when the target is in another one. A target behind the position
//         is never sought: the element plays at clockRate x RATE_MIN until the clock comes
//         (and a sound clock standing behind long enough is left for the arrival clock, by
//         clockChooser), so a picture never goes back. Before the first buffered picture is
//         due after an init the element waits paused on it; after that it never stops for the
//         clock. Buffered media more than KEEP_S behind the position, or KEEP_S + SEEK_S behind
//         the newest (a hidden tab's position stands), is removed.
//     hold()   pauses the element (the test hook zetaVideo.hold, in place of tick).
//     videoTime   the element's position (s, media time) or null; bufferedS: buffered ahead
//         of it (s) or null; waiting: operations queued for the SourceBuffer; failed; shownNs:
//         the span of the newest picture shown (the never-older rule is judged by it: no seek
//         lands on an older span, the first after an init included); shownBy:
//         "frame-callback" or "playback-quality". onShown is not called while failed (a
//         picture decoded before a failure may still be presented after it). A refusal's
//         words stay until an init plays; a failure's go once a picture plays.
//     close()   lets the element go (no source) and stops listening to it.

export const RATE_MIN = 0.95;
export const RATE_MAX = 1.05;
// Further from the target than this (s): seek rather than nudge.
export const SEEK_S = 1;
// Buffered media kept behind the position (s); it is removed in steps of TRIM_STEP_S.
export const KEEP_S = 10;
const TRIM_STEP_S = 2;
// playbackRate = 1 - error * RATE_GAIN (error in s, position less target), within the bounds
// and in steps of RATE_STEP (a sound clock moves in steps of its own, about 10 ms, which the
// rate should not chase): 50 ms out is the full 5 %. Within RATE_DEADBAND_S it is 1.
const RATE_GAIN = 1;
const RATE_STEP = 0.01;
const RATE_DEADBAND_S = 0.01;
// A seek past the newest buffered picture lands this far before the buffered end.
const EDGE_S = 0.05;
// A clock that jumps ahead of the position by more than this (s) is followed by a seek, as the
// canvas skips the pictures between (a nudge of 5 % would take 20 times as long).
export const JUMP_S = 0.15;
// The most operations waiting for the SourceBuffer (about 2.5 s of pictures at 25 a second).
export const OPS_MAX = 64;
// A seek pending this long (ms) is taken as stuck and given a new target.
export const SEEK_STUCK_MS = 500;

export function canMse(mime) {
  return typeof MediaSource !== "undefined" && typeof mime === "string" && MediaSource.isTypeSupported(mime);
}

export function codecOf(mime) {
  const m = /codecs\s*=\s*"?([^";]+)"?/i.exec(mime ?? "");
  return m ? m[1].trim() : String(mime);
}

// The boxes of `u8` between `start` and `end`: {type, body, end} (body: where its content starts).
function* boxes(u8, start = 0, end = u8.byteLength) {
  const dv = new DataView(u8.buffer, u8.byteOffset, u8.byteLength);
  let at = start;
  while (at + 8 <= end) {
    let size = dv.getUint32(at);
    let head = 8;
    if (size === 1) {
      if (at + 16 > end) return;
      size = Number(dv.getBigUint64(at + 8));
      head = 16;
    } else if (size === 0) size = end - at;
    if (size < head || at + size > end) return;
    const type = String.fromCharCode(u8[at + 4], u8[at + 5], u8[at + 6], u8[at + 7]);
    yield { type, body: at + head, end: at + size };
    at += size;
  }
}

// The box at `path` (each name a child of the one before), or null.
function boxAt(u8, path) {
  let [start, end, found] = [0, u8.byteLength, null];
  for (const name of path) {
    found = null;
    for (const b of boxes(u8, start, end)) {
      if (b.type === name) {
        found = b;
        break;
      }
    }
    if (!found) return null;
    [start, end] = [found.body, found.end];
  }
  return found;
}

// The first track's timescale (ticks a second) of an initialisation segment, or null.
export function timescaleOf(init) {
  const mdhd = boxAt(init, ["moov", "trak", "mdia", "mdhd"]);
  if (!mdhd) return null;
  const dv = new DataView(init.buffer, init.byteOffset, init.byteLength);
  const at = mdhd.body + (init[mdhd.body] === 1 ? 20 : 12);
  return at + 4 <= mdhd.end ? dv.getUint32(at) || null : null;
}

// The presentation time (s) of a fragment's first picture: its `tfdt` base decode time plus
// the first sample's composition offset in `trun`, at `timescale`; null when it has none.
export function fragmentTime(frag, timescale) {
  if (!timescale) return null;
  const tfdt = boxAt(frag, ["moof", "traf", "tfdt"]);
  if (!tfdt) return null;
  const dv = new DataView(frag.buffer, frag.byteOffset, frag.byteLength);
  const v1 = frag[tfdt.body] === 1;
  if (tfdt.body + (v1 ? 12 : 8) > tfdt.end) return null;
  const base = v1 ? Number(dv.getBigUint64(tfdt.body + 4)) : dv.getUint32(tfdt.body + 4);
  let cto = 0;
  const trun = boxAt(frag, ["moof", "traf", "trun"]);
  if (trun && trun.body + 8 <= trun.end) {
    const version = frag[trun.body];
    const flags = dv.getUint32(trun.body) & 0xffffff;
    let at = trun.body + 8 + (flags & 0x1 ? 4 : 0) + (flags & 0x4 ? 4 : 0);
    if (dv.getUint32(trun.body + 4) > 0 && flags & 0x800) {
      at += (flags & 0x100 ? 4 : 0) + (flags & 0x200 ? 4 : 0) + (flags & 0x400 ? 4 : 0);
      if (at + 4 <= trun.end) cto = version ? dv.getInt32(at) : dv.getUint32(at);
    }
  }
  return (base + cto) / timescale;
}

// The index of the buffered range holding `t`, or -1.
function rangeOf(b, t) {
  for (let i = 0; i < b.length; i++) if (t >= b.start(i) && t <= b.end(i)) return i;
  return -1;
}

const clamp = (x, lo, hi) => Math.min(hi, Math.max(lo, x));

export class MsePlayer {
  constructor(videoEl, { onStatus = () => {}, onShown = () => {}, onFailed = () => {}, canPlay = canMse } = {}) {
    Object.assign(this, { video: videoEl, onStatus, onShown, onFailed, canPlay });
    // ms, sb, url: the MediaSource, its SourceBuffer and object URL; ops: what waits for the
    // SourceBuffer ({append}, {removeAll}, {remove: [from, to]}, {change: mime}); mime,
    // timescale: of the init in force; offsetNs: a picture's span less its media time (ns).
    Object.assign(this, { ms: null, sb: null, url: null, ops: [], mime: null, timescale: null });
    Object.assign(this, { offsetNs: null, reseek: true, closed: false, starting: false, retried: false });
    // failed: the element or its SourceBuffer failed, until the next init (fragments are let
    // go meanwhile); noted: words are on the tile, cleared once a picture plays; newTimeline:
    // since the init, before its first seek (the one seek that may go back: a new timeline);
    // waitingFirst: since the init, before the clock reached the first buffered picture.
    Object.assign(this, { failed: false, noted: false, newTimeline: true, waitingFirst: true });
    // shownNs: the span of the newest picture shown (never-older is judged by it); sticky: the
    // words are a refusal, which pictures of the stream before it do not clear.
    Object.assign(this, { shownNs: null, sticky: false, seekAt: -Infinity });
    this.listening = new AbortController();
    const signal = this.listening.signal;
    document.addEventListener(
      "visibilitychange",
      () => {
        if (document.visibilityState === "visible") this.reseek = true;
      },
      { signal },
    );
    videoEl.addEventListener(
      "error",
      () => {
        const e = videoEl.error;
        if (this.ms && e) this.fail(`the picture could not be played: ${e.message || "error " + e.code}`);
      },
      { signal },
    );
    this.frames = 0;
    this.callback = null;
    this.shownBy = "requestVideoFrameCallback" in videoEl ? "frame-callback" : "playback-quality";
    if (this.shownBy === "frame-callback") this.watchFrames();
  }

  watchFrames() {
    // Each callback is one new picture on the screen (pictures the compositor replaced before
    // a callback ran were never seen, so they are not counted), at the time the compositor
    // expects to show it: the element's pictures do not wait for the page's own thread.
    this.callback = this.video.requestVideoFrameCallback((now, meta) => {
      if (this.closed) return;
      this.shown(this.nsAt(meta.mediaTime), meta.expectedDisplayTime ?? now, 1);
      this.watchFrames();
    });
  }

  // Pictures play: words a failure left on the tile go (a refusal's stay until an init plays).
  // Nothing counts while the player has failed: a picture decoded before the failure may
  // still reach the screen after it.
  shown(ns, nowMs, count) {
    if (this.failed) return;
    if (ns !== null && (this.shownNs === null || ns > this.shownNs)) this.shownNs = ns;
    if (this.noted && !this.sticky) this.status(null);
    this.onShown(ns, nowMs, count);
  }

  // Words for the tile; `sticky` ones (a refusal) are cleared by an init that plays, not by
  // a picture.
  status(text, sticky = false) {
    this.noted = !!text;
    this.sticky = !!text && sticky;
    this.onStatus(text);
  }

  // The element or its SourceBuffer failed: what waits is let go, fragments are let go until
  // the next init, the words go on the tile and onFailed(text) asks for that init.
  fail(text) {
    if (this.failed || this.closed) return;
    this.failed = true;
    this.ops = [];
    this.status(text);
    this.onFailed(text);
  }

  // The span (ns, node clock) of media time `t` (s), or null before a mapping.
  nsAt(t) {
    return this.offsetNs === null || !Number.isFinite(t) ? null : this.offsetNs + t * 1e9;
  }

  get videoTime() {
    return this.ms ? this.video.currentTime : null;
  }

  get bufferedS() {
    const b = this.ms ? this.video.buffered : null;
    if (!b || !b.length) return null;
    return Math.max(0, b.end(b.length - 1) - this.video.currentTime);
  }

  // What waits for the SourceBuffer (at most OPS_MAX).
  get waiting() {
    return this.ops.length;
  }

  init(mime, bytes, afresh = false) {
    if (this.closed) return false;
    if (!this.canPlay(mime)) {
      this.status(`this browser cannot play ${codecOf(mime)}`, true);
      return false;
    }
    if (this.noted) this.status(null);
    const failed = this.failed;
    Object.assign(this, { failed: false, retried: false, offsetNs: null, reseek: true });
    Object.assign(this, { newTimeline: true, waitingFirst: true });
    this.timescale = timescaleOf(bytes);
    const changeable = this.sb && "changeType" in this.sb;
    const open = this.ms && this.ms.readyState === "open" && this.sb;
    if (afresh || failed || !open || this.video.error || (mime !== this.mime && !changeable)) {
      this.mime = mime;
      this.fresh();
    } else {
      this.ops = [];
      try {
        this.sb.abort();
      } catch {}
      this.ops.push({ removeAll: true });
      if (mime !== this.mime) this.ops.push({ change: mime });
      this.mime = mime;
    }
    this.ops.push({ append: bytes });
    this.run();
    return true;
  }

  append(bytes, startNs) {
    if (this.closed || !this.ms || this.failed) return;
    if (this.ops.length >= OPS_MAX) {
      // The SourceBuffer is not taking them (never opened, or stuck): start again.
      this.fail("the picture could not be played: the browser stopped taking its pictures");
      return;
    }
    const t = fragmentTime(bytes, this.timescale);
    if (t !== null && Number.isFinite(startNs)) this.offsetNs = startNs - t * 1e9;
    // Spans more than KEEP_S older than the newest shown: never-older starts again from what
    // comes. A span is the node's wall-clock release time, which only moves forward (media
    // time is what steps back), so such a step means the host's clock was set back.
    if (this.shownNs !== null && startNs < this.shownNs - KEEP_S * 1e9) this.shownNs = null;
    this.ops.push({ append: bytes });
    this.run();
    this.trim();
  }

  // A new MediaSource on the element, its SourceBuffer made once it opens.
  fresh() {
    this.release();
    const ms = new MediaSource();
    Object.assign(this, { ms, sb: null, ops: [] });
    this.url = URL.createObjectURL(ms);
    const signal = this.listening.signal;
    ms.addEventListener(
      "sourceopen",
      () => {
        if (this.ms !== ms || this.closed) return;
        URL.revokeObjectURL(this.url);
        this.url = null;
        try {
          this.sb = ms.addSourceBuffer(this.mime);
        } catch (e) {
          this.fail(`this browser cannot play ${codecOf(this.mime)} (${e.message})`);
          return;
        }
        this.sb.mode = "segments";
        this.sb.addEventListener("updateend", () => this.run(), { signal });
        this.sb.addEventListener("error", () => this.fail("the picture could not be decoded"), { signal });
        this.run();
      },
      { once: true, signal },
    );
    this.video.src = this.url;
  }

  // Gives the SourceBuffer the next thing waiting, unless it is busy.
  run() {
    const sb = this.sb;
    if (this.closed || this.failed || !sb || this.ms.readyState !== "open") return;
    while (this.ops.length && !sb.updating) {
      const op = this.ops.shift();
      try {
        if (op.change) sb.changeType(op.change);
        else if (op.removeAll || op.remove) {
          const b = sb.buffered;
          const [from, to] = op.remove ?? [0, b.length ? b.end(b.length - 1) : 0];
          if (to > from) sb.remove(from, to);
        } else {
          sb.appendBuffer(op.append);
          this.retried = false;
        }
      } catch (e) {
        if (e.name === "QuotaExceededError" && op.append && !this.retried) {
          // Full: what is behind the position goes first, then the fragment again.
          this.retried = true;
          const pos = this.video.currentTime;
          this.ops.unshift({ remove: [0, Math.max(0, pos - 1)] }, op);
        } else if (op.append) {
          this.fail(`the picture could not be played: ${e.message}`);
          return;
        }
      }
    }
  }

  // Buffered media more than KEEP_S behind the position goes, and more than KEEP_S + SEEK_S
  // behind the newest (a position standing still: a hidden tab), in steps of TRIM_STEP_S.
  trim() {
    const b = this.video.buffered;
    if (!b.length || this.ops.some((o) => o.remove)) return;
    const [first, last] = [b.start(0), b.end(b.length - 1)];
    const cut = Math.max(this.video.currentTime - KEEP_S, last - KEEP_S - SEEK_S);
    if (cut - first > TRIM_STEP_S) {
      this.ops.push({ remove: [first, cut] });
      this.run();
    }
  }

  tick(clockNs, clockRate = 1) {
    const v = this.video;
    if (this.closed || !this.ms || this.failed || !Number.isFinite(clockNs) || this.offsetNs === null) return;
    if (this.shownBy === "playback-quality") this.countFrames();
    const b = v.buffered;
    // A seek still pending after SEEK_STUCK_MS is given a new target: one to media the
    // browser then let go (deltas after a gap, before their key) never completes.
    if (!b.length || (v.seeking && performance.now() - this.seekAt < SEEK_STUCK_MS)) return;
    const target = (clockNs - this.offsetNs) / 1e9;
    const pos = v.currentTime;
    const [first, last] = [b.start(0), b.end(b.length - 1)];
    const here = rangeOf(b, pos);
    const there = rangeOf(b, target);
    const error = pos - target;
    // Never older than shown, by span: a seek lands no earlier than the newest picture shown
    // (on the timeline of the init in force), and none goes to an older span.
    const floor = this.shownNs === null ? -Infinity : (this.shownNs - this.offsetNs) / 1e9;
    const to = clamp(Math.max(target, floor), first, Math.max(first, last - EDGE_S));
    const toNs = this.nsAt(to);
    const older = this.shownNs !== null && toNs !== null && toNs < this.shownNs - 1e6;
    const seek = this.reseek || here < 0 || (there >= 0 && there !== here) || Math.abs(error) > SEEK_S || to - pos > JUMP_S;
    // A seek goes forward only, but for the first after an init (a new timeline, whose media
    // positions may be earlier), and never to a span older than one shown. Ahead of the
    // clock, the element slows to the band's floor instead; a clock standing behind long
    // enough leaves the sound (clockChooser) for the arrival clock.
    if (seek && !older && (to - pos > 1e-3 || this.newTimeline)) {
      if (Math.abs(to - pos) > 1e-3) {
        v.currentTime = to;
        this.seekAt = performance.now();
      }
      [this.reseek, this.newTimeline] = [false, false];
      this.rate(clockRate);
    } else {
      this.reseek = false;
      const nudge = Math.abs(error) < RATE_DEADBAND_S ? 1 : clamp(1 - error * RATE_GAIN, RATE_MIN, RATE_MAX);
      this.rate(clockRate * nudge);
    }
    // Before the first buffered picture is due after an init, the element waits on it; after
    // that it never stops for the clock.
    if (this.waitingFirst && target < first) v.pause();
    else {
      this.waitingFirst = false;
      this.play();
    }
    this.trim();
  }

  rate(r) {
    const q = Number((Math.round(r / RATE_STEP) * RATE_STEP).toFixed(3));
    if (this.video.playbackRate !== q) this.video.playbackRate = q;
  }

  play() {
    const v = this.video;
    if (!v.paused || this.starting) return;
    this.starting = true;
    // A muted element may play without a gesture; a refusal (or a pause meanwhile) is not an
    // error of the page's.
    Promise.resolve(v.play())
      .catch((e) => {
        if (e && e.name === "NotAllowedError") this.status("the browser will not play the picture without a click");
      })
      .finally(() => {
        this.starting = false;
      });
  }

  hold() {
    this.video.pause();
  }

  // Without requestVideoFrameCallback: the pictures the element has presented since the last
  // tick, from its playback quality.
  countFrames() {
    const q = this.video.getVideoPlaybackQuality?.();
    if (!q) return;
    const n = q.totalVideoFrames - q.droppedVideoFrames;
    if (n > this.frames) this.shown(this.nsAt(this.video.currentTime), performance.now(), n - this.frames);
    this.frames = n;
  }

  release() {
    if (this.url) URL.revokeObjectURL(this.url);
    this.url = null;
    if (this.sb && this.ms?.readyState === "open") {
      try {
        this.sb.abort();
      } catch {}
    }
    this.sb = null;
  }

  close() {
    if (this.closed) return;
    this.closed = true;
    this.listening.abort();
    if (this.callback !== null) this.video.cancelVideoFrameCallback?.(this.callback);
    this.release();
    this.ms = null;
    this.ops = [];
    this.video.pause();
    this.video.removeAttribute("src");
    this.video.load();
  }
}
