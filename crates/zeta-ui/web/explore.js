// explore.js: the Explore pane (plan 19 spec 5.7), the captures the node holds.
//
// mountExplorePane(el, api, view, transcript, {panes, ov, wf, onBits, onOrigins, menu})
//   -> {render(), eligible(), destroy()}
//   Polls `capture_list` once at load, then every EXPLORE_POLL_MS while the pane is shown, has
//   been shown once this load, a `capture` or `packets` job runs (fed by noteJobs(jobs) from
//   each job_list; one more poll when the last one ends) or a
//   bracket is drawn (so a deleted capture's goes;
//   brackets scroll off with the columns), and never otherwise: a page that never opens
//   Explore, runs no capture job and has no capture on screen costs one op per load. Lists the captures newest first (time, band, size, the feature summary,
//   the nearest transmitter's licensee) as `tr.capture` rows with the buttons What is this
//   (`capture_classify`, labels to the transcript), Download (both SigMF files fetched with the
//   bearer and saved as Blobs: the secret never goes into a URL) and Delete (`capture_delete`,
//   a second click within DELETE_CONFIRM_MS confirms; the button reads `sure?` between) and
//   Work the bits (`bits_start {capture, modulation: null, symbol_rate_baud, order: null}`,
//   `symbol_rate_baud` the row's `input.bits-rate`, prefilled from the features' symbol rate,
//   null when empty so the node fills it; the transcript says `started bits <id> on <kHz> kHz`
//   or the error, then the Bits pane is selected; a rate typed and the focus in it survive
//   the 2 s redraw), and last `button[data-act="sendto"]` reading `Send to ›`, which opens
//   `menu()`'s (menu.js) openCapture at the button for the row's record: the modes that fit the
//   recording, each with its handlers (actions.js's `capture` surface; plan 44).
//   Above the rows a `.explore-tools` bar holds Delete all (`button[data-action="delete-all"]`,
//   armed like Delete: `sure?` for DELETE_CONFIRM_MS, then a second click deletes every
//   capture that is not pinned, one `capture_delete` each, and notes
//   `deleted <n> captures` with `(<m> pinned kept)` or the failures appended).
//   Packet captures (`packets_list`, polled with the rest) are `tr.packet-capture[data-id]` rows
//   after the IQ ones: the time, the decoder row's label (its name when it has none) and the frequency (`APRS
//   144.8000 MHz`), the size, `<n> packets`, `recording` while `writing`, and under `td.actions` an
//   `a.packets-download` (href `/captures/<id>.pcapng`, `download`; a click fetches it with the
//   bearer and saves a Blob, the secret never in a URL) and Delete (`packets_delete`, armed like
//   the others, disabled while `writing`). A running `packets` job counts as a capture job
//   (noteJobs), so the rows' counts refresh.
//   Stored artefacts (`artefacts_list`, polled on its own condition: once at load with
//   the rest, then while the pane is shown or has been shown once this load, or a job
//   that can store artefacts runs — noteJobs: any job but the page's own elastic
//   spectrum job or coarse-layer scan — so the job pane's picture appears without the
//   Explore pane being opened) are `tr.artefact[data-id]` rows
//   after the packet ones, in the order they were stored: the time, the row's label and the
//   frequency, the record's `file` whole (`MSU-MR/MSU-MR-1.png`), the size, `td.thumb` (an
//   `img.picture` thumbnail for an image record, fetched with the bearer into a Blob URL that
//   a record leaving the list revokes; a download that lands after its record left is
//   dropped, never cached; other media types show none) and under `td.actions` an
//   `a.artefact-download` (a click fetches `/artefacts/<id>.<ext>` with the bearer, saved as a
//   Blob named after the `file`'s last part) and Delete (`artefacts_delete`, armed like the
//   others). The thumbnails are fetched without awaiting (readPictures), so a stalled
//   picture never holds up the pane's refresh. jobPicture(job) gives a job's newest image
//   artefact to the job pane's rows.
//   Draws the cached region (ov.span, tagged with the id's last 6 characters) of each capture
//   still on the waterfall's columns (one that ended before the oldest column is skipped).
//   Each poll also lists `signature_list {state: null}`; under the captures a
//   `table.signatures` holds the records in EXPLORE_SIGNATURE_STATES, newest first, one
//   `tr.signature[data-id]` each: `td.name` (an `input.sig-name` prefilled with the name,
//   `readonly` once no longer proposed; a name typed, and the focus and caret in it, survive the
//   redraw), `td.confidence` (two decimals), `td.state` (`proposed`, `accepted`, `retracted`, or `accepted · learned` and the row id
//   when `decoder` is set), `td.evidence` (signatureText) and `td.actions`: Accept
//   (proposed only: `signature_accept {id, name}`, `name` the input when it was changed,
//   else null; the transcript notes `accepted <name> (<id tail>)`, with an Undo button that
//   retracts it, and the `decoder_note` when set), Reject (proposed only, armed like Delete:
//   `sure?` for DELETE_CONFIRM_MS, then `signature_reject`, noting `rejected <name> (<id
//   tail>)`), Retract (accepted only, no confirm: `signature_retract`, noting `retracted <name>
//   (<id tail>)` and the `decoder_note` when set) and Delete (every row, armed the same way,
//   then `signature_delete`, noting `deleted <name> (<id tail>)`).
//   Registers the `explore` pane with the strip, eligible while any capture or any listed
//   signature exists, and selects it when a capture appears that the load's first poll did
//   not list (once per load): a
//   reload never takes the pane back from the stored one (spec 5.7, auto-selected the first
//   time a capture appears, never again).

