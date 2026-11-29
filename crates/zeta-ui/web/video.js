// video.js: a running `video_decode` job's picture on the page (plan 28.2 spec 5.3).
//
// The tag thumbnail: overlays.js puts a `canvas.video-thumb[data-job]` (64x48) in a video
// job's tag and hands it over (openThumb/closeThumb); one `thumb` socket while the canvas is
// laid out (not in a `.thin` or hidden rail tag) and the pane is not shown. The Video pane
// (#video, a `full` pane, panes.js): the selected feed at the view's `video` profile, a status
// line and a strip of every running feed on every source (`thumb` sockets; the selected cell is
// drawn from the main socket, or from the tile's `<video>` every STRIP_COPY_MS for a
// compressed picture); leaving it closes them and reopens the tags'. A thumbnail socket reads
// the job's stream with role `thumb` when it has one (a service's small JPEGs, opened with no
// `video=` profile and shown as they come), else the job's own stream under the `thumb`
// profile.
//
// Exports: stats (window.zetaVideo, e2e): {drawn, sockets} and sockets_main, sockets_thumb,
// sockets_events (the pane's per-radio feeds; `sockets` counts the pictures'), and of the main
// picture (the pane's, not a thumbnail's): `shown` (pictures drawn; for a compressed picture,
// pictures the `<video>` presented: one per requestVideoFrameCallback, else the growth of its
// playback quality's frames less dropped ones, as `shownBy` says), `maxGapMs` (the longest
// interval between two shown pictures since the reset: a new main picture, or a test setting
// shown and maxGapMs to 0; for the `<video>`, by its expected display times), `skewMs` (the
// last shown picture's start_ns less the sound clock when it was shown, ms; null when it was
// not shown by the sound clock) and `clock` (the clock its queue, or its player, went by at
// the last animation frame: "sound", "arrival" or "joining", on its way to the sound; null
// for a new main picture or an analogue one), `player` ("canvas" for whole pictures, "mse"
// for a compressed one in the `<video>`, "webcodecs" kept for a later player; null for a new
// main picture), `videoTime` (the `<video>`'s position, s of the broadcast's own media time)
// and `bufferedS` (what it has buffered ahead of that, s), both null on the canvas;
// `mseOps` (operations waiting for its SourceBuffer), `mseFailures` (the player's failures),
// `mseRecoveries` (sockets opened again after one: RECOVER_MS doubling, MSE_RECOVERIES in a
// row at most), `lastNote` (the last words put over the tile). Test hooks: `hold = true`
// pauses the `<video>` and its player's tick in its place (as a hidden tab's would stand
// still); `testRefuse = "<codec prefix>"` makes such codecs unplayable (a browser without
// them); `testCorrupt = n` turns the next n fragments into garbage (a decode failure), and
// `testCorruptAt = n` the n-th after each init; `testKeep = true` (before the picture opens)
// keeps its init and recent fragments, and `testReplay(seconds)` gives them again (an init
// whose first key is older than what was shown). `mseFailedAt`: performance.now() of the
// recent failures, `mseInitAt` of the recent inits; `lastShownNs`: the span of the last picture the `<video>` presented.
// `words`: the words under the main tile (pictureWords; null when none).
// `generation`: the main picture's init's generation (the node numbers each program of a
// stream: a restart, a step or a row starts a new one; 0 for a stream that numbers none),
// `generations`: how often a new one started the player afresh, `strayKeys`: key pieces let
// go for being of another generation than the init in hand.
// `PIECE_CREDITS`, `PIECE_TOPUP`: the credit a service's main socket grants. And
//   mountVideo(api, {panes, view, el, jobs, shownSource, play, playingJob}) -> Video   jobs():
//       every source's job_list; shownSource(): the waterfall's (overlays.js hands over its
//       lock events; while shown, each other source with a video job has its event feed
//       subscribed); play(job): plays the job's own sound on this page, or stops it while it
//       plays (app.js, as the job row's ▶); playingJob(): the id of the job whose sound this
//       page plays (a mix's while the mix plays), or null
//     eligible()   any running video job or listed multiplex;  openThumb(jobId, canvas) / closeThumb(jobId)
//     onLock(jobId, event)   `nolock` on the job's thumbnails while `locked` is false; status
//     sync()   after each jobs poll: strip, selection (its job stopped: the next feed, none:
//         panes.select(null); a service the picker attached is selected at once and kept until
//         the list shows it, ATTACH_POLLS at most), feeds, and a new look-up for each picture
//         without a socket
//     refresh()   on a source switch;  show() / hide()   panes.js;  destroy()
//     select(jobId)   shows that feed. The sound follows the shown service: when the page
//         plays the sound of the running service it leaves, it plays the chosen one's instead
//         (play), or, when the chosen one has none (a picture-only service, an analogue
//         feed), stops (play on the job that plays). A service watched from the picker
//         (`button.video-service`, replacing or added) is followed the same way.
//     paintSound()   the sound button against playingJob() (app.js, whenever the sound changes)
// The pane's DOM: `.video-status` (hovered: `div#host-box`, see hostSentence) (`span.text`
// `<source> · <centre MHz> · <system> <lock> ·
// <n> f/s · <snr> dB · <profile>`, a service's `<source> · <name> · <n> f/s`; for a service, a
// `button.video-sound` (`aria-pressed` while the page plays the service's own sound, titled
// `Sound` / `Stop sound`, calling play(job); disabled, titled `this service has no sound`, for
// one attached without sound; hidden for an analogue feed), `button.video-profile` naming the
// other profile: sets the view's `video`), `.video-stage > canvas.video-main[data-job]`,
// `video.video-main[data-job]` (muted, playsinline; shown instead of the canvas while the
// frame in hand is compressed) and `.video-note` (words over the tile: `this browser cannot
// play <codec>`; the tile keeps its last picture), `.video-strip >
// .thumb-cell[data-job] > canvas.video-thumb[data-job]` (`.selected` on the shown feed's;
// `nolock` on cell and canvas while the last lock event says so). A frame is a PNG (a service's:
// a JPEG) in the envelope, decoded with createImageBitmap (the CSP allows no blob: images), one
// decode at a time and in order (at most QUEUE_MAX waiting); or a piece of a compressed picture
// (`payload.format` "fmp4", `part` init, key or delta), which goes to an MsePlayer (player.js):
// each init starts it afresh, each fragment is appended with its span, and its clock is the
// queue's (clockChooser over the fragments' spans), handed to the player per animation frame
// with the pace it keeps.
//
// When a picture is shown (plan 50, spec 5.1). An analogue picture (a `video_decode` job's) is
// drawn as soon as it is decoded, a newer frame replacing one waiting: latency matters there
// and it has no paced sound. A service's picture (a job whose graph has an `av_decode` node:
// `paced()`, given where the Picture is made) is paced: its frame's span (`start_ns`) is on
// the node's wall clock, and a decoded picture whose span advances on the last one's waits in
// a queue (trimCount: at most QUEUE_MAX pictures and SOUND_TRAIL_MAX_NS of spans, the oldest
// dropped) and is drawn on requestAnimationFrame once the clock reaches it (dueIndex; older
// ones due by then are dropped unseen). The clock (clockChooser) follows the sound this page
// plays (audio.js soundingNs) when that is the mix or the picture's own job and it trails the
// newest picture by no more than the queue holds (nor leads it by more than SOUND_NEAR_NS);
// else the picture's arrivalClock: its first picture is due ARRIVAL_HOLD_MS after it came, the
// rest by their spans. So a picture never stops while pictures come: the queue only ever drops
// a picture the clock has passed; a sound clock out of range is left at once and taken again
// only after SETTLE_MS in range; and the clock shown by never goes back: when the one it
// follows is behind it, it runs at SLEW_RATE until that one catches up (`joining` the sound).
// A paced frame whose span does not advance (none, or the same as the last) is drawn on
// arrival too; a span that steps back drops what waits and starts both clocks again.
//   dueIndex(queue, nowNs) -> the index of the newest queued picture ({startNs}) whose startNs
//       is at most nowNs, or -1.
//   trimCount(queue) -> how many of the queue's oldest to drop: those over QUEUE_MAX, and
//       those more than SOUND_TRAIL_MAX_NS before the newest.
//   soundInRange(queue, soundNs, newestNs = the newest queued span) -> bool   soundNs is not
//       null, trails newestNs by no more than the queue holds (SOUND_TRAIL_MAX_NS, or
//       QUEUE_MAX pictures at the queue's own rate when that is less) and leads it by no more
//       than SOUND_NEAR_NS (true too with nothing queued, so a start follows the sound).
//   clockChooser() -> {pick(queue, soundNs, arrivalNs, nowMs) -> {ns, clock, rate}, last, switches,
//       reset()}   pick(): the clock to show the queue by at `nowMs` (performance.now()). It
//       follows the sound while soundInRange; once it has left it, again only after the sound
//       has been in range for SETTLE_MS; else the arrival clock (arrivalNs; null before the
//       first picture). The value shown by (`ns`) never goes back: a clock followed that is
//       behind it is joined at SLEW_RATE of real time. `clock` is "sound" (following it and on
//       it), "joining" (following it, still ahead of it) or "arrival"; `rate`: the pace `ns`
//       keeps (SLEW_RATE while it waits for the clock followed, else 1: a player whose element
//       has its own clock plays at it). `last`: the ns of the last pick (null before one);
//       `switches`: how often it changed the clock it follows.
//   arrivalClock(holdMs = ARRIVAL_HOLD_MS) -> {see(startNs, nowMs) -> bool, nowNs(nowMs),
//       reset()}   see(): a picture of that span came at `nowMs` (performance.now()); the
//       first anchors the clock (its span due holdMs later), and so does one that would be due
//       more than ARRIVAL_LATE_MS ago or more than holdMs + ARRIVAL_EARLY_MS ahead; true when
//       it anchored. nowNs(): the span due at `nowMs`, null before the first.
// Under the stage, `.video-words` (`.empty`, its room kept, when there is nothing to say): why the shown service's
// picture is missing or reduced (pictureWords), with a `button.video-dismiss` on a service
// that failed; the stage is `.failed` (dimmed) then. A service job that failed keeps its tile
// and its cell until it is dismissed (on this page) or the same service of the same multiplex
// runs again. Each strip cell has a `span.words` (the same words, its title the whole line)
// and is `.missing` (dimmed, marked `no picture`) while its main picture is missing
// (pictureMissing), `.failed` (marked `failed`) once its job failed: its thumbnails may keep
// moving meanwhile, so the cell says so. The status line is focusable: the host box opens on
// keyboard focus as on the pointer, and Escape closes it.
//   pictureWords(job, stuck = false) -> string | null   the words under a service's tile, from
//       its job's record as the node words them: `failed: <reason>` for a job that failed;
//       else, while the picture is missing (the node's `picture_missing`, or `stuck`: the
//       page has shown none for a while), `reception damaged` when the node says its input
//       is; then the context's `picture` (`x264 at half rate (…)`, `vaapi waits for … (lost:
//       …)`, a given-up `none (…)` as `no picture: …`), after `no picture; ` while the node
//       says the picture is missing and those words are not already a wait or a give-up; or
//       `no pictures from the node` (the node's flag) or `no pictures shown` (the page's own).
//   failureOf(job) -> string   one failure of a job: its id, the start of the run that failed
//       (its context's `service.started_ns`, which the node's service stage writes first thing
//       at each run) and the reason; a dismissal is of that failure only.
//   stillDismissed(dismissed, jobs) -> Set   the dismissed failures still to hide: those that
//       are still a listed job's failure (a job relaunched under its id that fails again, even
//       before a poll saw it run, is another failure, and shows again); DISMISSED_MAX at most.
//   isStuck(lastShownMs, openedMs, nowMs) -> bool   the main tile has shown no picture for
//       STUCK_MS since its last (lastShownMs), or for STUCK_FIRST_MS since it opened before its
//       first (lastShownMs null).
// The words line and each cell's words keep their room when empty (hidden by visibility, a
// fixed height), so words coming and going never resize a tile. A whole picture (the canvas,
// JPEG) needs no generations: each is complete in itself, with no init to match, so a new
// program's pictures are simply drawn.
//   pictureMissing(job) -> bool   the job failed, its picture was given up, or the node says
//       none has come for a while.
// `.video-services` (hidden without one) between stage and strip: a `fieldset.multiplex-services`
// per running multiplex whose transport stream lists services, a `button.video-service` per
// service (watch it, replacing the multiplex's last one) and a `+` (add it beside).
import {
  MAX_AHEAD_S,
  MAX_LEAD_S,
  MIX_LAG_NS,
  hasServiceSound,
  parseEnvelopeRaw,
  soundingJob,
  soundingNs,
} from "./audio.js";
import { MsePlayer, canMse, codecOf } from "./player.js";

export const STRIP_W = 120;
export const STRIP_H = 90;
// A job runs before its streams exist: a picture looks its stream up this many times this far
// apart (as audio.js), then again at each sync() until it has one.
export const STREAM_LOOKUPS = 20;
export const STREAM_LOOKUP_MS = 250;
// A service the picker attached is shown at once and stays selected until the jobs list shows
// it, for at most this many polls (then reconcile picks a running feed as before).
export const ATTACH_POLLS = 5;

// How far the sound clock may legitimately trail a picture that has just come: the sound queued
// ahead of the speaker (audio.js MAX_AHEAD_S, the most before it is cut, and MAX_LEAD_S, the
// most a starved page leads by), the mix's lag (MIX_LAG_NS) and an allowance for the output's
// own latency (OUTPUT_LATENCY_ALLOWANCE_S: a Bluetooth sink adds a few hundred ms): 2.06 s.
export const OUTPUT_LATENCY_ALLOWANCE_S = 0.5;
export const SOUND_TRAIL_MAX_NS =
  (MAX_AHEAD_S + MAX_LEAD_S + OUTPUT_LATENCY_ALLOWANCE_S) * 1e9 + MIX_LAG_NS;
// The queue holds that trail at up to MAX_PICTURE_RATE pictures a second (a faster stream holds
// less, and soundInRange leaves the sound clock sooner). The most decoded pictures waiting to be
// shown, and the most frames waiting to be decoded: 104. The memory bound: at 640 wide, a 4:3
// picture's bitmap is 640 x 480 x 4 B = 1.2 MB, so a full queue is about 128 MB (96 MB at 16:9),
// per paced picture shown (the pane's main one; a thumbnail's pictures come 2 a second).
export const MAX_PICTURE_RATE = 50;
export const QUEUE_MAX = Math.ceil((SOUND_TRAIL_MAX_NS / 1e9) * MAX_PICTURE_RATE) + 1;
// Without a sound clock, how long after it came the first picture is shown: the node paces
// the pictures already, so this absorbs only the socket's and the decoder's jitter (a picture
// later than its time is drawn at once; a gap is a frame shown late).
export const ARRIVAL_HOLD_MS = 150;
// A picture that would be due this long ago, or this long beyond the hold, anchors the arrival
// clock again (a stall, or spans that run off the wall clock).
export const ARRIVAL_LATE_MS = 1000;
export const ARRIVAL_EARLY_MS = 2000;
// The sound clock is the pictures' only while it leads the newest of them by no more than this
// (late pictures; further, it is not their clock). How far it may trail is SOUND_TRAIL_MAX_NS.
export const SOUND_NEAR_NS = 2e9;
// A sound clock that left its range is followed again only after this long back in it, so a
// trail swinging about the limit is not followed in and out (each in-range spell shorter than
// this keeps the arrival clock).
export const SETTLE_MS = 500;
// The pace (of real time) the clock shown by keeps while the clock it follows is behind it:
// pictures then come at most 1.5 times as far apart (60 ms at 25 a second), never stopped.
export const SLEW_RATE = 2 / 3;

// The credit a service's main picture socket keeps granted: compressed pieces are sent in
// order, so what the page holds credit for is what the node may send ahead of what is shown
// (about 1 to 2 s at 25 pictures a second; the other sockets keep api.js's 256 / 128).
export const PIECE_CREDITS = 50;
export const PIECE_TOPUP = 25;
// A compressed picture whose player failed opens its socket again (the node gives a new socket
// the kept init) after RECOVER_MS, doubled for each failure in a row; after MSE_RECOVERIES in
// a row without a picture shown it stops, leaving the words on the tile until the next init.
export const RECOVER_MS = 500;
export const MSE_RECOVERIES = 3;
// The failures in a row are forgotten only after this much playback since the latest init: at
// least SUSTAINED_PICTURES shown over at least SUSTAINED_MS (a stream that plays a moment and
// fails again keeps backing off, and stops).
export const SUSTAINED_PICTURES = 25;
export const SUSTAINED_MS = 1000;