import { bandText, khzText, mhzText, registerText, registerVerdictLine } from "./units.js";

export const EXPLORE_POLL_MS = 2000;
export const DELETE_CONFIRM_MS = 3000;
// The signature states the pane lists (a rejected or superseded record is history).
export const EXPLORE_SIGNATURE_STATES = ["proposed", "accepted", "retracted"];
// The characters of an id the transcript and the brackets name it by.
const ID_TAIL = 6;
// The row fields the operator types in; a redraw keeps the focus and caret in them.
const FIELDS = "input.sig-name, input.bits-rate";

// A signature's evidence cell: its `evidence`, else `<modulation> <kHz> kHz`.
export function signatureText(rec) {
  if (!rec) return "";
  if (typeof rec.evidence === "string" && rec.evidence) return rec.evidence;
  const bw = typeof rec.bandwidth_hz === "number" ? ` ${khzText(rec.bandwidth_hz)} kHz` : "";
  return `${rec.modulation ?? "?"}${bw}`;
}

function timeText(ns) {
  const d = new Date(Math.round(ns / 1e6));
  return d.toISOString().slice(0, 19).replace("T", " ") + "Z";
}

function sizeText(bytes) {
  if (bytes >= 1048576) return `${(bytes / 1048576).toFixed(1)} MB`;
  return `${Math.max(1, Math.round(bytes / 1024))} kB`;
}

// `<bw> kHz, duty <d>, <baud> Bd` from a FeatureRecord (parts the record lacks are left out).
export function featureText(f) {
  if (!f) return "";
  const parts = [];
  if (typeof f.bandwidth_hz === "number") parts.push(`${khzText(f.bandwidth_hz)} kHz`);
  if (typeof f.duty === "number") parts.push(`duty ${f.duty.toFixed(2)}`);
  if (typeof f.symbol_rate_baud === "number") parts.push(`${Math.round(f.symbol_rate_baud)} Bd`);
  return parts.join(", ");
}

function nearestTx(c) {
  const tx = (c.allocations || [])
    .filter((a) => a && a.role === "tx" && a.licensee)
    .sort((a, b) => (a.distance_km ?? Infinity) - (b.distance_km ?? Infinity));
  return tx.length ? tx[0].licensee : "";
}

export function mountExplorePane(
  el,
  api,
  view,
  transcript,
  { panes = null, ov = () => null, wf = () => null, onBits = null, onOrigins = null, menu = () => null } = {},
) {
  const pane = new ExplorePane(el, api, view, transcript, panes, ov, wf);
  pane.menu = menu; // () => menu.js's Menu (or null), whose capture popup Send to opens
  pane.onBits = onBits; // (job id) after a bits_start: the Bits pane shows that job
  // (`capture:<id>`, answer) after a capture_classify with `origins`: the map lights them
  pane.onOrigins = onOrigins;
  return pane;
}

class ExplorePane {
  constructor(el, api, view, transcript, panes, ov, wf) {
    this.ov = ov; // () => the overlays (or null)
    this.wf = wf; // () => the waterfall (or null)
    this.spans = new Set(); // keys of the cached-region brackets drawn
    this.el = el;
    this.api = api;
    this.view = view;
    this.t = transcript;
    this.panes = panes;
    this.captures = [];
    this.packetCaptures = []; // packets_list's records, newest first
    this.artefacts = []; // artefacts_list's records, in the order they were stored
    this.pictures = new Map(); // artefact id -> Blob URL of its bytes (revoked when it leaves)
    this.fetching = new Set(); // artefact ids whose picture a fetch is reading now
    this.rowNames = new Map(); // decoder row id -> its label (modes_show)
    this.baseline = null; // the ids the first poll listed (null before it answers)
    this.selected = false; // the auto-select happened (once per load)
    this.everShown = false; // the pane was shown this load
    this.capturing = false; // a capture or packets job runs (noteJobs)
    this.storing = false; // a job that can store artefacts runs (noteJobs)
    this.polled = false; // the load's first poll, which lists every list, is done
    this.timer = null;
    this.destroyed = false;
    this.armed = new Map(); // capture id -> timer of the pending delete confirmation
    this.armedAll = null; // timer of the pending Delete all confirmation
    this.deletingAll = false;
    this.busy = new Set();
    this.rates = new Map(); // capture id -> the symbol rate typed in its row
    this.signatures = []; // the listed records in EXPLORE_SIGNATURE_STATES, newest first
    this.names = new Map(); // signature id -> the name typed in its row
    this.armedReject = new Map(); // signature id -> timer of the pending reject confirmation
    this.armedDelete = new Map(); // signature id -> timer of the pending delete confirmation
    this.onInput = (ev) => {
      const tr = ev.target.closest("tr.capture");
      if (tr && ev.target.classList.contains("bits-rate")) this.rates.set(tr.dataset.id, ev.target.value);
      const sig = ev.target.closest("tr.signature");
      if (sig && ev.target.classList.contains("sig-name")) this.names.set(sig.dataset.id, ev.target.value);
    };
    el.addEventListener("input", this.onInput);
    this.onClick = (ev) => this.click(ev);
    el.addEventListener("click", this.onClick);
    panes?.register("explore", "explore", {
      eligible: () => this.eligible(),
      el,
      onShow: () => {
        this.everShown = true;
        this.poll();
      },
      onHide: () => {},
    });
    this.poll();
  }

  eligible() {
    return (
      this.captures.length > 0 ||
      this.packetCaptures.length > 0 ||
      this.artefacts.length > 0 ||
      this.signatures.length > 0
    );
  }

  shown() {
    return !this.el.hidden;
  }

  // Whether the 2 s poll runs (see the header).
  polling() {
    return this.shown() || this.everShown || this.capturing || this.spans.size > 0;
  }

  // Whether the artefact list is polled (see the header): the pane's condition, or a
  // job that can store artefacts runs (the jobs pane asks for their pictures).
  artefactsPolling() {
    return this.shown() || this.everShown || this.storing;
  }

  // From each job_list: whether a capture or packets job runs (its end gets one
  // more poll), and whether a job that can store artefacts runs (its end gets one
  // more poll of the artefact list, for the exit sweep's files).
  noteJobs(jobs) {
    const list = jobs || [];
    const runs = (j) => j && (j.state?.status ?? j.status) === "running";
    const was = this.capturing;
    const wasStoring = this.storing;
    this.capturing = list.some((j) => runs(j) && (j.kind === "capture" || j.kind === "packets"));
    // A job that can store artefacts: any running job but the page's own jobs, the
    // elastic spectrum job and the coarse layer's scan (the waterfall's ownsScan
    // names it), which store none and are the jobs that run in every tab however
    // idle. One artefacts_list every 2 s per tab is too high a price.
    this.storing = list.some(
      (j) => runs(j) && !(j.elastic && j.kind === "spectrum") && !this.wf()?.ownsScan(j.id),
    );
    if ((this.capturing && !was) || (this.storing && !wasStoring)) this.schedule();
    if ((was && !this.capturing && !this.polling()) || (wasStoring && !this.storing && !this.artefactsPolling())) {
      // One more poll for the lists the ended jobs kept refreshed.
      this.poll({ lists: was && !this.capturing, artefacts: wasStoring && !this.storing });
    }
  }

  schedule() {
    if (this.destroyed || this.timer !== null) return;
    if (!this.polling() && !this.artefactsPolling()) return;
    this.timer = setTimeout(() => {
      this.timer = null;
      this.poll();
    }, EXPLORE_POLL_MS);
  }

  // What this poll lists (see the header): `only` names the lists the end of a job
  // still wants; otherwise every list once at load, then the pane's own lists and
  // the artefact list each under its own condition.
  async poll(only = null) {
    if (this.destroyed) return;
    let listed = false;
    const lists = only?.lists ?? (this.polling() || !this.polled);
    const arts = only?.artefacts ?? (this.artefactsPolling() || !this.polled);
    this.polled = true;
    const [caps, sigs, pkts, jp] = await Promise.allSettled([
      lists ? this.api.op({ op: "capture_list", signal: null }) : null,
      lists ? this.api.op({ op: "signature_list", state: null }) : null,
      lists ? this.api.op({ op: "packets_list" }) : null,
      arts ? this.api.op({ op: "artefacts_list" }) : null,
    ]);
    if (this.destroyed) return;
    // A failed list keeps the last one; the next poll tries again.
    const r = caps.status === "fulfilled" ? caps.value : null;
    if (r && r.result === "captures" && Array.isArray(r.value)) {
      this.captures = r.value;
      listed = true;
    }
    const p = pkts.status === "fulfilled" ? pkts.value : null;
    if (p && p.result === "packet_captures" && Array.isArray(p.value)) {
      this.packetCaptures = p.value;
      await this.readRowNames();
    }
    const a = jp.status === "fulfilled" ? jp.value : null;
    if (a && a.result === "artefacts" && Array.isArray(a.value)) {
      this.artefacts = a.value;
      await this.readRowNames();
      // A record that left the list takes its Blob URL with it.
      const ids = new Set(this.artefacts.map((x) => x.id));
      for (const [id, url] of this.pictures) {
        if (ids.has(id)) continue;
        this.pictures.delete(id);
        URL.revokeObjectURL(url);
      }
    }
    const s = sigs.status === "fulfilled" ? sigs.value : null;
    if (s && s.result === "signatures" && Array.isArray(s.value)) {
      this.signatures = s.value
        .filter((x) => x && EXPLORE_SIGNATURE_STATES.includes(x.state))
        .sort((a, b) => (b.provenance?.proposed_ns ?? 0) - (a.provenance?.proposed_ns ?? 0));
      const ids = new Set(this.signatures.map((x) => x.id));
      for (const id of this.names.keys()) if (!ids.has(id)) this.names.delete(id);
    }
    if (this.destroyed) return;
    this.render();
    this.syncSpans();
    const ids = this.captures.map((c) => c.id);
    if (!listed) {
      // Nothing new is known: no baseline, no auto-select.
    } else if (this.baseline === null) this.baseline = new Set(ids);
    else if (!this.selected && ids.some((id) => !this.baseline.has(id))) {
      this.selected = true;
      this.panes?.select("explore");
    }
    this.panes?.render();
    this.schedule();
    // The thumbnails are fetched without awaiting, after the pane and the next poll
    // are on their way: a stalled picture must not hold up the pane's refresh.
    this.readPictures();
  }