export const stats = { drawn: 0, sockets: 0, sockets_main: 0, sockets_thumb: 0, sockets_events: 0 };
Object.assign(stats, { shown: 0, maxGapMs: 0, skewMs: null, clock: null });
Object.assign(stats, { player: null, videoTime: null, bufferedS: null, shownBy: null });
Object.assign(stats, { mseOps: 0, mseFailures: 0, mseRecoveries: 0, lastNote: null });
Object.assign(stats, { mseFailedAt: [], mseInitAt: [], lastShownNs: null });
Object.assign(stats, { generation: null, generations: 0, strayKeys: 0 });
window.zetaVideo = stats;
// When the main picture last showed one (performance.now()); null after a new main picture.
let shownAt = null;
// The strip's cell of a compressed picture is drawn from the tile's `<video>` this far apart.
export const STRIP_COPY_MS = 250;
// The fragments the test hook testKeep keeps for testReplay (about 8 s at 25 a second).
const KEPT_MAX = 200;
// The open main Picture, for the test hook testReplay (null once it closes): the hook holds
// no Picture of its own.
let mainPicture = null;
stats.testReplay = (seconds) => mainPicture?.replay(seconds) ?? false;
// Whether this page plays a compressed picture's MIME string: canMse, less the codecs whose
// names start with the test hook zetaVideo.testRefuse (a browser without them, for the suite).
const playable = (mime) => {
  const refuse = stats.testRefuse;
  return canMse(mime) && !(typeof refuse === "string" && refuse && codecOf(mime).startsWith(refuse));
};

export function dueIndex(queue, nowNs) {
  for (let i = queue.length - 1; i >= 0; i--) if (queue[i].startNs <= nowNs) return i;
  return -1;
}

export function trimCount(queue) {
  const n = queue.length;
  if (!n) return 0;
  const newest = queue[n - 1].startNs;
  let k = Math.max(0, n - QUEUE_MAX);
  while (k < n - 1 && newest - queue[k].startNs > SOUND_TRAIL_MAX_NS) k++;
  return k;
}

export function soundInRange(queue, soundNs, newestNs = queue.length ? queue[queue.length - 1].startNs : null) {
  if (soundNs === null) return false;
  if (newestNs === null) return true;
  // What the queue holds: the trail, or QUEUE_MAX pictures at its own rate when less. While
  // the sound clock trails by no more, the queue drops only pictures that clock has passed.
  const n = queue.length;
  const interval = n >= 2 ? (queue[n - 1].startNs - queue[0].startNs) / (n - 1) : 0;
  const held = interval > 0 ? Math.min(SOUND_TRAIL_MAX_NS, QUEUE_MAX * interval) : SOUND_TRAIL_MAX_NS;
  const trail = newestNs - soundNs;
  return trail <= held && -trail <= SOUND_NEAR_NS;
}

export function clockChooser() {
  // follow: the clock followed ("sound" | "arrival", null before a pick); since: when the sound
  // came back in range (ms); out, at: the value shown by and when it was picked (ms).
  let follow = null, since = null, out = null, at = null, switches = 0;
  return {
    pick(queue, soundNs, arrivalNs, nowMs) {
      const inRange = soundInRange(queue, soundNs);
      since = inRange ? (since ?? nowMs) : null;
      const settled = follow === null || follow === "sound" || nowMs - since >= SETTLE_MS;
      const want = inRange && settled ? "sound" : "arrival";
      if (follow !== null && want !== follow) switches++;
      follow = want;
      const goal = want === "sound" ? soundNs : arrivalNs;
      let rate = 1;
      if (goal !== null && (out === null || goal >= out)) out = goal;
      else if (out !== null) {
        out += (nowMs - at) * 1e6 * SLEW_RATE;
        rate = SLEW_RATE;
      }
      at = nowMs;
      const clock = want === "arrival" ? "arrival" : out > soundNs ? "joining" : "sound";
      return { ns: out, clock, rate };
    },
    get last() {
      return out;
    },
    get switches() {
      return switches;
    },
    reset() {
      [follow, since, out, at] = [null, null, null, null];
    },
  };
}

export function arrivalClock(holdMs = ARRIVAL_HOLD_MS) {
  let anchor = null; // {ns, ms}: the span `ns` is due at performance.now() `ms`
  return {
    see(startNs, nowMs) {
      if (anchor) {
        const due = anchor.ms + (startNs - anchor.ns) / 1e6;
        if (due >= nowMs - ARRIVAL_LATE_MS && due <= nowMs + holdMs + ARRIVAL_EARLY_MS) return false;
      }
      anchor = { ns: startNs, ms: nowMs + holdMs };
      return true;
    },
    nowNs: (nowMs) => (anchor ? anchor.ns + (nowMs - anchor.ms) * 1e6 : null),
    reset() {
      anchor = null;
    },
  };
}

const isVideo = (j) => !!(j && (j.kind === "video_decode" || j.graph?.nodes?.some(n => n.kind === "av_decode" && n.params?.video)) && j.state && j.state.status === "running");
// A service's picture (paced by the node, shown by the clock); not an analogue one.
const isService = (j) => !!j?.graph?.nodes?.some((n) => n.kind === "av_decode");
const make = (tag, cls) => Object.assign(document.createElement(tag), { className: cls });
const mhz = (job) => (job.tuning ? `${(job.tuning.center_hz / 1e6).toFixed(3)} MHz` : "?");
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

// The first entry of `list` (GET /streams) of `kind` and `role` (null: none, the job's own; a
// service's `thumb` is its small pictures) whose provenance passes `match` and whose id passes
// `usable`; its id, or null.
const entryWhere = (list, kind, match, role = null, usable = () => true) =>
  list.find((x) => x.kind === kind && (x.role ?? null) === role && x.provenance && match(x.provenance) && usable(x.id))
    ?.id ?? null;
const streamWhere = async (api, kind, match) => entryWhere(await api.streams(), kind, match);
const feedOf = (api, source) => streamWhere(api, "event", (p) => p.job === null && p.source === source);

// One video socket of `jobId` at `profile`, each frame drawn on every canvas of `canvases()`,
// only while `alive()` (its job runs). A stream that ended (`closed`) is let go and never
// subscribed again (GET /streams may list it a while after); the next sync() looks again, for
// a new stream of a job that still runs (a restarted graph's).
class Picture {
  // The main picture's options too: video() the tile's `<video>`, onPlayer(kind) when the
  // player changes ("canvas" | "mse"), onNote(text | null) for words over the tile, copies()
  // the canvases drawn from the `<video>` (the strip's cell of the shown job).
  constructor(
    api,
    jobId,
    profile,
    canvases,
    { onFrame = () => {}, alive = () => true, paced = () => false, ...tile } = {},
  ) {
    Object.assign(this, { api, jobId, profile, canvases, onFrame, alive, paced });
    this.video = tile.video ?? null;
    this.onPlayer = tile.onPlayer ?? (() => {});
    this.onNote = tile.onNote ?? (() => {});
    this.copies = tile.copies ?? (() => []);
    this.kind = profile === "thumb" ? "sockets_thumb" : "sockets_main";
    this.main = profile !== "thumb";
    if (this.main) {
      [shownAt, stats.skewMs, stats.clock, stats.generation] = [null, null, null, null];
      [stats.player, stats.videoTime, stats.bufferedS, stats.shownBy] = [null, null, null, null];
    }
    // fromThumb: the socket reads the job's `thumb` stream (whole pictures shown on arrival).
    Object.assign(this, { sub: null, id: null, ended: new Set(), looking: false, closed: false, fromThumb: false });
    // pending: frames to decode, {body, startNs, queued}; queue: decoded pictures waiting to be
    // shown, {bmp, startNs}; lastNs: the newest span received; epoch: counts drop()s, so a
    // decode begun before one is let go.
    Object.assign(this, { busy: false, pending: [], queue: [], lastNs: null, raf: null, epoch: 0 });
    // A compressed picture: its MsePlayer, whether its init plays here, the spans of the
    // fragments given to it ({startNs}, bounded as the queue), the clock at the last tick
    // ({ns, clock, at}) and when the strip's copy was last drawn.
    Object.assign(this, { player: null, playable: false, spans: [], lastClock: null, copiedAt: -Infinity });
    // failures: the player's failures in a row (none since a picture was shown); retry: the
    // timer that opens the socket again after one.
    Object.assign(this, { failures: 0, retry: null });
    // played: pictures shown since the latest init that plays, and since when; sinceInit:
    // fragments since it (the test hook testCorruptAt); kept: the test hook testKeep's init
    // and recent fragments, for testReplay.
    Object.assign(this, { played: { count: 0, since: null }, sinceInit: 0, kept: null, replaying: false });
    // generation: the init in hand's (null before one); keyed: a key of that generation has
    // come since it, so the fragments after it may be appended.
    Object.assign(this, { generation: null, keyed: false });
    if (this.main) mainPicture = this;
    this.mode = null;
    this.arrival = arrivalClock();
    this.chooser = clockChooser();
    this.open();
  }