  // The cached region: a bracket (ov.span) over each capture of the selected source whose end
  // is still on the waterfall's columns, tagged with the tail of its id; the overlays drop it
  // when it scrolls off, so a bracket is only kept here while it is drawn.
  syncSpans() {
    const ov = this.ov();
    if (!ov) return;
    const wf = this.wf();
    const sourceId = wf?.sourceId;
    const oldest = wf?.oldestNs?.() ?? null;
    const want = new Set();
    for (const c of this.captures) {
      if (c.source !== sourceId) continue;
      if (oldest !== null && c.end_ns < oldest) continue;
      const key = `capture:${c.id}`;
      const lo = c.center_hz - c.bandwidth_hz / 2;
      const hi = c.center_hz + c.bandwidth_hz / 2;
      if (ov.span(lo, hi, c.start_ns, c.end_ns, c.id.slice(-ID_TAIL), key)) want.add(key);
    }
    for (const key of this.spans) if (!want.has(key)) ov.unspan(key);
    this.spans = want;
  }

  render() {
    const body = document.createElement("tbody");
    for (const c of this.captures) {
      const tr = document.createElement("tr");
      tr.className = "capture";
      tr.dataset.id = c.id;
      const cells = [
        timeText(c.start_ns),
        bandText(c.center_hz, c.bandwidth_hz),
        sizeText(c.bytes),
        featureText(c.features),
        nearestTx(c),
      ];
      for (const text of cells) {
        const td = document.createElement("td");
        td.textContent = text;
        td.title = text;
        tr.append(td);
      }
      const td = document.createElement("td");
      td.className = "actions";
      for (const [action, label] of [
        ["classify", "What is this"],
        ["download", "Download"],
        ["delete", this.armed.has(c.id) ? "sure?" : "Delete"],
        ["bits", "Work the bits"],
      ]) {
        if (action === "bits") td.append(this.rateInput(c));
        const b = document.createElement("button");
        b.type = "button";
        b.dataset.action = action;
        b.textContent = label;
        td.append(b);
      }
      // Not a data-action: the menu's entries run it, not click().
      const send = document.createElement("button");
      send.type = "button";
      send.dataset.act = "sendto";
      send.setAttribute("aria-haspopup", "menu");
      send.title = "replay the recording into a decoder mode (capture_decode)";
      send.textContent = "Send to ›";
      td.append(send);
      tr.append(td);
      body.append(tr);
    }
    for (const c of this.packetCaptures) body.append(this.packetRow(c));
    for (const a of this.artefacts) body.append(this.artefactRow(a));
    const table = document.createElement("table");
    table.append(body);
    const tools = document.createElement("div");
    tools.className = "explore-tools";
    const all = document.createElement("button");
    all.type = "button";
    all.dataset.action = "delete-all";
    all.textContent = this.armedAll !== null ? "sure?" : "Delete all";
    all.title = "capture_delete every capture that is not pinned";
    all.disabled = this.deletingAll || !this.captures.some((c) => !c.pinned);
    tools.append(all);
    const parts = [tools, table];
    if (this.signatures.length) parts.push(this.signatureTable());
    const place = this.focusedField();
    this.el.replaceChildren(...parts);
    this.restoreField(place);
  }

  // The labels of the decoder rows the packet captures and artefacts name (`modes_show` each
  // once; a row with no label gives its name, one that is no row stays as its id).
  async readRowNames() {
    const modes = [...this.packetCaptures, ...this.artefacts];
    for (const id of new Set(modes.map((c) => c.mode).filter(Boolean))) {
      if (this.rowNames.has(id)) continue;
      try {
        const r = await this.api.op({ op: "modes_show", id });
        const row = r?.value?.mode?.row;
        this.rowNames.set(id, row ? row.label || row.name || id : id);
      } catch {
        // The id stands in for the label until the next poll.
      }
    }
  }

  // A `tr.packet-capture` (see the header).
  packetRow(c) {
    const tr = document.createElement("tr");
    tr.className = "packet-capture";
    tr.dataset.id = c.id;
    const cells = [
      timeText(c.created_ns),
      `${(c.mode && (this.rowNames.get(c.mode) ?? c.mode)) || "packets"} ${mhzText(c.center_hz)} MHz`,
      sizeText(c.bytes),
      `${c.packets} packets`,
      c.writing ? "recording" : "",
    ];
    for (const text of cells) {
      const td = document.createElement("td");
      td.textContent = text;
      td.title = text;
      tr.append(td);
    }
    const td = document.createElement("td");
    td.className = "actions";
    const a = document.createElement("a");
    a.className = "packets-download";
    a.href = `${this.api.base}/captures/${encodeURIComponent(c.id)}.pcapng`;
    a.download = `${c.id}.pcapng`;
    a.textContent = "Download";
    const b = document.createElement("button");
    b.type = "button";
    b.dataset.action = "delete";
    b.textContent = this.armed.has(c.id) ? "sure?" : "Delete";
    b.disabled = !!c.writing;
    b.title = c.writing ? `written by job ${c.job}: stop its packets job first` : "packets_delete";
    td.append(a, b);
    tr.append(td);
    return tr;
  }