  // Looks the stream up and subscribes; a no-op while subscribed or looking, and while a
  // failed player waits out its back-off (sync() calls this at every jobs poll).
  async open() {
    if (this.closed || this.sub || this.looking || this.retry !== null || !this.alive()) return;
    this.looking = true;
    let id = null;
    for (let i = 0; i < STREAM_LOOKUPS && id === null && !this.closed; i++) {
      if (i) await sleep(STREAM_LOOKUP_MS);
      id = await this.look();
    }
    this.looking = false;
    if (this.closed || id === null || !this.alive()) return;
    stats.sockets++;
    stats[this.kind]++;
    this.id = id;
    // A service's main picture may be compressed pieces, sent in order: little credit ahead.
    const credit = this.main && this.paced() ? { credits: PIECE_CREDITS, topup: PIECE_TOPUP } : {};
    this.sub = this.api.streamBinary(id, (buf) => this.frame(buf), {
      ...credit,
      // The `thumb` stream is small JPEGs already: sent as they are, under no profile.
      video: this.fromThumb ? null : this.profile,
      onText: (msg) => msg && msg.type === "closed" && this.ended.add(this.id) && this.letGo(),
      onReconnect: async () => (this.id = await this.look()) ?? this.letGo(),
    });
  }

  // The running job's video stream id, unless it is one that ended; null. A thumbnail reads
  // the job's `thumb` stream when it has one (a service's), else its own at the thumb profile.
  async look() {
    const list = this.alive() ? await this.api.streams().catch(() => null) : null;
    if (!list) return null;
    const of = (role) => entryWhere(list, "video", (p) => p.job === this.jobId, role, (id) => !this.ended.has(id));
    const thumb = this.main ? null : of("thumb");
    this.fromThumb = thumb !== null;
    return thumb ?? of(null);
  }

  // Closes the socket for good (the stream is gone); null, for onReconnect.
  letGo() {
    if (!this.sub) return null;
    this.sub.close();
    this.sub = null;
    stats.sockets--;
    stats[this.kind]--;
    return null;
  }

  frame(buf) {
    if (this.closed) return;
    let env = null;
    try {
      env = parseEnvelopeRaw(buf);
    } catch {}
    if (!env) return;
    const payload = env.header.payload || {};
    // (The socket's own pieces are let go while the test hook testReplay plays its own.)
    if (payload.format === "fmp4") return this.replaying ? undefined : this.piece(env, payload);
    // A whole picture: the canvas shows it (after pieces, the stream moved to whole pictures).
    if (this.player) this.toCanvas();
    if (this.main && this.mode !== "canvas") this.setMode("canvas");
    this.onFrame();
    const startNs = env.header.start_ns;
    // The thumb stream's spans are its arrival: shown as they come, not by the clock.
    const timed = !this.fromThumb && this.paced() && Number.isFinite(startNs);
    if (timed && this.lastNs !== null && startNs < this.lastNs) {
      // A span that steps back starts a new timeline: what waits belongs to the old one.
      this.drop();
      this.arrival.reset();
      this.chooser.reset();
      this.lastNs = null;
    }
    const queued = timed && (this.lastNs === null || startNs > this.lastNs);
    if (timed) this.lastNs = startNs;
    if (queued) this.arrival.see(startNs, performance.now());
    // A frame drawn on arrival replaces one of its kind waiting to be decoded, as before.
    else this.pending = this.pending.filter((f) => f.queued);
    this.pending.push({ body: env.body, startNs, queued });
    if (this.pending.length > QUEUE_MAX) this.pending.shift();
    if (!this.busy) this.decode();
  }

  decode() {
    // A queued frame whose successor is already due would be dropped unseen: not decoded (a
    // page that decodes slower than the pictures come keeps to the newest, as before).
    const p = this.pending;
    // (By the clock's value at the last animation frame: only a tick moves the chooser.)
    while (p.length > 1 && p[0].queued && p[1].queued) {
      const ns = this.chooser.last;
      if (ns === null || p[1].startNs > ns) break;
      p.shift();
    }
    const next = p.shift();
    if (!next || this.closed) return;
    this.busy = true;
    const { body, startNs, queued } = next;
    const epoch = this.epoch;
    // A PNG starts 0x89 "PNG"; a service's picture is a JPEG.
    const type = body[0] === 0x89 ? "image/png" : "image/jpeg";
    createImageBitmap(new Blob([body], { type }))
      .then((bmp) => {
        if (this.closed || epoch !== this.epoch) return bmp.close();
        if (!queued) {
          this.show(bmp, startNs, null);
          return bmp.close();
        }
        this.queue.push({ bmp, startNs });
        for (const old of this.queue.splice(0, trimCount(this.queue))) old.bmp.close();
        this.raf ??= requestAnimationFrame(() => this.tick());
      })
      .catch(() => {})
      .finally(() => {
        this.busy = false;
        this.decode();
      });
  }

  // The clock `queue` ({startNs}: the decoded pictures, or a compressed picture's fragments)
  // is shown by now (clockChooser's {ns, clock, rate}), from the sound's while this page plays
  // the mix or this job, and the arrival clock.
  clock(nowMs, queue = this.queue) {
    const playing = soundingJob();
    const sound = playing && (playing.mix || playing.job === this.jobId) ? soundingNs() : null;
    return this.chooser.pick(queue, sound, this.arrival.nowNs(nowMs), nowMs);
  }

  // A piece of a compressed picture (the main picture's only: a thumbnail reads whole ones).
  // An init starts the player afresh (and the clocks with it); a fragment is appended, and
  // its span goes by the clocks as a decoded picture's does.
  piece(env, payload) {
    if (!this.main || !this.video) return;
    const startNs = env.header.start_ns;
    if (!stats.testKeep) this.kept = null;
    else if (!this.replaying) {
      if (payload.part === "init") this.kept = { init: { env, payload }, frags: [] };
      else if (this.kept) this.kept.frags.splice(0, this.kept.frags.push({ env, payload }) - KEPT_MAX);
    }
    if (payload.part === "init") {
      // Whole pictures still waiting from before the stream moved to pieces go.
      this.drop();
      this.player ??= new MsePlayer(this.video(), {
        onStatus: (text) => this.note(text),
        onShown: (ns, nowMs, count) => this.shownMse(ns, nowMs, count),
        onFailed: () => this.recover(),
        canPlay: playable,
      });
      // The init of another program than the one in hand (a new generation): the player
      // starts afresh, with a new Media Source.
      const generation = payload.generation ?? 0;
      const afresh = this.generation !== null && generation !== this.generation;
      [this.generation, this.keyed] = [generation, false];
      this.playable = this.player.init(payload.mime, env.body, afresh);
      if (afresh) stats.generations++;
      stats.generation = generation;
      stats.mseInitAt = [...stats.mseInitAt.slice(-19), performance.now()];
      [this.spans, this.lastNs, this.lastClock] = [[], null, null];
      this.arrival.reset();
      this.chooser.reset();
      if (this.playable) {
        this.setMode("mse");
        stats.shownBy = this.player.shownBy;
        [this.played, this.sinceInit] = [{ count: 0, since: null }, 0];
      }
      return;
    }
    if (!this.playable || !Number.isFinite(startNs)) return;
    // A key of another generation than the init in hand would not decode: it and what
    // follows it are let go until an init of its own comes (the node sends one first).
    if (payload.part === "key") {
      this.keyed = (payload.generation ?? 0) === this.generation;
      if (!this.keyed) stats.strayKeys++;
    }
    if (!this.keyed) return;
    this.onFrame();
    if (this.lastNs !== null && startNs < this.lastNs) {
      // A span that steps back (the node sends an init first; this is the guard).
      this.spans = [];
      this.arrival.reset();
      this.chooser.reset();
    }
    this.lastNs = startNs;
    let body = env.body;
    // The test hooks zetaVideo.testCorrupt = n (the next n fragments are garbage) and
    // testCorruptAt = n (the n-th fragment after each init is): a decode failure the player
    // must recover from.
    this.sinceInit++;
    if (stats.testCorrupt > 0 || this.sinceInit === stats.testCorruptAt) {
      if (stats.testCorrupt > 0) stats.testCorrupt--;
      body = new Uint8Array(body.length).fill(0xff);
    }
    this.player.append(body, startNs);
    stats.mseOps = this.player.waiting;
    this.spans.push({ startNs });
    this.spans.splice(0, trimCount(this.spans));
    this.arrival.see(startNs, performance.now());
    this.raf ??= requestAnimationFrame(() => this.tick());
  }

  // One animation frame of a compressed picture: the clock is picked and handed to the
  // player (zetaVideo.hold, a test hook, pauses the element instead), and its figures shown.
  tickMse() {
    const now = performance.now();
    if (this.playable && this.spans.length) {
      const clock = this.clock(now, this.spans);
      this.lastClock = { ...clock, at: now };
      stats.clock = clock.clock;
      if (stats.hold) this.player.hold();
      else if (clock.ns !== null) this.player.tick(clock.ns, clock.rate);
    }
    [stats.videoTime, stats.bufferedS] = [this.player.videoTime, this.player.bufferedS];
    stats.mseOps = this.player.waiting;
    this.raf = requestAnimationFrame(() => this.tick());
  }