  // The operator's place in a row's name or rate field (the element, its row and class,
  // the selection), when one has focus: the redraw replaces it, so restoreField puts the
  // focus and the caret back in the new one.
  focusedField() {
    const a = document.activeElement;
    if (!a || !this.el.contains(a) || !a.matches(FIELDS)) return null;
    const tr = a.closest("tr[data-id]");
    if (!tr) return null;
    let sel = null;
    try {
      // A number input has no selection (null, or a throw in older engines).
      if (a.selectionStart !== null) sel = [a.selectionStart, a.selectionEnd, a.selectionDirection];
    } catch {
      sel = null;
    }
    return { row: tr.className.split(" ")[0], id: tr.dataset.id, cls: a.className, sel };
  }

  restoreField(place) {
    if (!place) return;
    const tr = [...this.el.querySelectorAll(`tr.${place.row}`)].find((r) => r.dataset.id === place.id);
    const input = tr?.querySelector(`input.${place.cls}`);
    if (!input) return;
    input.focus({ preventScroll: true });
    if (place.sel && !input.readOnly) {
      try {
        input.setSelectionRange(...place.sel);
      } catch {
        // No selection on this input type.
      }
    }
  }

  // A `tr.artefact` (see the header). The thumbnail's Blob URL is filled in by readPictures
  // once fetched; the row is re-read from the cache on each redraw.
  artefactRow(a) {
    const tr = document.createElement("tr");
    tr.className = "artefact";
    tr.dataset.id = a.id;
    const cells = [
      timeText(a.time_ns),
      `${(a.mode && (this.rowNames.get(a.mode) ?? a.mode)) || "artefact"} ${mhzText(a.center_hz)} MHz`,
      a.file,
      sizeText(a.bytes),
    ];
    for (const text of cells) {
      const td = document.createElement("td");
      td.textContent = text;
      td.title = text;
      tr.append(td);
    }
    const thumb = document.createElement("td");
    thumb.className = "thumb";
    if (typeof a.media_type === "string" && a.media_type.startsWith("image/")) {
      const img = document.createElement("img");
      img.className = "picture";
      img.alt = `the stored picture ${a.file}`;
      img.title = a.file;
      img.loading = "lazy";
      const url = this.pictures.get(a.id);
      if (url) img.src = url;
      thumb.append(img);
    }
    tr.append(thumb);
    const td = document.createElement("td");
    td.className = "actions";
    const link = document.createElement("a");
    link.className = "artefact-download";
    link.href = `${this.api.base}/artefacts/${encodeURIComponent(a.id)}.${extOf(a.file)}`;
    link.textContent = "Download";
    link.title = `download ${a.file} (${a.media_type})`;
    td.append(link);
    const b = document.createElement("button");
    b.type = "button";
    b.dataset.action = "delete";
    b.textContent = this.armed.has(a.id) ? "sure?" : "Delete";
    b.title = "artefacts_delete";
    td.append(b);
    tr.append(td);
    return tr;
  }

  // An artefact's URL on the node: `<id>.<ext>`, the extension of its own `file`.
  artefactUrl(a) {
    return `${this.api.base}/artefacts/${encodeURIComponent(a.id)}.${extOf(a.file)}`;
  }

  // The pictures the rows and the job pane show, fetched with the bearer into Blob URLs:
  // every image record while the pane has been shown (its own rows), and beside those the
  // newest image record of each job when it has not (the job pane's rows). Each is fetched
  // once and filled into the row that waits for it. The poll never awaits these fetches,
  // so a stalled thumbnail body cannot hold the pane's refresh up.
  async readPictures() {
    if (this.destroyed) return;
    const images = this.artefacts.filter(
      (a) => typeof a.media_type === "string" && a.media_type.startsWith("image/"),
    );
    const wanted = this.everShown || this.shown() ? images : newestPerJob(images);
    const toFetch = wanted.filter((a) => !this.pictures.has(a.id) && !this.fetching.has(a.id));
    if (!toFetch.length) return;
    await Promise.allSettled(toFetch.map((a) => this.readPicture(a)));
  }

  async readPicture(a) {
    this.fetching.add(a.id);
    try {
      const resp = await fetch(this.artefactUrl(a), {
        headers: { Authorization: "Bearer " + this.api.secret },
      });
      if (this.destroyed) return;
      if (!resp.ok) return;
      const blob = await resp.blob();
      // The record may have left the list while its bytes were read (a delete's
      // refresh had nothing to revoke): recheck it is still listed, or drop the
      // blob rather than cache a URL no row will revoke.
      if (this.destroyed || !this.recordListed(a.id)) return;
      const url = URL.createObjectURL(blob);
      this.pictures.set(a.id, url);
      const img = this.el.querySelector(`tr.artefact[data-id="${a.id}"] td.thumb img.picture`);
      if (img) img.src = url;
    } catch {
      // The next poll tries the picture again.
    } finally {
      this.fetching.delete(a.id);
    }
  }

  // Whether `id` is still in the artefact list.
  recordListed(id) {
    return this.artefacts.some((x) => x.id === id);
  }

  // A job's newest image artefact, for the job pane's row: its Blob URL and the record's
  // `file`, or null while its picture is not fetched (the next redraw picks it up).
  jobPicture(job) {
    if (this.destroyed) return null;
    const images = this.artefacts.filter(
      (a) => a.job === job && typeof a.media_type === "string" && a.media_type.startsWith("image/"),
    );
    const newest = images[images.length - 1];
    const url = newest ? this.pictures.get(newest.id) : null;
    return url ? { url, title: newest.file, alt: `the job's newest picture ${newest.file}` } : null;
  }