  // The test hook zetaVideo.testReplay(seconds) (with testKeep set before the picture
  // opened): the last init is given again, then the kept fragments of the newest `seconds`
  // (0: the init alone), each as far after the one before as their spans are, while the
  // socket's own pieces are let go: a re-sent init whose first key is older than what was
  // shown, and pictures that keep the clock on those older spans.
  replay(seconds) {
    if (this.closed || !stats.testKeep || !this.kept) return false;
    const { init, frags } = this.kept;
    const newest = frags.length ? frags[frags.length - 1].env.header.start_ns : 0;
    const again = seconds > 0 ? frags.filter((f) => f.env.header.start_ns >= newest - seconds * 1e9) : [];
    this.replaying = true;
    this.piece(init.env, init.payload);
    const t0 = performance.now();
    const first = again.length ? again[0].env.header.start_ns : 0;
    const next = (i) => {
      if (this.closed || i >= again.length) return void (this.replaying = false);
      const due = t0 + (again[i].env.header.start_ns - first) / 1e6;
      setTimeout(() => {
        if (!this.closed) this.piece(again[i].env, again[i].payload);
        next(i + 1);
      }, Math.max(0, due - performance.now()));
    };
    next(0);
    return true;
  }

  // Words over the tile (the main picture's; the last kept in zetaVideo.lastNote).
  note(text) {
    if (text) stats.lastNote = text;
    this.onNote(text);
  }

  // The player failed: the socket is opened again for the kept init, after RECOVER_MS doubled
  // for each failure in a row, at most MSE_RECOVERIES times in a row (then the words stay
  // until an init comes on the open socket).
  recover() {
    stats.mseFailures++;
    stats.mseFailedAt = [...stats.mseFailedAt.slice(-19), performance.now()];
    this.failures++;
    if (this.closed || this.failures > MSE_RECOVERIES || this.retry !== null) return;
    stats.mseRecoveries++;
    this.letGo();
    this.retry = setTimeout(() => {
      this.retry = null;
      this.open();
    }, RECOVER_MS * 2 ** (this.failures - 1));
  }

  // `count` pictures presented by the `<video>`, the newest of span `ns`, at `nowMs`: counted
  // as the canvas counts its shown ones; skewMs against the sound clock as at the last tick,
  // carried on to `nowMs`; the strip's copy drawn from the element STRIP_COPY_MS apart.
  shownMse(ns, nowMs, count) {
    // Sustained playback since the latest init forgets the failures in a row.
    const p = this.played;
    p.count += count;
    p.since ??= nowMs;
    if (p.count >= SUSTAINED_PICTURES && nowMs - p.since >= SUSTAINED_MS) this.failures = 0;
    if (ns !== null) stats.lastShownNs = ns;
    stats.drawn += count;
    if (shownAt !== null) stats.maxGapMs = Math.max(stats.maxGapMs, nowMs - shownAt);
    shownAt = nowMs;
    stats.shown += count;
    const c = this.lastClock;
    stats.skewMs = c && c.clock === "sound" && ns !== null ? (ns - (c.ns + (nowMs - c.at) * 1e6)) / 1e6 : null;
    if (nowMs - this.copiedAt < STRIP_COPY_MS) return;
    this.copiedAt = nowMs;
    const v = this.video?.();
    for (const cell of this.copies()) if (cell && v) cell.getContext("2d").drawImage(v, 0, 0, cell.width, cell.height);
  }

  // The tile's player: "canvas" (whole pictures) or "mse"; the tile shows the one in use.
  setMode(kind) {
    this.mode = kind;
    if (!this.main) return;
    stats.player = kind;
    this.onPlayer(kind);
  }

  // Back to whole pictures: the player goes, and with it the words over the tile.
  toCanvas() {
    this.player.close();
    [this.player, this.playable, this.spans, this.lastNs, this.lastClock] = [null, false, [], null, null];
    if (this.raf !== null) cancelAnimationFrame(this.raf);
    this.raf = null;
    this.arrival.reset();
    this.chooser.reset();
    this.onNote(null);
  }

  // One animation frame: the newest due picture is drawn, the older due ones are dropped.
  tick() {
    this.raf = null;
    if (this.closed) return;
    if (this.player) return this.tickMse();
    if (!this.queue.length) return;
    const clock = this.clock(performance.now());
    if (this.main) stats.clock = clock.clock;
    const i = clock.ns === null ? -1 : dueIndex(this.queue, clock.ns);
    if (i >= 0) {
      const due = this.queue.splice(0, i + 1);
      const shown = due.pop();
      for (const d of due) d.bmp.close();
      this.show(shown.bmp, shown.startNs, clock);
      shown.bmp.close();
    }
    if (this.queue.length) this.raf = requestAnimationFrame(() => this.tick());
  }

  // Draws `bmp` on every canvas; `clock` is the one it was due by (null: drawn on arrival).
  show(bmp, startNs, clock) {
    for (const c of this.canvases()) {
      if (c) c.getContext("2d").drawImage(bmp, 0, 0, c.width, c.height);
    }
    stats.drawn++;
    if (!this.main) return;
    const now = performance.now();
    if (shownAt !== null) stats.maxGapMs = Math.max(stats.maxGapMs, now - shownAt);
    shownAt = now;
    stats.shown++;
    stats.skewMs = clock && clock.clock === "sound" ? (startNs - clock.ns) / 1e6 : null;
  }

  // Drops what waits to be decoded and shown, and the decode under way.
  drop() {
    this.epoch++;
    this.pending = [];
    for (const q of this.queue) q.bmp.close();
    this.queue = [];
  }

  // Closes it for good; null (`pic = pic?.close() ?? null`).
  close() {
    this.closed = true;
    this.drop();
    this.player?.close();
    this.player = null;
    clearTimeout(this.retry);
    this.retry = null;
    this.kept = null;
    if (mainPicture === this) mainPicture = null;
    if (this.raf !== null) cancelAnimationFrame(this.raf);
    this.raf = null;
    return this.letGo();
  }
}

// The host box (plan 50, spec 5.8): the node's `host` record in words, one sentence. Before a
// measured record: `pictures: measuring…` while the trials run, or the order with the reason
// it was never measured (`pictures: jpeg (not tried: the node runs with --av-no-trial)`).
// Measured: the first two rows of the order, each with the devices it passed on and the
// services running on it (`pictures: vaapi on /dev/dri/renderD129 (3 running), then x264`),
// then each device's news: reserved (`/dev/dri/renderD128 is reserved by the operator`),
// busy, the words of a device the node may not open (`…, so pictures use x264` when the
// first row is on the CPU), a device lost under a service, and the record's notes (an
// `--av-reserve` entry that matches no device), as the node words them.
const LOST = "its device was lost under a service";
export function hostSentence(host) {
  const av = host?.av;
  if (!av) return "pictures: the node has no trial record";
  const pipes = av.pipelines || [];
  const order = av.order || [];
  if (av.probed == null) {
    const off = pipes.find((p) => (p.reason || "").startsWith("not tried: "));
    return off ? `pictures: ${order.join(", then ")} (${off.reason})` : "pictures: measuring…";
  }
  const where = (row) => {
    const on = pipes.filter((p) => p.row === row && p.ok);
    const devices = on.map((p) => p.device).filter(Boolean);
    const running = on.reduce((n, p) => n + (p.running || 0), 0);
    return row + (devices.length ? ` on ${devices.join(" and ")}` : "") + (running ? ` (${running} running)` : "");
  };
  const first = order[0];
  const onCpu = first && !pipes.some((p) => p.row === first && p.ok && p.device);
  const news = [];
  // Devices the node may not open: each in its words, the consequence said once, after the
  // last of them.
  const refused = [];
  for (const d of av.devices || []) {
    if (d.state === "free" || d.state === "not tried") continue;
    if (d.state === "reserved by the operator" || d.state === "busy") news.push(`${d.device} is ${d.state}`);
    else refused.push(d.state);
  }
  if (refused.length && onCpu) refused[refused.length - 1] += `, so pictures use ${first}`;
  news.push(...refused);
  const lost = new Set();
  for (const p of pipes) {
    if (!p.device || lost.has(p.device) || !(p.reason || "").startsWith(LOST)) continue;
    lost.add(p.device);
    news.push(p.device + p.reason.slice("its device".length));
  }
  // A note's own `; found: …` would read as the next item.
  news.push(...(av.notes || []).map((n) => n.replace(/; found: (.*)$/, " (found: $1)")));
  const rows = order.slice(0, 2).map(where).join(", then ") || "none";
  return [`pictures: ${rows}`, ...news].join("; ");
}

// How long the host box stays after the pointer left the status line and the box.
const HOST_BOX_HIDE_MS = 300;

export function pictureWords(job, stuck = false) {
  if (!job) return null;
  if (job.state?.status === "failed") return `failed: ${job.state.reason || "no reason given"}`;
  const c = job.context || {};
  const missing = stuck || c.picture_missing === true;
  let text = typeof c.picture === "string" && c.picture ? c.picture : null;
  const givenUp = !!text && text.startsWith("none (") && text.endsWith(")");
  if (givenUp) text = `no picture: ${text.slice(6, -1)}`;
  // A picture missing whose words only say where it runs (a step, a move) says so first.
  if (text && c.picture_missing === true && !givenUp && !text.includes(" waits for ")) text = `no picture; ${text}`;
  const damaged = missing && c.reception === "damaged";
  const words = [];
  if (damaged) words.push("reception damaged");
  if (text) words.push(text);
  else if (c.picture_missing === true && !damaged) words.push("no pictures from the node");
  else if (stuck && !damaged) words.push("no pictures shown");
  return words.length ? words.join("; ") : null;
}

export function pictureMissing(job) {
  const c = job?.context || {};
  return (
    job?.state?.status === "failed" ||
    c.picture_missing === true ||
    (typeof c.picture === "string" && c.picture.startsWith("none ("))
  );
}

// The service a service job decodes: its multiplex job's id and the service's, as a key.
const serviceKey = (j) => {
  const node = j?.graph?.nodes?.find((n) => n.kind === "av_decode");
  return node ? `${j.input ?? ""}/${node.params?.service}` : null;
};
// A service job with a picture that failed.
const isFailedService = (j) =>
  !!(j?.state?.status === "failed" && j.graph?.nodes?.some((n) => n.kind === "av_decode" && n.params?.video));
// The page has shown no picture of the main tile for this long (since the last one shown) it
// says so; before the first of a newly opened tile it waits STUCK_FIRST_MS (a service's first
// picture comes after its programs' start and the sound's hold, a few seconds on a busy host).
export const STUCK_MS = 3000;
export const STUCK_FIRST_MS = 10000;

// The most dismissed failures remembered.
export const DISMISSED_MAX = 64;

export function failureOf(job) {
  return [job.id, job.context?.service?.started_ns ?? "", job.state?.reason ?? ""].join("|");
}

export function stillDismissed(dismissed, jobs) {
  const failures = new Set((jobs || []).filter((j) => j.state?.status === "failed").map(failureOf));
  return new Set([...dismissed].filter((f) => failures.has(f)).slice(-DISMISSED_MAX));
}

export function isStuck(lastShownMs, openedMs, nowMs) {
  if (openedMs === null) return false;
  return lastShownMs === null || lastShownMs < openedMs
    ? nowMs - openedMs >= STUCK_FIRST_MS
    : nowMs - lastShownMs >= STUCK_MS;
}

export function mountVideo(api, opts) {
  return new Video(api, opts);
}

class Video {
  constructor(
    api,
    { panes, view, el, jobs = () => [], shownSource = () => null, play = () => {}, playingJob = () => null },
  ) {
    // thumbs: jobId -> {canvas, pic | null} (the tags'); locks: jobId -> the last video event;
    // cells: jobId -> {cell, canvas, pic} (the strip's); feeds: radio -> its event feed while
    // shown; main: the main Picture; frames: received by it in the current second.
    Object.assign(this, { api, panes, view, el, jobs, shownSource, play, playingJob, selected: null, main: null });
    Object.assign(this, { thumbs: new Map(), locks: new Map(), cells: new Map(), feeds: new Map() });
    Object.assign(this, { shown: false, polled: false, frames: 0, fps: 0, timer: null });
    this.startedServices = new Map();
    // Failed service jobs the operator dismissed on this page; when the main tile was opened.
    this.dismissed = new Set();
    this.openedAt = null;
    // {id, polls}: the service the picker attached, while the jobs list does not show it yet.
    this.attaching = null;
    this.pendingSwitch = new Set();
    this.build();
    Object.assign(this, {
      eligible: () => this.shownJobs().length > 0 || this.multiplexes().length > 0,
      show: () => this.onShow(),
      hide: () => this.onHide(),
      onLock: (jobId, ev) => this.lock(jobId, ev),
    });
    view.onChange((key) => {
      if (key !== "video") return;
      this.paintStatus();
      if (this.shown) this.openMain();
    });
  }

  build() {
    this.statusText = make("span", "text");
    this.profileBtn = make("button", "video-profile");
    this.profileBtn.type = "button";
    this.profileBtn.addEventListener("click", () => {
      this.view.set("video", this.view.get("video") === "smooth" ? "sharp" : "smooth");
    });
    // The service's own sound, on this page without the mix (the click is the gesture that
    // lets its AudioContext start).
    this.soundBtn = make("button", "video-sound");
    this.soundBtn.type = "button";
    this.soundBtn.textContent = "sound";
    this.soundBtn.hidden = true;
    this.soundBtn.addEventListener("click", () => {
      const job = this.job(this.selected);
      if (hasServiceSound(job)) this.play(job);
      this.paintSound();
    });
    const status = make("div", "video-status");
    status.append(this.statusText, this.soundBtn, this.profileBtn);
    status.addEventListener("mouseenter", () => this.enterHost(status));
    status.addEventListener("mouseleave", () => this.leaveHost("line"));
    // The host box on keyboard focus too (its buttons inside it included).
    status.tabIndex = 0;
    status.title = "pictures: the node's pipelines (hover or focus)";
    status.addEventListener("focusin", () => this.enterHost(status));
    status.addEventListener("focusout", (e) => {
      if (!status.contains(e.relatedTarget)) this.leaveHost("line");
    });
    status.addEventListener("keydown", (e) => {
      if (e.key === "Escape") this.hideHost();
    });
    this.stage = make("div", "video-stage");
    this.canvas = make("canvas", "video-main");
    // A compressed picture's element, in the canvas's box; exactly one of the two is shown.
    this.videoEl = make("video", "video-main");
    Object.assign(this.videoEl, { muted: true, playsInline: true, hidden: true, disablePictureInPicture: true });
    this.videoEl.setAttribute("playsinline", "");
    // Words over the tile (a codec this browser cannot play).
    this.note = make("div", "video-note");
    this.note.hidden = true;
    this.stage.append(this.canvas, this.videoEl, this.note);
    // Why the shown service's picture is missing or reduced; a failed one's dismiss button.
    this.words = make("div", "video-words");
    this.wordsText = make("span", "text");
    this.dismissBtn = make("button", "video-dismiss");
    Object.assign(this.dismissBtn, { type: "button", textContent: "dismiss", title: "Dismiss this failed service" });
    // A click from the keyboard (detail 0) moves the focus on to the next tile.
    this.dismissBtn.addEventListener("click", (e) => this.dismiss(this.selected, e.detail === 0));
    this.words.append(this.wordsText, this.dismissBtn);
    this.words.classList.add("empty");
    this.strip = make("div", "video-strip");
    this.picker = make("div", "video-services");
    this.picker.hidden = true;
    this.el.replaceChildren(status, this.stage, this.words, this.picker, this.strip);
    // The pane itself takes the focus when no tile is left to take it.
    this.el.tabIndex = -1;
  }

  running = () => (this.jobs() || []).filter(isVideo);
  // Failed service jobs still shown: not dismissed, and their service not running again.
  failedServices = () => {
    const jobs = this.jobs() || [];
    const again = new Set(jobs.filter((j) => isVideo(j) && isService(j)).map(serviceKey));
    return jobs.filter((j) => isFailedService(j) && !this.dismissed.has(failureOf(j)) && !again.has(serviceKey(j)));
  };
  // The tiles: every running feed, and the failed services kept.
  shownJobs = () => [...this.running(), ...this.failedServices()];
  // Running jobs whose transport stream lists its services (`context.ts.services`).
  multiplexes = () =>
    (this.jobs() || []).filter(
      (j) => j.state?.status === "running" && Array.isArray(j.context?.ts?.services),
    );
  // `paced()`: a service's picture goes by the clock, an analogue one is drawn on arrival (asked
  // at each frame, as the job's record may come after the Picture).
  picture = (id, profile, canvases, onFrame, tile = {}) =>
    new Picture(this.api, id, profile, canvases, {
      onFrame,
      alive: () => isVideo(this.job(id)),
      paced: () => isService(this.job(id)),
      ...tile,
    });
  job = (id) => (this.jobs() || []).find((j) => j.id === id) || null;