  // The `table.signatures` under the captures (see the header).
  signatureTable() {
    const body = document.createElement("tbody");
    for (const s of this.signatures) {
      const tr = document.createElement("tr");
      tr.className = `signature ${s.state}`;
      tr.dataset.id = s.id;
      const accepted = s.state === "accepted";
      const proposed = s.state === "proposed";
      const name = document.createElement("td");
      name.className = "name";
      const input = document.createElement("input");
      input.type = "text";
      input.className = "sig-name";
      input.value = proposed ? (this.names.get(s.id) ?? s.name) : s.name;
      input.readOnly = !proposed;
      input.title = proposed ? "the name Accept gives it" : s.name;
      name.append(input);
      const conf = document.createElement("td");
      conf.className = "confidence";
      conf.textContent = typeof s.confidence === "number" ? s.confidence.toFixed(2) : "";
      const state = document.createElement("td");
      state.className = "state";
      if (accepted && s.decoder) {
        const row = document.createElement("code");
        row.textContent = s.decoder;
        state.append("accepted · learned ", row);
      } else state.textContent = s.state;
      state.title = [s.decoder_file, s.decoder_note].filter(Boolean).join(" · ") || state.textContent;
      const evidence = document.createElement("td");
      evidence.className = "evidence";
      evidence.textContent = signatureText(s);
      evidence.title = evidence.textContent;
      const actions = document.createElement("td");
      actions.className = "actions";
      const buttons = [
        ...(proposed
          ? [["accept", "Accept"], ["reject", this.armedReject.has(s.id) ? "sure?" : "Reject"]]
          : []),
        ...(accepted ? [["retract", "Retract"]] : []),
        ["delete", this.armedDelete.has(s.id) ? "sure?" : "Delete"],
      ];
      for (const [action, label] of buttons) {
        const b = document.createElement("button");
        b.type = "button";
        b.dataset.action = action;
        b.textContent = label;
        actions.append(b);
      }
      tr.append(name, conf, state, evidence, actions);
      body.append(tr);
    }
    const table = document.createElement("table");
    table.className = "signatures";
    table.append(body);
    return table;
  }

  // The symbol rate Work the bits sends: what was typed, else the features' (empty: none).
  rateInput(c) {
    const input = document.createElement("input");
    input.type = "number";
    input.className = "bits-rate";
    input.min = "1";
    input.step = "1";
    input.placeholder = "Bd";
    input.title = "symbol rate for Work the bits (empty: the node's measurement)";
    const rate = c.features?.symbol_rate_baud;
    input.value = this.rates.get(c.id) ?? (typeof rate === "number" ? String(Math.round(rate)) : "");
    return input;
  }

  async click(ev) {
    const send = ev.target.closest('tr.capture button[data-act="sendto"]');
    if (send) {
      const c = this.captures.find((x) => x.id === send.closest("tr.capture").dataset.id);
      if (c) this.menu()?.openCapture(send, c);
      return;
    }
    const b = ev.target.closest("button[data-action]");
    if (b && b.dataset.action === "delete-all") return this.removeAll();
    const sig = ev.target.closest("tr.signature");
    if (b && sig) {
      if (b.dataset.action === "reject") return this.reject(sig.dataset.id);
      if (b.dataset.action === "retract") return this.retract(sig.dataset.id);
      if (b.dataset.action === "delete") return this.deleteSignature(sig.dataset.id);
      if (b.dataset.action === "accept") return this.accept(sig.dataset.id, sig.querySelector("input.sig-name")?.value);
      return;
    }
    const a = ev.target.closest("a.packets-download");
    if (a) {
      ev.preventDefault();
      return this.downloadPackets(a.closest("tr").dataset.id);
    }
    const art = ev.target.closest("tr.artefact");
    if (art) {
      const link = ev.target.closest("a.artefact-download");
      const rec = this.artefacts.find((x) => x.id === art.dataset.id);
      if (!rec) return;
      if (link) {
        ev.preventDefault();
        return this.downloadArtefact(rec);
      }
      if (b && b.dataset.action === "delete") return this.removeArtefact(rec.id);
      return;
    }
    const pk = ev.target.closest("tr.packet-capture");
    if (b && pk) return this.removePackets(pk.dataset.id);
    const tr = ev.target.closest("tr.capture");
    if (!b || !tr) return;
    const id = tr.dataset.id;
    const action = b.dataset.action;
    if (action === "delete") return this.remove(id);
    if (this.busy.has(id + action)) return;
    this.busy.add(id + action);
    try {
      if (action === "classify") await this.classify(id);
      else if (action === "download") await this.download(id);
      else if (action === "bits") await this.bits(id, tr.querySelector("input.bits-rate")?.value);
    } finally {
      this.busy.delete(id + action);
    }
  }

  async classify(id) {
    this.t.note(`${id}: classify…`);
    try {
      const r = await this.api.op({ op: "capture_classify", capture: id });
      const v = r && r.result === "classification" ? r.value : null;
      if (!v) return;
      if (!(v.labels || []).length) this.t.note(`${id}: no labels`);
      for (const l of v.labels || []) {
        const conf = typeof l.confidence === "number" ? ` ${l.confidence.toFixed(2)}` : "";
        this.t.note(`${id}: L${l.layer} ${l.name}${conf}${l.evidence ? ` (${l.evidence})` : ""}`);
      }
      for (const t of v.tried || []) {
        this.t.note(`tried ${t.mode} ${Number(t.score).toFixed(2)} ${t.outcome}`);
      }
      // The register's verdict when the node sends one; an older node's allocations' line.
      const reg = registerVerdictLine(v.register) ?? registerText(v.allocations);
      if (reg) this.t.note(`${id}: ${reg}`);
      if (v.origins) this.onOrigins?.(`capture:${id}`, v.origins);
    } catch (e) {
      this.t.note(`capture_classify: ${e.message}`, true);
    }
  }

  async bits(id, rateText) {
    const c = this.captures.find((x) => x.id === id);
    const rate = Number.parseInt(rateText, 10);
    try {
      const r = await this.api.op({
        op: "bits_start",
        capture: id,
        modulation: null,
        symbol_rate_baud: Number.isFinite(rate) && rate > 0 ? rate : null,
        order: null,
      });
      const job = r && r.result === "job" ? r.value : null;
      if (!job) return;
      this.t.note(`started bits ${job} on ${c ? khzText(c.bandwidth_hz) : "?"} kHz`);
      this.onBits?.(job);
      this.panes?.select("bits");
    } catch (e) {
      this.t.note(`bits_start: ${e.message}`, true);
    }
  }

  async download(id) {
    try {
      for (const ext of ["sigmf-meta", "sigmf-data"]) {
        const resp = await fetch(`${this.api.base}/captures/${encodeURIComponent(id)}.${ext}`, {
          headers: { Authorization: "Bearer " + this.api.secret },
        });
        if (!resp.ok) throw new Error(`${id}.${ext}: HTTP ${resp.status}`);
        const url = URL.createObjectURL(await resp.blob());
        const a = document.createElement("a");
        a.href = url;
        a.download = `${id}.${ext}`;
        document.body.append(a);
        a.click();
        a.remove();
        setTimeout(() => URL.revokeObjectURL(url), 10000);
      }
    } catch (e) {
      this.t.note(`download: ${e.message}`, true);
    }
  }

  // The pcapng, fetched with the bearer and saved as a Blob.
  async downloadPackets(id) {
    try {
      const resp = await fetch(`${this.api.base}/captures/${encodeURIComponent(id)}.pcapng`, {
        headers: { Authorization: "Bearer " + this.api.secret },
      });
      if (!resp.ok) throw new Error(`${id}.pcapng: HTTP ${resp.status}`);
      const url = URL.createObjectURL(await resp.blob());
      const a = document.createElement("a");
      a.href = url;
      a.download = `${id}.pcapng`;
      document.body.append(a);
      a.click();
      a.remove();
      setTimeout(() => URL.revokeObjectURL(url), 10000);
    } catch (e) {
      this.t.note(`download: ${e.message}`, true);
    }
  }

  async removePackets(id) {
    if (!this.confirmed(this.armed, id)) return;
    try {
      await this.api.op({ op: "packets_delete", capture: id });
    } catch (e) {
      this.t.note(`packets_delete: ${e.message}`, true);
    }
    await this.poll();
  }

  // The artefact, fetched with the bearer and saved as a Blob named after the last `/`-part
  // of the record's `file`.
  async downloadArtefact(rec) {
    try {
      const name = rec.file.split("/").pop() || `${rec.id}.${extOf(rec.file)}`;
      const resp = await fetch(this.artefactUrl(rec), {
        headers: { Authorization: "Bearer " + this.api.secret },
      });
      if (!resp.ok) throw new Error(`${rec.file}: HTTP ${resp.status}`);
      const url = URL.createObjectURL(await resp.blob());
      const a = document.createElement("a");
      a.href = url;
      a.download = name;
      document.body.append(a);
      a.click();
      a.remove();
      setTimeout(() => URL.revokeObjectURL(url), 10000);
    } catch (e) {
      this.t.note(`download: ${e.message}`, true);
    }
  }

  // Delete (see the header): arm, then a second click within DELETE_CONFIRM_MS deletes.
  async removeArtefact(id) {
    if (!this.confirmed(this.armed, id)) return;
    try {
      await this.api.op({ op: "artefacts_delete", artefact: id });
    } catch (e) {
      this.t.note(`artefacts_delete: ${e.message}`, true);
    }
    await this.poll();
  }

  async remove(id) {
    if (!this.armed.has(id)) {
      this.armed.set(
        id,
        setTimeout(() => {
          this.armed.delete(id);
          if (!this.destroyed) this.render();
        }, DELETE_CONFIRM_MS),
      );
      this.render();
      return;
    }
    clearTimeout(this.armed.get(id));
    this.armed.delete(id);
    try {
      await this.api.op({ op: "capture_delete", capture: id });
    } catch (e) {
      this.t.note(`capture_delete: ${e.message}`, true);
    }
    await this.poll();
  }