  renderServices() {
    const multiplexes = this.multiplexes();
    const key = JSON.stringify(multiplexes.map(j => [j.id,j.context.ts.services,this.pendingSwitch.has(j.id)]));
    if (this.pickerKey === key) return;
    this.pickerKey = key;
    this.picker.replaceChildren();
    for (const mux of multiplexes) {
      const group = make("fieldset", "multiplex-services");
      const legend = make("legend", "");
      legend.textContent = mux.source + " · " + mhz(mux);
      group.append(legend);
      for (const service of mux.context.ts.services) {
        const name = service.name || String(service.id);
        for (const add of [false,true]) {
          const button = make("button", "video-service");
          button.type = "button";
          button.textContent = add ? "+" : name;
          button.title = service.why || (service.scrambled ? "scrambled" : (add ? "Add " : "Watch ") + name);
          button.disabled = this.pendingSwitch.has(mux.id) || service.scrambled || service.decodable === false;
          button.onclick = e => this.watchService(mux.id, service.id, add || e.shiftKey || e.ctrlKey || e.metaKey);
          group.append(button);
        }
      }
      this.picker.append(group);
    }
    this.picker.hidden = !multiplexes.length;
  }

  async watchService(mux, service, add) {
    if (this.pendingSwitch.has(mux)) return;
    this.pendingSwitch.add(mux);
    this.renderServices();
    // Whether the page plays the shown service's sound, taken before the stop below ends it.
    const heard = this.heardService();
    try {
      const previous = this.startedServices.get(mux);
      const result = await this.api.op({op:"job_attach",kind:"service",job:mux,service,picture:null,sound:null,language:null,stream:null});
      if (result.result !== "job") throw new Error(result.message || result.error || "Service did not start");
      this.startedServices.set(mux, result.value);
      // Attached with `sound: null`, it plays the service's first audio track, if it lists one.
      const entry = this.job(mux)?.context?.ts?.services?.find((s) => s.id === service);
      const sound = Array.isArray(entry?.audio) && entry.audio.length > 0;
      this.moveSound(heard, { id: result.value, kind: "service" }, sound);
      this.attaching = { id: result.value, polls: 0 };
      this.select(result.value);
      if (!add && previous && this.job(previous)?.state?.status === "running") {
        await this.api.op({op:"job_stop", job:previous});
      }
    } catch (err) {
      this.statusText.textContent = err.message;
    } finally {
      this.pendingSwitch.delete(mux);
      this.renderServices();
    }
  }

  openThumb(jobId, canvas) {
    this.closeThumb(jobId);
    this.thumbs.set(jobId, { canvas, pic: null });
    this.paintLock(jobId);
    // After the tag pass that made it has laid the tags out (a rail tag may go thin).
    setTimeout(() => this.syncThumbs(), 0);
  }

  closeThumb(jobId) {
    this.thumbs.get(jobId)?.pic?.close();
    this.thumbs.delete(jobId);
  }

  // A tag's socket only while its canvas is laid out (offsetParent: not in a hidden or `.thin`
  // tag) and the pane is not over the waterfall; a socket still without a stream looks again.
  syncThumbs() {
    for (const [id, t] of this.thumbs) {
      const want = !this.shown && t.canvas.isConnected && t.canvas.offsetParent !== null;
      if (want && t.pic) t.pic.open();
      else if (want) t.pic = this.picture(id, "thumb", () => [t.canvas]);
      else t.pic = t.pic?.close() ?? null;
    }
  }

  lock(jobId, ev) {
    this.locks.set(jobId, ev);
    this.paintLock(jobId);
    if (jobId === this.selected) this.paintStatus();
  }

  paintLock(jobId) {
    const ev = this.locks.get(jobId);
    const off = !!ev && ev.locked === false;
    const [t, c] = [this.thumbs.get(jobId), this.cells.get(jobId)];
    for (const x of [t?.canvas, c?.cell, c?.canvas]) x?.classList.toggle("nolock", off);
  }

  onShow() {
    this.shown = true;
    this.syncThumbs(); // the waterfall is hidden: its tags' sockets close
    if (!this.shownJobs().some((j) => j.id === this.selected)) this.selected = this.running()[0]?.id ?? null;
    this.fps = this.frames = 0;
    this.timer = setInterval(() => {
      [this.fps, this.frames] = [this.frames, 0];
      this.paintStatus();
    }, 1000);
    this.openMain();
    this.reconcile();
  }

  onHide() {
    this.shown = false;
    this.hideHost();
    clearInterval(this.timer);
    this.timer = null;
    this.main?.close();
    this.main = null;
    for (const id of [...this.cells.keys()]) this.dropCell(id);
    this.syncFeeds();
    this.syncThumbs();
  }

  select(jobId) {
    const heard = this.heardService();
    this.selected = jobId;
    const next = this.job(jobId);
    // A service that failed has no sound to move to.
    this.moveSound(heard, next, hasServiceSound(next) && isVideo(next));
    if (!this.shown) return;
    this.openMain();
    this.reconcile();
  }

  openMain() {
    this.main?.close();
    this.main = null;
    this.canvas.dataset.job = this.videoEl.dataset.job = this.selected ?? "";
    // A newly shown tile starts with no picture shown (its Picture, made below, says so
    // too), so the words painted before it get the first-picture grace.
    this.openedAt = performance.now();
    shownAt = null;
    this.canvas.getContext("2d").clearRect(0, 0, this.canvas.width, this.canvas.height);
    this.showPlayer("canvas");
    this.showNote(null);
    this.paintStatus();
    if (!this.selected) return;
    const id = this.selected;
    const canvases = () => [this.fitMain(), this.cells.get(id)?.canvas];
    this.main = this.picture(id, this.view.get("video"), canvases, () => this.frames++, {
      video: () => this.videoEl,
      onPlayer: (kind) => this.showPlayer(kind),
      onNote: (text) => this.showNote(text),
      copies: () => [this.cells.get(id)?.canvas],
    });
  }

  // The tile shows the canvas or the `<video>`, by the player of the frame in hand.
  showPlayer(kind) {
    this.canvas.hidden = kind === "mse";
    this.videoEl.hidden = kind !== "mse";
  }

  showNote(text) {
    this.note.textContent = text ?? "";
    this.note.hidden = !text;
  }

  // The main canvas at the largest 4:3 that fits the stage (device pixels).
  fitMain() {
    const c = this.canvas;
    const dpr = window.devicePixelRatio || 1;
    const w = Math.max(4, Math.round(Math.min(this.stage.clientWidth, (this.stage.clientHeight * 4) / 3) * dpr));
    const h = Math.max(3, Math.round((w * 3) / 4));
    if (c.width !== w || c.height !== h) Object.assign(c, { width: w, height: h });
    return c;
  }

  // The shown job when the page plays its own sound and it is a running service, else null
  // (the mix playing, another job's sound, nothing, or a service that has stopped).
  heardService() {
    const job = this.job(this.selected);
    return job && this.playingJob() === job.id && isVideo(job) && isService(job) ? job : null;
  }

  // The sound follows the shown service: `heard` (heardService() before the choice) gives way
  // to `next` (a job record, or {id, kind} of one just attached), which plays when `sound`;
  // without sound the page stops (play on the job that plays stops it). Nothing changes when
  // the page no longer plays `heard` (stopped meanwhile) or the choice is the same job.
  moveSound(heard, next, sound) {
    if (!heard || next?.id === heard.id || this.playingJob() !== heard.id) return;
    this.play(sound && next ? next : heard);
  }

  // The sound button: shown for a service, pressed while the page plays its own sound.
  paintSound() {
    const job = this.job(this.selected);
    const b = this.soundBtn;
    b.hidden = !isService(job);
    if (b.hidden) return;
    const sound = hasServiceSound(job) && !isFailedService(job);
    const on = sound && this.playingJob() === job.id;
    b.disabled = !sound;
    b.setAttribute("aria-pressed", String(on));
    b.title = !sound ? "this service has no sound" : on ? "Stop sound" : "Sound";
  }

  paintStatus() {
    this.paintSound();
    const profile = this.view.get("video");
    this.profileBtn.textContent = profile === "smooth" ? "sharp" : "smooth";
    this.profileBtn.title = `view set video ${this.profileBtn.textContent}`;
    const job = this.job(this.selected);
    this.paintWords(job);
    if (!job) return void (this.statusText.textContent = this.multiplexes().length ? "Select a service" : "no video feed");
    if (job.kind === "service") {
      const service = job.context?.service;
      const name = service?.name || job.graph?.nodes?.find((n) => n.kind === "av_decode")?.params?.name || mhz(job);
      const rate = isFailedService(job) ? "failed" : this.fps + " f/s";
      this.statusText.textContent = [job.source, name, rate].join(" · ");
      return;
    }
    const ev = this.locks.get(job.id) || {};
    const lock = ev.lock ?? (ev.locked === true ? "locked" : ev.locked === false ? "no lock" : "waiting");
    const snr = Number.isFinite(ev.snr_db) ? `${ev.snr_db} dB` : "? dB";
    const parts = [job.source, mhz(job), `${ev.system ?? "?"} ${lock}`, `${this.fps} f/s`, snr, profile];
    this.statusText.textContent = parts.join(" · ");
  }

  // The words under the main tile (pictureWords; the page's own `stuck` after STUCK_MS
  // without a picture drawn), the stage dimmed and dismissable for a service that failed.
  paintWords(job) {
    const service = isService(job);
    const failed = isFailedService(job);
    // By pictures shown (shownAt: the main picture's last), with a grace before the first.
    const stuck = service && !failed && isStuck(shownAt, this.openedAt, performance.now());
    const text = service ? pictureWords(job, stuck) : null;
    // Text only: the reasons hold the programs' own words.
    this.wordsText.textContent = text ?? "";
    this.words.title = text ?? "";
    this.words.classList.toggle("empty", !text);
    this.dismissBtn.hidden = !failed;
    this.stage.classList.toggle("failed", failed);
    stats.words = text;
  }

  // A failed service's tile and cell go (on this page), and the next feed is shown.
  dismiss(id, keyboard = false) {
    if (!id || !isFailedService(this.job(id))) return;
    this.dismissed.add(failureOf(this.job(id)));
    this.dismissed = stillDismissed(this.dismissed, this.jobs());
    this.dropCell(id);
    if (this.selected === id) {
      // Nothing of it is left on the stage, whatever is shown next (or nothing).
      this.selected = null;
      this.main?.close();
      this.main = null;
      this.canvas.dataset.job = this.videoEl.dataset.job = "";
      this.canvas.getContext("2d").clearRect(0, 0, this.canvas.width, this.canvas.height);
      this.showPlayer("canvas");
      this.showNote(null);
    }
    this.reconcile();
    if (keyboard) (this.cells.get(this.selected)?.canvas ?? this.el).focus();
  }

  // After each jobs poll.
  sync() {
    this.polled = true;
    this.dismissed = stillDismissed(this.dismissed, this.jobs());
    this.renderServices();
    const ids = new Set(this.running().map((j) => j.id));
    for (const id of [...this.locks.keys()]) if (!ids.has(id)) this.locks.delete(id);
    const a = this.attaching;
    if (a && (ids.has(a.id) || ++a.polls > ATTACH_POLLS)) this.attaching = null;
    this.syncThumbs();
    this.main?.open();
    for (const c of this.cells.values()) c.pic?.open();
    this.reconcile();
  }

  refresh() {
    this.syncThumbs();
    this.syncFeeds();
  }

  // The strip and the selection against the jobs. With no feed left once a poll has answered
  // the pane goes (a pane restored over a reload waits for the first poll).
  reconcile() {
    if (!this.shown) return;
    const run = this.running();
    const shown = this.shownJobs();
    const ids = new Set(shown.map((j) => j.id));
    if (!this.selected || !ids.has(this.selected)) {
      // The picker's service, not listed yet: kept (its Picture opens at the sync that lists it).
      if (this.selected && this.attaching?.id === this.selected) return this.paintStatus();
      const next = run[0] ?? shown[0];
      if (next) return this.select(next.id);
      this.selected = null;
      if (this.polled && !this.multiplexes().length) return this.panes.select(null); // runs onHide
    }
    for (const id of [...this.cells.keys()]) if (!ids.has(id)) this.dropCell(id);
    for (const j of shown) this.cellFor(j);
    this.syncFeeds();
    this.paintStatus();
  }

  cellFor(job) {
    let c = this.cells.get(job.id);
    if (!c) {
      const cell = make("div", "thumb-cell");
      const canvas = Object.assign(make("canvas", "video-thumb"), { width: STRIP_W, height: STRIP_H });
      cell.dataset.job = canvas.dataset.job = job.id;
      canvas.title = `${job.source} ${mhz(job)}`;
      canvas.addEventListener("click", () => this.select(job.id));
      // A tile chosen from the keyboard as by the pointer.
      canvas.tabIndex = 0;
      canvas.addEventListener("keydown", (e) => {
        if (e.key === "Enter" || e.key === " ") {
          e.preventDefault();
          this.select(job.id);
        }
      });
      const words = make("span", "words");
      cell.append(canvas, Object.assign(make("span", "label"), { textContent: job.id.slice(-6) }), words);
      this.strip.append(cell);
      c = { cell, canvas, words, pic: null };
      this.cells.set(job.id, c);
      this.paintLock(job.id);
    }
    const selected = job.id === this.selected;
    c.canvas.classList.toggle("selected", selected);
    // Its main picture's state, which its thumbnails do not show: they may move meanwhile.
    const failed = isFailedService(job);
    c.cell.classList.toggle("failed", failed);
    c.cell.classList.toggle("missing", !failed && isService(job) && pictureMissing(job));
    const text = isService(job) ? pictureWords(job) : null;
    c.words.textContent = text ?? "";
    c.words.title = text ?? "";
    c.words.classList.toggle("empty", !text);
    // The selected feed's cell is drawn by the main socket; every other one has its own (a
    // failed one, none).
    if (selected || failed) c.pic = c.pic?.close() ?? null;
    else c.pic ??= this.picture(job.id, "thumb", () => [c.canvas]);
  }

  dropCell(id) {
    const c = this.cells.get(id);
    c?.pic?.close();
    c?.cell.remove();
    this.cells.delete(id);
  }

  // Lock events of the feeds on a source the waterfall does not show (overlays.js has the
  // shown source's): that source's event feed (plan 27), one socket per source, while shown.
  syncFeeds() {
    const here = this.shownSource();
    const want = new Set(this.shown ? this.running().map((j) => j.source).filter((s) => s !== here) : []);
    for (const src of [...this.feeds.keys()]) if (!want.has(src)) this.dropFeed(src);
    for (const src of want) {
      if (this.feeds.has(src)) continue;
      const sub = { inner: null, closed: false };
      sub.close = () => {
        if (sub.inner && !sub.closed) stats.sockets_events--;
        sub.closed = true;
        sub.inner?.close();
      };
      this.feeds.set(src, sub);
      const onMessage = (msg) => {
        if (msg && msg.type === "closed") return this.feeds.get(src) === sub && this.dropFeed(src);
        const p = msg && msg.type === "frame" ? msg.payload : null;
        if (p && p.protocol === "video" && typeof p.locked === "boolean" && msg.job) this.lock(msg.job, p);
      };
      feedOf(this.api, src)
        .catch(() => null)
        .then((sid) => {
          if (sub.closed) return;
          // No feed listed (yet): forgotten, so the next sync looks again.
          if (sid === null) this.feeds.delete(src);
          else {
            stats.sockets_events++;
            sub.inner = this.api.streamText(sid, onMessage, null, { onReconnect: () => feedOf(this.api, src) });
          }
        });
    }
  }

  // The host box: `div#host-box` under the status line while the pointer is on the line or on
  // the box, hidden HOST_BOX_HIDE_MS after it left both; `host` is asked each time it opens
  // (not on the polls), the box saying `pictures: …` until the answer comes.
  enterHost(line) {
    this.hostOver = "line";
    clearTimeout(this.hostHide);
    if (!this.hostBox) {
      this.hostBox = make("div", "");
      this.hostBox.id = "host-box";
      this.hostBox.hidden = true;
      this.hostBox.addEventListener("mouseenter", () => {
        this.hostOver = "box";
        clearTimeout(this.hostHide);
      });
      this.hostBox.addEventListener("mouseleave", () => this.leaveHost("box"));
      document.body.append(this.hostBox);
    }
    if (!this.hostBox.hidden) return;
    const r = line.getBoundingClientRect();
    Object.assign(this.hostBox.style, { left: `${Math.max(0, Math.round(r.left))}px`, top: `${Math.round(r.bottom)}px` });
    this.hostBox.textContent = "pictures: …";
    this.hostBox.hidden = false;
    const asked = (this.hostAsked = (this.hostAsked || 0) + 1);
    this.api
      .op({ op: "host", probe: false })
      .then((r) => (r.result === "host" ? hostSentence(r.value) : `pictures: not known (${r.message || r.error})`))
      .catch((e) => `pictures: not known (${e.message || e})`)
      .then((text) => {
        if (asked === this.hostAsked && this.hostBox && !this.hostBox.hidden) this.hostBox.textContent = text;
      });
  }

  leaveHost(what) {
    if (this.hostOver === what) this.hostOver = null;
    clearTimeout(this.hostHide);
    this.hostHide = setTimeout(() => {
      if (!this.hostOver) this.hideHost();
    }, HOST_BOX_HIDE_MS);
  }

  hideHost() {
    clearTimeout(this.hostHide);
    this.hostOver = null;
    if (this.hostBox) this.hostBox.hidden = true;
  }

  dropFeed(src) {
    this.feeds.get(src)?.close();
    this.feeds.delete(src);
  }

  destroy() {
    for (const id of [...this.thumbs.keys()]) this.closeThumb(id);
    this.onHide();
    this.hostBox?.remove();
    this.hostBox = null;
    this.el.replaceChildren();
  }
}