  // Accept (see the header): `name` is the row's input, sent only when it was changed.
  async accept(id, typed) {
    const key = `${id}accept`;
    if (this.busy.has(key)) return;
    this.busy.add(key);
    const s = this.signatures.find((x) => x.id === id);
    const text = (typed ?? "").trim();
    const name = text && text !== s?.name ? text : null;
    try {
      const r = await this.api.op({ op: "signature_accept", id, name });
      const rec = r && r.result === "signature" ? r.value : null;
      if (rec) {
        this.names.delete(id);
        const undo = { label: "Undo", run: () => this.retract(id) };
        this.t.note(`accepted ${rec.name} (${rec.id.slice(-ID_TAIL)})`, false, [undo]);
        if (rec.decoder_note) this.t.note(`${rec.id.slice(-ID_TAIL)}: ${rec.decoder_note}`);
      }
    } catch (e) {
      this.t.note(`signature_accept: ${e.message}`, true);
    } finally {
      this.busy.delete(key);
    }
    await this.poll();
  }

  // Whether a click on `id`'s button armed in `armed` confirms: the first arms it (the button
  // reads `sure?` for DELETE_CONFIRM_MS) and answers false, a second within that answers true.
  confirmed(armed, id) {
    if (!armed.has(id)) {
      armed.set(
        id,
        setTimeout(() => {
          armed.delete(id);
          if (!this.destroyed) this.render();
        }, DELETE_CONFIRM_MS),
      );
      this.render();
      return false;
    }
    clearTimeout(armed.get(id));
    armed.delete(id);
    return true;
  }

  // Retract (see the header; the accept note's Undo too): no confirm.
  async retract(id) {
    const key = `${id}retract`;
    if (this.busy.has(key)) return;
    this.busy.add(key);
    try {
      const r = await this.api.op({ op: "signature_retract", id });
      const rec = r && r.result === "signature" ? r.value : null;
      if (rec) {
        this.t.note(`retracted ${rec.name} (${rec.id.slice(-ID_TAIL)})`);
        if (rec.decoder_note) this.t.note(`${rec.id.slice(-ID_TAIL)}: ${rec.decoder_note}`);
      }
    } catch (e) {
      this.t.note(`signature_retract: ${e.message}`, true);
    } finally {
      this.busy.delete(key);
    }
    await this.poll();
  }

  // Delete a signature (see the header): arm, then a second click deletes.
  async deleteSignature(id) {
    if (!this.confirmed(this.armedDelete, id)) return;
    try {
      const r = await this.api.op({ op: "signature_delete", id });
      const rec = r && r.result === "signature" ? r.value : null;
      if (rec) {
        this.t.note(`deleted ${rec.name} (${rec.id.slice(-ID_TAIL)})`);
        if (rec.decoder_note) this.t.note(`${rec.id.slice(-ID_TAIL)}: ${rec.decoder_note}`);
      }
    } catch (e) {
      this.t.note(`signature_delete: ${e.message}`, true);
    }
    await this.poll();
  }

  // Reject (see the header): arm, then a second click within DELETE_CONFIRM_MS rejects.
  async reject(id) {
    if (!this.confirmed(this.armedReject, id)) return;
    try {
      const r = await this.api.op({ op: "signature_reject", id });
      const rec = r && r.result === "signature" ? r.value : null;
      if (rec) this.t.note(`rejected ${rec.name} (${rec.id.slice(-ID_TAIL)})`);
    } catch (e) {
      this.t.note(`signature_reject: ${e.message}`, true);
    }
    await this.poll();
  }

  // Delete all (see the header): arm, then every unpinned capture of the last list.
  async removeAll() {
    if (this.deletingAll) return;
    if (this.armedAll === null) {
      this.armedAll = setTimeout(() => {
        this.armedAll = null;
        if (!this.destroyed) this.render();
      }, DELETE_CONFIRM_MS);
      this.render();
      return;
    }
    clearTimeout(this.armedAll);
    this.armedAll = null;
    this.deletingAll = true;
    this.render();
    const pinned = this.captures.filter((c) => c.pinned).length;
    let deleted = 0;
    const failed = [];
    try {
      for (const c of this.captures.filter((x) => !x.pinned)) {
        try {
          await this.api.op({ op: "capture_delete", capture: c.id });
          deleted += 1;
        } catch (e) {
          failed.push(`${c.id}: ${e.message}`);
        }
      }
    } finally {
      this.deletingAll = false;
    }
    const kept = pinned ? ` (${pinned} pinned kept)` : "";
    this.t.note(`deleted ${deleted} capture${deleted === 1 ? "" : "s"}${kept}`);
    for (const f of failed) this.t.note(`capture_delete ${f}`, true);
    await this.poll();
  }

  destroy() {
    this.destroyed = true;
    clearTimeout(this.timer);
    clearTimeout(this.armedAll);
    for (const t of this.armed.values()) clearTimeout(t);
    for (const t of this.armedReject.values()) clearTimeout(t);
    for (const t of this.armedDelete.values()) clearTimeout(t);
    for (const url of this.pictures.values()) URL.revokeObjectURL(url);
    this.pictures.clear();
    this.el.removeEventListener("click", this.onClick);
    this.el.removeEventListener("input", this.onInput);
    this.panes?.unregister("explore");
  }
}

// The extension of a `file` label: the part after the last `.` of its last `/`-part.
function extOf(file) {
  const last = String(file ?? "").split("/").pop() ?? "";
  const at = last.lastIndexOf(".");
  return at < 0 ? "" : last.slice(at + 1);
}

// The newest image record of each job: what the job pane's rows show while the Explore pane
// itself has not been shown (its own thumbnails would name the rest).
function newestPerJob(records) {
  const newest = new Map();
  for (const a of records) newest.set(a.job, a);
  return [...newest.values()];
}
