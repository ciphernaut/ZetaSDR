#!/usr/bin/env python3
"""Generate the ZetaSDR architecture diagram (SVG) and the page around it.

Edit the data below, run `python3 docs/architecture/gen.py`, commit the outputs.
Solid boxes are shipped; amber dashed boxes are pencilled-in plans (TODO.md and
the plan series). Numbered discs point at the notes under the figure.
"""
from __future__ import annotations
import html, pathlib

HERE = pathlib.Path(__file__).parent
AS_OF = "2026-12-01, main 7a76815d, v0.2.0 plus unreleased work"
SHIPPED = "shipped (on main: v0.2.0 and the unreleased work)"
PLANNED = "planned (open in TODO.md and ROADMAP.md)"
AMBER = "#b7791f"
FONT = "Inter, 'Segoe UI', Helvetica, Arial, sans-serif"
W = 1660

# --- text helpers -----------------------------------------------------------
def wrap(text: str, width_px: float, size: float) -> list[str]:
    cw = size * 0.53
    maxc = max(8, int((width_px - 16) / cw))
    out: list[str] = []
    for para in text.split("\n"):
        words, line = para.split(), ""
        for w in words:
            cand = (line + " " + w).strip()
            if len(cand) > maxc and line:
                out.append(line); line = w
            else:
                line = cand
        out.append(line)
    return out

def esc(s: str) -> str:
    return html.escape(s, quote=False)

# --- drawing primitives -----------------------------------------------------
parts: list[str] = []
def emit(s: str): parts.append(s)

def box(x, y, w, h, title, body="", planned=False, note=None, title_size=12.5, body_size=10.5, tag=None):
    stroke = AMBER if planned else "currentColor"
    dash = ' stroke-dasharray="6 4"' if planned else ""
    fill_op = "0.03" if planned else "0.07"
    emit(f'<rect x="{x}" y="{y}" width="{w}" height="{h}" rx="6" fill="currentColor" fill-opacity="{fill_op}" stroke="{stroke}" stroke-width="{1.6 if planned else 1.2}"{dash}/>')
    ty = y + 16
    style = ' font-style="italic"' if planned else ""
    emit(f'<text x="{x+8}" y="{ty}" font-size="{title_size}" font-weight="700"{style}>{esc(title)}</text>')
    if planned:
        emit(f'<text x="{x+w-8}" y="{ty}" font-size="9" font-weight="700" text-anchor="end" fill="{AMBER}" letter-spacing="0.08em">{esc(tag or "PLANNED")}</text>')
    elif tag:
        emit(f'<text x="{x+w-8}" y="{ty}" font-size="9" text-anchor="end" opacity="0.7" letter-spacing="0.06em">{esc(tag)}</text>')
    if body:
        lines = wrap(body, w, body_size)
        op = ' opacity="0.85"' if planned else ""
        emit(f'<text x="{x+8}" y="{ty+15}" font-size="{body_size}"{op}>')
        for i, ln in enumerate(lines):
            dy = 0 if i == 0 else body_size + 2.5
            emit(f'<tspan x="{x+8}" dy="{dy}">{esc(ln)}</tspan>')
        emit('</text>')
    if note is not None:
        notes = note if isinstance(note, (list, tuple)) else [note]
        callout(x, y, notes[0])
        # further discs sit on the top edge just past the title, clear of its letters
        tx = x + 8 + len(title) * title_size * 0.6 + 14
        for k, n in enumerate(notes[1:]):
            callout(tx + 22 * k, y, n)
    return (x, y, w, h)

def need_h(title, body, w, body_size=10.5):
    n = len(wrap(body, w, body_size)) if body else 0
    return 16 + 15 + n * (body_size + 2.5) + 2

def row(y, items, xs, w, min_h=0):
    """items: list of dicts(title, body, planned, note, tag). Draws them at one height; returns that height."""
    h = max([min_h] + [need_h(i["title"], i.get("body", ""), w) for i in items])
    for x, i in zip(xs, items):
        box(x, y, w, h, i["title"], i.get("body", ""), planned=i.get("planned", False), note=i.get("note"), tag=i.get("tag"))
    return h

def callout(x, y, n, planned=False):
    # a numbered disc on the box's top-left corner
    emit(f'<circle cx="{x}" cy="{y}" r="9" fill="currentColor" fill-opacity="{0.9}"/>')
    emit(f'<text x="{x}" y="{y+3.6}" font-size="10.5" font-weight="700" text-anchor="middle" fill="#ffffff" stroke="none">{n}</text>')

def band(y, h, label, planned=False):
    emit(f'<rect x="112" y="{y}" width="{W-112-4}" height="{h}" rx="8" fill="currentColor" fill-opacity="0.025"/>')
    emit(f'<text x="18" y="{y+16}" font-size="10.5" font-weight="700" letter-spacing="0.12em" opacity="0.75">{esc(label)}</text>')

def arrow(x1, y1, x2, y2, label=None, planned=False, dash=False, anchor="middle", lx=None, ly=None, both=False):
    stroke = AMBER if planned else "currentColor"
    d = ' stroke-dasharray="5 4"' if (planned or dash) else ""
    ms = ' marker-start="url(#arrow-start)"' if both else ""
    emit(f'<line x1="{x1}" y1="{y1}" x2="{x2}" y2="{y2}" stroke="{stroke}" stroke-width="1.3"{d} marker-end="url(#arrow)"{ms}/>')
    if label:
        lx = (x1 + x2) / 2 + 6 if lx is None else lx
        ly = (y1 + y2) / 2 + 3.5 if ly is None else ly
        emit(f'<text x="{lx}" y="{ly}" font-size="10" text-anchor="{anchor}" opacity="0.85">{esc(label)}</text>')

def label(x, y, text, size=10, anchor="start", bold=False, op=0.8):
    emit(f'<text x="{x}" y="{y}" font-size="{size}" text-anchor="{anchor}" opacity="{op}"{" font-weight=\"700\"" if bold else ""}>{esc(text)}</text>')

# --- layout -----------------------------------------------------------------
# Columns: content x=130..1350, outside-the-node column x=1382..1640
CX0, CX1 = 130, 1296
OX0, OX1 = 1404, 1640

# Title
emit(f'<text x="18" y="34" font-size="22" font-weight="800">ZetaSDR architecture</text>')
label(300, 34, f"as it stands {AS_OF}; planned work pencilled in amber", size=12, op=0.8)
# legend
emit(f'<rect x="18" y="48" width="26" height="12" rx="3" fill="currentColor" fill-opacity="0.07" stroke="currentColor" stroke-width="1.2"/>')
label(50, 58, SHIPPED, size=10.5)
emit(f'<rect x="350" y="48" width="26" height="12" rx="3" fill="currentColor" fill-opacity="0.03" stroke="{AMBER}" stroke-width="1.6" stroke-dasharray="6 4"/>')
label(382, 58, PLANNED, size=10.5)
callout(840, 54, "n"); label(854, 58, "see note n under the figure", size=10.5)
emit(f'<line x1="1010" y1="54" x2="1050" y2="54" stroke="currentColor" stroke-width="1.3" marker-end="url(#arrow)"/>'); label(1056, 58, "data or control flow (label says which)", size=10.5)

# ---- layout engine: measure first, then draw -------------------------------
def cols(n, gap, x0=CX0, x1=CX1):
    w = (x1 - x0 - (n - 1) * gap) / n
    return [x0 + i * (w + gap) for i in range(n)], w

def rowh(items, w, min_h=0):
    return max([min_h] + [need_h(i["title"], i.get("body", ""), w) for i in items])

def draw_row(y, items, xs, w, h):
    for x, i in zip(xs, items):
        box(x, y, w, h, i["title"], i.get("body", ""), planned=i.get("planned", False), note=i.get("note"), tag=i.get("tag"))

OW = OX1 - OX0 - 20
OX = OX0 + 10
PAD = 14
GAPY = 14

# ---- content ---------------------------------------------------------------
clients = [
 dict(title="zeta CLI", note=1, body="crate zeta. zeta <group> <verb> --flag: one-shot (opens the node in-process, applies one op, exits) or --node URL --secret against a serving node. zeta serve runs the node (--listen, --llm-*, --stt-*, the --source-* flags, and the operator's directories: --modes-dir, --handlers-dir, --sets-dir, --registers-dir, --themes-dir, --run-dir). Local-only: ops tail, transcripts tail, modes check, registers check, soapy find, operating-guide. --then-tail starts a job and tails it; stream save writes a video frame as a PNG."),
 dict(title="Web UI", note=(10, 16, 17), body="crate zeta-ui: plain JS embedded in the binary, served at /ui/. A tab per radio with its health figures and an Input group. Waterfall (fine capture + coarse scan layer, blank under a mask; a KiwiSDR's own sweep live on its tab), ribbons, the rail of job tags, job list, graph view, channel-plan axis, Ctrl-K command line, microphone to /stt. Events arrive on one feed per source. The box menu's first entry is the node's choice for the box; its Decode entries are greyed with the row's reason when nothing can run them. A boxed demod is fitted to the measured signal; outlines drag to retune (job_retune). Listen to all plays a mix; a speaking channel lights up. Panes: Subjects (one row per aircraft, ship, sonde or station), Map (vendored Leaflet, tiles from five providers, tracks, the register's origins), Explore (burst captures: What is this, Download, Send to; signatures to accept; packet captures to download), Bits (hex rows, sync hits, hypotheses, the eye, the clock) and Video (analog video and a multiplex's services; thumbnails on the job tags). Themes are folders (console default, plain, cyberpunk, terminal, psytrance, vibecoder, the operator's own) served at /ui/themes/<id>/."),
 dict(title="MCP server", body="crate zeta-mcp: zeta-mcp --node URL. One MCP tool per operation, generated from the schema; the operating guide (OPERATING.md) is the resource zeta://operating-guide."),
 dict(title="Python SDK and scripts", body="sdk/python zeta_plugin (plugin protocol), examples/python (cb_watch.py: elastic spectrum, demod + transcribe on active CB channels; gain.py; stt_daemon_stub.py; separate_stub.py), skills/zetasdr (the agent skill, generated), deploy/pi (systemd unit, Pi build), tools/install-vocoders.sh (builds zeta-mbe on the operator's machine), docs/wireshark/zetasdr.lua (a dissector for the node's Mode S packets)."),
 dict(title="Agent", note=19, body="crate zeta-agent: zeta ask \"REQUEST\" and POST /ask. OpenAI-compatible tool-calling loop over the operation set; tools and guide from OPERATING.md. A radio selection policy (focus by default: the page's shown radio, else stop and ask; focus-fallback, free-first, ask) picks the radio for a request that names none and checks each radio-taking call. Refuses stops, replace, capture and packet deletes and signature decisions unless the run allows them. Completes a set_start with the set's roles and prefer. A tool call cut off at the turn's token budget (--llm-max-tokens) ends the run saying so. Its calls appear on the ops stream. Asked from the page (page_tools), it also has view_set for that tab's view settings, applied by the page, never by the node."),
]
client_labels = ["in-process or HTTP", "HTTP + ws", "HTTP", "HTTP", "HTTP, or in-process via /ask"]
llm = dict(title="LLM server", body="OpenAI-compatible chat API (e.g. llama.cpp or vLLM), on the node's host or another. The agent sends the tool list and the transcript; thinking off, a token budget per turn, prose-answer detection.")

ws = dict(title="zeta-ws: HTTP + WebSocket, bearer secret on every API route", note=1, body="POST /op (one operation) · GET /schema · GET /health (stages_running among its figures) · GET /streams · ws /stream/{id} (text frames; ?format=binary ships IQ as VRT and video as PNG, JPEG or fragmented MP4, &video=smooth|sharp|thumb) · GET /streams/{id}/tail · POST /ask (agent) · POST /stt, GET /stt/languages (speech) · GET /captures/<id>.sigmf-meta|.sigmf-data|.pcapng · GET /operating-guide (and /agents-md, its older path) · /, /ui/ and /ui/themes/<id>/ (the page's files, no bearer). Routes: http.rs, stream.rs, ask.rs, stt.rs, captures.rs, ui.rs, auth.rs.")
client = dict(title="zeta-client", body="Typed client of a node: remote.rs (HTTP), ws.rs (streams), tools.rs and guide.rs (tool list and guide text shared by the CLI, MCP and agent). Local transport: a one-shot CLI calls Node::apply in-process; serve.lock keeps mutating one-shots off a served state dir.")
peers = dict(title="Other ZetaSDR nodes", note=7, body="Federation peers: a node is a source for another (--source-node), forwards speech (--stt-node, X-Zeta-Stt-Hop loop guard), and is driven with --node. One secret per node.")

core_a = [
 dict(title="Operation set", note=1, body="ops.rs: the typed ops, by group: source_* (list, ensure, pin, unpin, free, measure, fit, set_gain, set_input, set_capture), job_* (start, attach, retune, list, stop, context), jobs_stop, plan_start, set_list/start/stop, mix_start, stream_list/tail, graph_get/put/start, bits_start, iq_read, classify, choice_policy_*, handler_policy_*, knowledge_lookup, origin_lookup, register_site, channel_plans, modes_list/show, themes_list, station_*, capture_list/show/classify/decode/delete, packets_list/delete, signature_* (list, show, propose, accept, reject, retract, delete), host, schema. JSON schema; every field required; corrective errors (field, range, suggested, conflict holders). CLI form and JSON form are the same op."),
 dict(title="Job runtime", note=(6, 10, 15), body="job.rs, node/launch.rs, retune.rs, persist.rs: a job is a graph on a source band; persisted, resumed by serve (widest first, elastic next, a scan last), history of 50. A job may be held, or transient (never resumed); a job a running controller started cannot be retuned, replaced or stopped from outside. job_retune relaunches a running job under its id on a new band; job_start with beside starts a sibling on the same band by another handler, the two in one group. Attached jobs (transcribe, packets, service, a decoder row riding a demodulator) read another job's stream, hold no lease and follow their input through a retune or graph_put. capture_decode replays a stored capture into a mode's handler with no radio."),
 dict(title="Lease manager", note=2, body="lease.rs: one tuning per source. Rigid leases (decoders, identify, watch), a time-shared lease for a stepped scan that gives way to them and waits, elastic followers (the page's spectrum), pins (a holder that is not a job). Per-source gate; replace stops named holders and tunes in one step; job_retune moves a lease, or a whole group, under the gate; conflicts name the holders and the options. A source's capture policy (fit or widest) and source_fit choose how wide a radio is tuned; a band past a source's measured ceiling is refused as insufficient bandwidth."),
 dict(title="Graph document + stage registry", body="graph.rs, stage.rs: nodes (kind, params) and typed edges; each stage kind has a params_schema and typed inputs and outputs (OPERATING.md lists them all); a job kind expands to a built-in graph (channel → demod → decoder); graph_get/put restarts under the same id; graph_start runs a graph with no radio (capture_in, stream_in or mix at its root) on the node source; re-expandable puts carry squelch, guard and width across capture changes. Stage::readiness lets a stage say it cannot run."),
]
core_b = [
 dict(title="IQ ring and stores", body="ring.rs: per-source IQ history under --ring-budget-mb (10 s at narrow rates, down to 1 s at wide ones), kept in segments across gaps. classify reads a span; older spans fail too_old, a span across a gap fails gap. bursts.rs: the burst store (iq_read recordings, burst captures, a choose job's trial slices on their own budget; expiry by size and age). packets.rs, pcapng.rs: the packet store. sessions.rs: what each exploration job saw."),
 dict(title="Channel bank", note=3, body="bank.rs over zeta-dsp PfbBank: at 2 Msps and up one polyphase filter bank per source splits the capture into coarse bins; a channel that fits a bin is bank-served, wider or odd-rate ones take the direct path. job_context shows channel.path; source_list shows the bank."),
 dict(title="Streams and ports", body="stream.rs, port.rs, types.rs: typed streams (iq, audio, video, text, event, sink, packet, ts), frames with provenance (source, job, channel, start_ns, end_ns), the node's own ops stream, one event feed per source (appended to events.log) and a replay feed, lagged/missed accounting, stream_tail. Port trait: a source's tune + push side, its input selection and, for a source that can, its own sweep (Port::sweep)."),
 dict(title="Capture and sources", note=(8, 9), body="capture.rs, node/sources.rs, recover.rs, scan.rs, self_sweep.rs: source_ensure, pin/unpin, free, set_gain, set_input, set_capture, fit, measure; capability records (rates, depths, sweep); a record per source (sources/<id>.json); faults (device lost, worker died, too_busy, remote gone); a healed source gets its input, gain, pin and failed jobs back. scan steps a span at the radio's pace on two grids a quarter step apart, each step's centre notch and unused edges masked, or is swept by a source that sweeps for itself (a KiwiSDR's waterfall), with no lease and no IQ."),
]
core_c = [
 dict(title="Mode registry", note=4, body="modes/: one row per mode from modes/*.json (over thirty: the four demodulators, APRS, AIS, pagers, RDS, the aircraft links, sondes, digital voice, analog video, DVB-T and the rows only OnAir decodes), then the operator's --modes-dir. A row names its band, modulation, decoder (a graph, a program, or none of its own), outputs, event schema, subject, summary template and identify rule. Handler files (handlers/*.json, then --handlers-dir) add programs to the modes they list; a handler policy picks one. States ready, broken, unavailable. weights.json holds the scoring weights. zeta modes check runs a row's test, per handler with --handler."),
 dict(title="Knowledge and the register", note=14, body="knowledge.rs, learned.rs, register.rs, reach.rs, propagation.rs, node/origin.rs: providers answer knowledge_lookup for a band: built-in seed signatures, the iNTERCEPT catalogue (594 signals, Apache-2.0), the operator's accepted signatures (tier learned) and, with --knowledge-acma, the ACMA licence register over an MCP client. The register's queries are data rows (registers/acma/*.json, then --registers-dir). One register answer per band: plan segments, licensed candidates with their geometry and the level expected from EIRP. origin_lookup scores the transmitters a signal may come from; register_site lists a site's channels. station.json holds the node's position, region and antennas; a source may have a position of its own."),
 dict(title="Classify, choice, signatures", note=(5, 11), body="classify.rs, choice.rs, choice_policy.rs, signatures.rs, bits.rs: layer 1 labels the measured band (wfm, fm, am, ssb, fsk, psk, ook, carrier, noise, unknown); layer 2 scores every decoder row, tries the best 5 as decode-to-identify (CRC/BCH pass = proof) and scores the catalogue and the accepted signatures; layer 3 is an empty slot. The answer carries choice: the job to start, its evidence and a runner-up, weighed against the emission the register or a plan expects. Unknown stays unknown. Signatures are proposed by the node or by hand; the operator accepts, rejects, retracts or deletes them. bits_start builds the layer-4 chain from a capture's feature record and refuses rather than guesses a rate."),
 dict(title="Identify, choose, watch", note=5, body="node/identify.rs, choose.rs, watch.rs: identify holds the band, measures, runs each fitting row as a child job for its dwell, publishes candidate events, leaves the proved decoder running. choose climbs the proof ladder (classify, a trial of the rows that could prove the signal, then more of the capture) under the choice policy and ends with a verdict. watch runs fft → detect over a band and identifies or chooses each new signal (on_signal), keeping the decoder in the capture or on a free source; with modes it decodes every channel of a span; attach adds transcribe or a rider; sink appends sink stages to the decoders it keeps."),
 dict(title="Sets, plans, logs, themes", note=13, body="sets.rs: named sets (sets/*.json: airband, airband_vhf, airband_vhf_and_sos, ais, pagers_au; then --sets-dir, read again when its files change) start jobs and plans by radio role in one set_start. plans.rs: channel plans (uhf_cb_au, acars_vhf, ais_vhf) naming channels, carrying their FM deviation and feeding the adjacent-channel guard. themes/: the theme registry (built-in folders under themes/, then --themes-dir; ready or broken; a theme's style.css wrapped and scoped), themes_list. host.rs: the host's CPU and picture-pipeline trials (host). node/jsonlog.rs: ops.log, transcripts.log, events.log. operating_guide.rs (crate zeta): OPERATING.md generated from the schema plus docs/agents/field-craft.md, served at /operating-guide."),
]

dsp = dict(title="zeta-dsp: in-process stages", body="channel (fine filter, wide_hz for the guard), pfb bank, resample (rational, snapping), fft (CPU; GPU via wgpu behind feature gpu, shaders/; notch_hz/edge_mask mark rows masked), measure (layer 1: occupied band, SNR, burst gating with duty/bursts/burst_ms/period_ms, OOK chip rate from run lengths, cyclostationary symbol rate, FSK/PSK order and tone spacing, the label), nbfm/wfm/am/ssb demod to 48 kHz audio (wfm with stereo), squelch and adjacent-channel guard, the in-process decoders: afsk + ax25 → aprs_decode, pocsag, rds, acars (MSK), ais, m17_decode, p25_decode and dmr_decode (4FSK; call events; speech through a vocoder program), video_fm_demod → composite_decode (analog video: sync and line lock, luma fields), detect (runs of unmasked bins over the row median that persist), mix (sums audio jobs for listening), burst_capture, the layer-4 chain: capture_in (replays a capture set, paced) → channel/resample → fsk/psk/ook demod → clock_recover → slicer → correlate (sync hits) → bit_view (run lengths, frame period, sync and CRC candidates) → frame_decode → frame_parse (Modbus RTU, DNP3, IEC 101/104), denoise (RNNoise via nnnoiseless), vad, catalogue scoring, the band cutter for trial slices, synth/fixtures (fsk/psk/ook families, sonde and pager frames, impairments for modes check).")
ext = dict(title="zeta-ext: external decoder programs", note=(4, 18), body="external_decode runs a row's or a handler's program with IQ or demodulated audio (stdin or a fifo under --run-dir) and parses json_lines, sbs, nmea, kiss, text or multimon into events, mapped onto the row's fields; a second output gives packets (a pcap stream, dump1090's Beast) or a transport stream. adsb_decode (dump1090). av_decode plays one service of a multiplex through ffmpeg (pipelines in handlers/ffmpeg.json, chosen by trial: av_trial, av_probe). acma.rs, mcp_client.rs: the register provider. sink_sondehub. Handler report at startup.")
plug = dict(title="zeta-plugin", body="Stdio plugin protocol 1 and 2 (hello, run, typed frames; 2 adds video). --plugin KIND=PATH registers a stage kind probed at startup; cleared environment. The Python SDK implements it.")
children = dict(title="Child processes (spawned by the node, cleared env, stdio)", tag="OUTSIDE PROCESS", body="dump1090 · rs41mod / dfm09mod / m20mod · multimon-ng · dumpvdl2 · dumphfdl · dvbt-rx · onair-rx · c2dec and zeta-mbe (vocoders) · ffmpeg · the operator's --plugin programs (any language; sdk/python). Each in a process group of its own. A crashed program fails its job with a reason naming it; a missing one leaves its row or handler unavailable.")
speech = dict(title="zeta-speech", note=6, body="transcribe stage; backends SocketBackend (local-voice protocol on a Unix socket), NodeBackend (another node's POST /stt) and UrlBackend (a Whisper server over HTTP, multipart); 16 kHz WAV; 4 slots, 30 s busy drop; attached chain stream_in → denoise → vad → transcribe.")
feeds = dict(title="Feeds out", note=20, body="sink_sondehub (zeta-ext): batches positioned sonde events into a PUT every batch_ms; sent/failed/last_error in job_context. A watch's sink: {kind, params} appends a sink stage to each decoder it keeps. The only sink stage today.")
daemon = dict(title="Speech daemon", body="local-voice (or any daemon speaking its protocol) at $XDG_RUNTIME_DIR/voiced.sock: file:<wav> answered ok:<text>; languages answered ok:en,de,... Runs on the node's host (a Unix socket), on its GPU when it has one.")
sondehub = dict(title="SondeHub", body="api.v2.sondehub.org/sondes/telemetry: PUT every batch_ms with the operator's callsign and position. Nothing uploads without them.")

sources = [
 dict(title="zeta-source-file", body="SigMF recording as a source; with tune_min/max it plays as a tunable radio (test and demo aid). Fixtures for the test suite."),
 dict(title="zeta-source-soapy", note=12, body="SoapySDR devices via zeta-source-soapy-driver (cfg soapy) in a zeta soapy-worker child (zeta-source-worker) the node respawns: a crash or unplug faults the source, never the node. IQ crosses a shared-memory ring (cf32 or sc16; else the pipe). The rate ladder and each sample depth are probed and cached; the narrowest lossless depth runs. source_set_input switches the receive channel and antenna live. Args: gain=, antenna=, channel=, bits=, settle_ms=, usable=."),
 dict(title="zeta-source-kiwi", note=9, body="KiwiSDR over websocket: 0-30 MHz, 12 kHz per connection, password from env; too_busy fault when the slots are full. Its waterfall socket sweeps a span for a scan (wf.rs); its position is read from the receiver."),
 dict(title="zeta-source-node", note=7, body="Another ZetaSDR node's source: each tune holds a passthrough job there and reads ws ?format=binary; 250 kHz cap unless widened; faults when the remote goes away."),
 dict(title="zeta-source-vrt", body="VITA 49.2 packets on UDP, one sender: its context packet sets frequency and rate; a job outside it fails unsupported."),
 dict(title="zeta-vrt", body="VRT packet codec (context, data) and the typed envelope for non-IQ frames; used by the ws binary stream and the vrt source."),
]
hosts = dict(title="Decoder and speech hosts", body="dump1090, sonde-decoders (rs1729), multimon-ng, dumpvdl2, dumphfdl, codec2 (c2dec), zeta-mbe (built by tools/install-vocoders.sh), dvbt-rx, onair-rx, ffmpeg: installed by the operator from the row's or handler's install pointer, never fetched or shipped by zeta.")
radios = [
 dict(title="SigMF files on disk", body="recordings for --source-file; the burst store's captures replay through capture_in and capture_decode"),
 dict(title="HackRF, B210, LimeSDR", body="SoapySDR devices: libsoapysdr + the device's driver module"),
 dict(title="KiwiSDR receivers", body="public or private HF receivers, site-dependent"),
 dict(title="Remote ZetaSDR node", body="a Pi 5 at the antenna (deploy/pi), or a radio on another host"),
 dict(title="VRT sender", body="any VITA 49.2 UDP streamer on the LAN"),
 dict(title="(codec only)", body="no device of its own"),
]
planned_a = [
 dict(planned=True, note=21, title="More modes as rows", body="Rows, decoders and handler programs, no new machinery. The next digital voice rows (D-STAR, NXDN, System Fusion, dPMR, P25 phase 2); the DVB-T service list, picture and sound through dvbt-rx (today a service needs a handler that gives the transport stream); satellite decoders run as external programs (SatDump, SatNOGS); a pulse-width row for fixed-code OOK remotes. ROADMAP funding track: FT8/FT4, WSPR, CW, satellite AX.25."),
 dict(planned=True, note=9, title="Scan and detect on hardware", body="Capture and sources, zeta-dsp detect. A per-device spur list that the scan and the band watch mask, and a tone-pair criterion for a narrow FSK sonde; keeping a lone job's capture centre off its channel (the lease manager must know the capture's least width first); the HackRF's read timeouts at low sample rates."),
 dict(planned=True, note=20, title="Feeds and sinks", body="Sink stage kinds for the standard feeds (APRS-IS, SBS/Beast, AIS NMEA, PSK Reporter, WSPRnet, KISS TNC), so results leave the node the way other tools expect. The generic sink on the watch is built; sink_sondehub is the only stage to put on it."),
 dict(planned=True, note=22, title="Sources and station", body="source_attach and source_detach on a running node, the set of sources persisted beside the jobs (today sources are flags, repeated on every start). A GPS fix from the B210 as the node's station, and the B210 disciplined to its GPS module. ROADMAP funding track: several VRT streams from one sender as channels of one source, for an FPGA channeliser."),
]
planned_b = [
 dict(planned=True, note=22, title="Time and trunking", body="True block timestamps for the UTC-slotted modes (FT8/FT4, WSPR) and TETRA. A trunking follower (P25, DMR Tier III, MPT1327) that starts voice jobs from control-channel events inside the capture, on the watch's known-channels seam."),
 dict(planned=True, note=17, title="Web UI", body="Per-footprint layouts in theme.json (a phone, a wall display); a lane budget for ribbons from the pixel height between bands; a resizable side column and bottom pane; the deferred minors of plans 24 and 26."),
 dict(planned=True, note=22, title="Layer 3 and the agent", body="ROADMAP funding tracks: a classifier in the empty layer-3 slot, trained on IQ labelled by CRC-proven decodes; an agent evaluation suite of replayable requests with scored outcomes. In hand: guide text for each new mode, leading the operator with the map and the one-line summary."),
]

# ---- measure ---------------------------------------------------------------
xs1, bw1 = cols(5, 16)
h1 = rowh(clients + [llm], bw1); h1 = max(h1, need_h(llm["title"], llm["body"], OW))
Y1 = 84; H1 = h1 + 2 * PAD

ws_w = (CX1 - CX0) * 0.74; cl_x = CX0 + ws_w + 16; cl_w = CX1 - cl_x
h2 = max(need_h(ws["title"], ws["body"], ws_w), need_h(client["title"], client["body"], cl_w), need_h(peers["title"], peers["body"], OW))
Y2 = Y1 + H1 + GAPY; H2 = h2 + 2 * PAD

xa, cw4 = cols(4, 16, CX0 + 12, CX1 - 12)
xc, cw5 = cols(5, 11, CX0 + 12, CX1 - 12)
ha = rowh(core_a, cw4); hb = rowh(core_b, cw4); hc = rowh(core_c, cw5)
Y3 = Y2 + H2 + 28
core_top = Y3 + PAD
ra_y = core_top + 30; rb_y = ra_y + ha + GAPY; rc_y = rb_y + hb + GAPY
core_h = (rc_y + hc + 12) - core_top
H3 = core_h + 2 * PAD

Y4 = Y3 + H3 + 28
s_y = Y4 + PAD
dsp_w = 430; ext_x = CX0 + dsp_w + 16; ext_w = 290; plug_x = ext_x + ext_w + 14; plug_w = 160
right_x = plug_x + plug_w + 16; right_w = CX1 - right_x
h_ext = max(need_h(ext["title"], ext["body"], ext_w), need_h(plug["title"], plug["body"], plug_w))
h_child = need_h(children["title"], children["body"], plug_x + plug_w - ext_x)
h_speech = max(need_h(speech["title"], speech["body"], right_w), need_h(daemon["title"], daemon["body"], OW))
h_feeds = max(need_h(feeds["title"], feeds["body"], right_w), need_h(sondehub["title"], sondehub["body"], OW))
h_dsp = need_h(dsp["title"], dsp["body"], dsp_w)
col_mid = h_ext + 16 + h_child
col_right = h_speech + GAPY + h_feeds
h4 = max(h_dsp, col_mid, col_right)
H4 = h4 + 2 * PAD

Y5 = Y4 + H4 + 28
xs5, sw = cols(6, 16)
h5 = max(rowh(sources, sw), need_h(hosts["title"], hosts["body"], OW)); s5y = Y5 + PAD; H5 = h5 + 2 * PAD
Y6 = Y5 + H5 + GAPY
h6 = rowh(radios, sw); r6y = Y6 + PAD; H6 = h6 + 2 * PAD
Y7 = Y6 + H6 + 18
xp, pw = cols(4, 14, CX0, OX1)
hp1 = rowh(planned_a, pw); hp2 = rowh(planned_b, pw)
p_y = Y7 + 30; p2_y = p_y + hp1 + 12
H7 = (p2_y + hp2 + PAD) - Y7

# ---- draw: bands first -----------------------------------------------------
band(Y1, H1, "CLIENTS"); band(Y2, H2, "TRANSPORTS"); band(Y3, H3, "CORE NODE"); band(Y4, H4, "STAGES")
band(Y5, H5, "SOURCES"); band(Y6, H6, "RADIOS, FILES"); band(Y7, H7, "PLANNED")
emit(f'<rect x="{OX0}" y="{Y1}" width="{OX1-OX0}" height="{Y5+H5-Y1}" rx="8" fill="none" stroke="currentColor" stroke-width="1" stroke-dasharray="2 4" opacity="0.6"/>')
label(OX0 + 10, Y1 - 6, "OUTSIDE THE NODE: services it talks to", size=10.5, bold=True, op=0.75)

# clients
draw_row(Y1 + PAD, clients, xs1, bw1, h1)
box(OX, Y1 + PAD, OW, h1, llm["title"], llm["body"])
for i, lab in enumerate(client_labels):
    x = xs1[i] + bw1 / 2
    arrow(x, Y1 + PAD + h1, x, Y2 + PAD, lab, lx=x + 6, ly=Y2 + 6, anchor="start")
ay = Y1 + PAD + 40
arrow(xs1[4] + bw1, ay, OX, ay, "chat + tool calls", lx=(xs1[4] + bw1 + OX) / 2, ly=ay - 6)

# transports
box(CX0, Y2 + PAD, ws_w, h2, ws["title"], ws["body"], note=ws["note"])
box(cl_x, Y2 + PAD, cl_w, h2, client["title"], client["body"])
box(OX, Y2 + PAD, OW, h2, peers["title"], peers["body"], note=peers["note"])
ay = Y2 + PAD + 40
arrow(CX1, ay, OX, ay, "HTTP + ws, both ways", lx=(CX1 + OX) / 2, ly=ay - 6, both=True)

# core
emit(f'<rect x="{CX0}" y="{core_top}" width="{CX1-CX0}" height="{core_h}" rx="8" fill="none" stroke="currentColor" stroke-width="1.6"/>')
emit(f'<text x="{CX0+10}" y="{core_top+19}" font-size="13" font-weight="800">zeta-core: the node (one process, one state dir: jobs, captures, pins, gain, ops.log, transcripts.log)</text>')
label(CX1 - 10, core_top + 19, "every transport ends in Node::apply(op)", size=10.5, anchor="end")
mid = CX0 + 450
arrow(mid, Y2 + PAD + h2, mid, core_top, "Node::apply(op); results back; frames out on streams", lx=mid + 8, ly=Y3 + 4, anchor="start")
draw_row(ra_y, core_a, xa, cw4, ha); draw_row(rb_y, core_b, xa, cw4, hb); draw_row(rc_y, core_c, xc, cw5, hc)

# stages
arrow(mid, core_top + core_h, mid, s_y, "a job launches its graph; stages read and write typed streams", lx=mid + 8, ly=Y4 + 4, anchor="start")
box(CX0, s_y, dsp_w, h4, dsp["title"], dsp["body"])
box(ext_x, s_y, ext_w, h_ext, ext["title"], ext["body"], note=ext["note"])
box(plug_x, s_y, plug_w, h_ext, plug["title"], plug["body"])
box(ext_x, s_y + h_ext + 16, plug_x + plug_w - ext_x, h_child, children["title"], children["body"], tag=children["tag"])
arrow(ext_x + ext_w / 2, s_y + h_ext, ext_x + ext_w / 2, s_y + h_ext + 16, None)
arrow(plug_x + plug_w / 2, s_y + h_ext, plug_x + plug_w / 2, s_y + h_ext + 16, None)
box(right_x, s_y, right_w, h_speech, speech["title"], speech["body"], note=speech["note"])
box(OX, s_y, OW, h_speech, daemon["title"], daemon["body"])
ay = s_y + 40
arrow(CX1, ay, OX, ay, "wav in, text out", lx=(CX1 + OX) / 2, ly=ay - 6)
f_y = s_y + h_speech + GAPY
box(right_x, f_y, right_w, h_feeds, feeds["title"], feeds["body"], note=feeds["note"])
box(OX, f_y, OW, h_feeds, sondehub["title"], sondehub["body"])
ay = f_y + 40
arrow(CX1, ay, OX, ay, "HTTPS PUT", lx=(CX1 + OX) / 2, ly=ay - 6)

# sources
arrow(mid, s5y, mid, s_y + h4, "IQ blocks into the ring and the bank (Port push side); tune and lease the other way", lx=mid + 8, ly=Y5 + 4, anchor="start")
draw_row(s5y, sources, xs5, sw, h5)
box(OX, s5y, OW, h5, hosts["title"], hosts["body"])
draw_row(r6y, radios, xs5, sw, h6)
for i in range(5):
    x = xs5[i] + sw / 2
    arrow(x, r6y, x, s5y + h5, None)

# planned
emit(f'<text x="{CX0}" y="{Y7+18}" font-size="12" font-weight="800" font-style="italic" fill="{AMBER}">Pencilled in: where each open piece lands (gists from TODO.md, the Now list and funding tracks of ROADMAP.md)</text>')
draw_row(p_y, planned_a, xp, pw, hp1); draw_row(p2_y, planned_b, xp, pw, hp2)

p2_h = hp2
H = p2_y + p2_h + 20

svg = [f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {W} {H}" width="{W}" height="{H}" role="img" aria-label="ZetaSDR architecture: clients over transports over one core node that runs jobs as graphs of stages fed by sources, with external services beside it and planned work pencilled in." font-family="{FONT}" fill="currentColor" style="color:#1b1f24">',
       '<defs>',
       '<marker id="arrow" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="7" markerHeight="7" orient="auto-start-reverse"><path d="M 0 0 L 10 5 L 0 10 z" fill="currentColor"/></marker>',
       '<marker id="arrow-start" viewBox="0 0 10 10" refX="1" refY="5" markerWidth="7" markerHeight="7" orient="auto-start-reverse"><path d="M 10 0 L 0 5 L 10 10 z" fill="currentColor"/></marker>',
       '</defs>',
       f'<rect x="0" y="0" width="{W}" height="{H}" fill="#fbfbf9"/>'] + parts + ['</svg>']
svg_text = "\n".join(svg)
(HERE / "zetasdr-architecture.svg").write_text(svg_text)

# --- the page ----------------------------------------------------------------
PLANNED_NOTES = {20, 21, 22}
NOTES = [
 (1, "One operation set, every transport", "The CLI, the JSON over HTTP, the MCP tools and the in-process agent all end in Node::apply with the same operations; the CLI form and the JSON form are the same call. Every applied op is appended to ops.log with its caller's transport and published on the node's own ops stream, so the page's transcript pane shows what the agent did. OPERATING.md, generated from the schema and the field craft, lists every operation, stage kind and mode row; a node serves it at /operating-guide and gives it to its own model and its MCP clients. While zeta serve runs it owns the state directory through serve.lock, and mutating one-shot commands are refused."),
 (2, "Leases, not locks", "A source holds one tuning. Decoders, identify and watch hold rigid leases; the page's spectrum job is elastic and follows every retune; a pin is a rigid holder with no job. A request that does not fit is a conflict that names the holders; replace stops the named holders and tunes under the source's gate in one step. job_retune moves a running job's lease under the same gate: inside the capture it is granted without a tune; outside it the source is tuned, or the request is a conflict and the job is left as it was. A stepped scan is secondary: its time-shared lease gives way to any rigid job or pin, the scan waits and takes the source back by itself. A job a running controller started is refused to outside hands, the refusal naming its owner."),
 (3, "A wide capture is shared, not copied", "At 2 Msps and up one polyphase filter bank per source splits the capture into coarse bins; a channel that fits a bin reads that bin, so the channels of a plan on one capture each run a fine filter at the bin's rate instead of a full-rate one. A channel wider than a bin, or on a capture under 2 Msps, takes the direct path with the same graph and provenance."),
 (4, "A decoder is a row, and a mode may have several handlers", "Modes are table rows: modes/*.json built in, the operator's --modes-dir after. A graph row reuses in-process stages (APRS, POCSAG, RDS, ACARS, AIS, M17, P25, DMR, analog video); a program row runs an external decoder through external_decode (dump1090, the rs1729 sonde decoders, multimon-ng, dumpvdl2, dumphfdl, dvbt-rx) with IQ or demodulated audio and a declared parser. A handler file (handlers/*.json, the operator's --handlers-dir) adds a program to each mode it lists; the handler policy picks one, and job_start may name one, or start a sibling beside a running job to compare two decoders on one signal. Some rows (Zigbee, Bluetooth LE, LoRaWAN, Wi-Fi, TETRA and LTE among them) have no decoder of their own and run only through OnAir's handler, by way of onair-rx, a separate GPL wrapper the operator installs. A broken row or handler file never stops the node. Each row carries its identify rule, summary template and a test for zeta modes check."),
 (5, "The identification ladder and the choice", "measure is layer 1 (occupied band, SNR, burst, symbol-rate line, a coarse label). classify is the quick layer 2: it scores every decoder row against the layer-1 record, tries the best five as decode-to-identify (a CRC-clean frame is the proof) and scores the catalogue and the accepted signatures; its answer carries choice, the job the node would start, with its evidence and a runner-up. choose is the job that climbs the ladder (classify, a trial of the rows that could prove the signal, then more of the capture), bounded by the choice policy: a trial budget, a confidence stop, whether a trial may widen a held capture. identify is the thorough form on a rigid lease: each fitting row run as a child job for its dwell. watch automates either over a band. Layer 3, a learned classifier, is an empty slot by design. Nothing matching is reported as unknown with the measured features, never guessed."),
 (6, "Attached jobs", "An attached job reads a running job's output stream, never the radio, and holds no lease. transcribe attaches to a job that emits audio; its chain is stream_in, denoise (RNNoise), vad, transcribe, and the speech work happens in an external daemon, on a Whisper server or on another node's /stt. packets writes a decoder's frames to a pcapng that Wireshark opens. service plays one programme of a digital television multiplex (note 18). A decoder row may ride with a demodulator (rds_decode with wfm_demod). An attached job follows its input through a job_retune or a graph_put restart, relaunched under its own id, and ends when the input stops or fails for its own reason."),
 (7, "Federation", "A node is a source for another node: each tune holds a passthrough job on the remote, whose source list shows who is using the radio, and IQ ships as VRT over the websocket's binary mode, narrowband by default. The same HTTP API forwards speech (--stt-node) and is what --node drives. It is not crash protection: one node owns its local radios directly, each driver in a worker child (note 12)."),
 (8, "Health and faults", "A source's fault (device lost, worker died, Kiwi too_busy, remote gone) fails its jobs with the fault as the reason. A SoapySDR device that comes back gets its input, pin and gain restored and the jobs that failed with that fault relaunched under their own ids. source_list reports each source's delivered rate, overflows, timeouts and restarts, the worker's transport, and the ring's held seconds and gaps; /health reports live stage tasks so a leak is visible. Every event of every job on a source is appended to events.log."),
 (9, "Scans: stepped, or swept by the source", "scan steps a source across a span wider than one capture at the radio's pace: each step is the whole capture advancing by its usable part, a short dwell of settled samples, the FFT of one step running while the next tune happens. Alternate sweeps shift the grid down a quarter step, so a step's centre notch and edges in one sweep fall clear of the mask in the next; a row's masked ranges are no data, not low power. A source that sweeps for itself (a KiwiSDR's waterfall) is swept by the source: the scan takes no lease and no IQ, and a demodulator on the same source keeps playing. The look (dwell_ms, average, bits) changes on a running scan by graph put on its fft node."),
 (10, "Fit first, drag to refine", "A demodulator started from a box is fitted first: a measure of the box, then the job the choice names, at the measured centre with the occupied width scaled and floored by the row's width rule. That is the operator's standing rule: no channel-grid assumptions. A running job's outline is dragged and retuned on release through job_retune: the lease moves under the source's gate and the job is relaunched under its id. The box menu's first entry is the node's choice for the box, a choose over its span; its Decode entries name the rows, greyed with a row's reason when nothing can run it."),
 (11, "Layer 4: bits, frames, signatures", "The vetted blocks an agent chains from a capture to bits: capture_in, resample, fsk/psk/ook demods, clock_recover, slicer, correlate and bit_view, started in one call by bits_start from the capture's features (it refuses rather than guesses a rate), or as any graph with no radio by graph_start; the Bits pane shows the hypotheses. frame_decode checks a framing and frame_parse reads the clear serial protocols (Modbus RTU, DNP3, IEC 101/104). The node proposes a signature from what such a session measured (confidence 0.3 for features only, 0.6 with a framing, 0.9 with a CRC that checks on at least 5 frames); the operator accepts, rejects, retracts or deletes it, and an accepted one labels the next encounter in layer 2. Through the agent those decisions need the run's allowance. Recovering the content of third-party links is not planned (ROADMAP.md)."),
 (12, "The Soapy worker and its transport", "A driver crash ends the process that loads it, so the driver runs in a zeta soapy-worker child the node spawns (crate zeta-source-worker). A crash or a pulled cable faults the source and fails its jobs with the fault; the node lives on, respawns the worker and, when the device is back, restores the input, the pin and the gain and relaunches the jobs that failed. IQ crosses from the worker through a shared-memory ring the node creates per spawn, since the pipe cannot carry tens of megasamples a second. At a first start the source probes its rate ladder and each sample depth its link carries; the measured ceiling governs tunes (a band past it is refused as insufficient bandwidth), is cached for the next start, and source_measure takes it again. source_set_input switches the receive channel and antenna port while the node runs, with no lease and no job restart. --soapy-in-process opens the device in the node, for diagnosis only."),
 (13, "Sets and plans: requests too big for one call", "plan_start starts a kind on every channel of a plan, with an optional attach, under one lease decision. set_start starts a named set: a file of job_start and plan_start members by radio role (sets/*.json, the operator's --sets-dir, read again when its files change), each role mapped to a source or, left null, to a free one, the preferred sources first. jobs_stop stops everything matching a source, kind or plan in one call, and set_stop a set's jobs. A watch with modes decodes every channel of a band."),
 (14, "The register answer", "With --knowledge-acma the ACMA licence register, a separate MCP service, is a knowledge provider. Its queries are data rows (registers/acma/, the operator's --registers-dir), checked by zeta registers check; only numbers and register ids are ever substituted into them. For a band the node assembles one answer: the band plan segments, the licensed candidates with their geometry and the level expected from their EIRP under a propagation estimate, and the register's data date. origin_lookup scores the transmitters a signal may come from, seen from the source's vantage, and register_site lists every channel at one site. The emission the register expects can outweigh a contradicted layer-1 label in the choice."),
 (15, "The mix", "With many channels running, a transmission is over before anyone finds its row. mix_start runs one job that sums the audio of every other job with an audio output on the named sources and publishes who is talking as active events, which light rows and outlines. It takes no lease and tunes nothing: its record's source is node. A mute matches any job on that source centred within 1 kHz, so it outlives the job. Transcription stays per demodulator."),
 (16, "Subjects and the map", "A decoder's events are about things: a mode row names the event field identifying its subject (an aircraft's icao, a sonde's id, an APRS src), the table columns and units, and how the waterfall shows it. The page merges each subject's events into one state: a row on the Subjects tab and a marker with a track on the Map tab, which also shows the register's origins for a signal. No per-protocol code on the page."),
 (17, "Themes as folders", "A theme is a folder (theme.json, an optional style.css, its fonts and images), built in under themes/ or the operator's --themes-dir, read like mode rows: ready or broken, a broken one never stopping the node and never displacing the built-in it meant to replace. The node wraps and scopes style.css and serves a ready theme's files under /ui/themes/<id>/ without the bearer. Built in: console (the default), plain, cyberpunk, terminal, psytrance and vibecoder. docs/themes.md holds the format."),
 (18, "Pictures", "Analog video is a graph row: channel, video_fm_demod, composite_decode (wide FM, sync and line lock, luma only), sent to the page as PNG frames in a smooth, sharp or thumb profile. dvbt_decode reads a DVB-T multiplex's signalling through dvbt-rx. On a dvbt_decode whose handler gives the transport stream (OnAir's), job_attach of service plays one programme: ts_service cuts it out and av_decode runs the operator's ffmpeg, the picture as JPEG or fragmented MP4 from a pipeline row of handlers/ffmpeg.json chosen by trial on the host's devices (the host op reports the trials), the sound in a process of its own."),
 (19, "The agent's allowance and its radio", "The agent calls the same operations as every client. A run refuses stops, a non-empty replace, capture and packet deletes and signature decisions unless it carries the allowance (not_allowed goes back to the model; the words are the operator's). The radio a request works on when it names none follows a selection policy: focus by default (the page's shown radio, else stop and ask), focus-fallback, free-first or ask, with a preference list; every radio-taking call is checked against it. A set_start is completed with the set's own roles and prefer. One model turn has a token budget (--llm-max-tokens, 4096 by default); a tool call cut off at it ends the run saying so."),
 (20, "Feeds out (planned)", "sink_sondehub is the only sink stage, and a watch's sink field already appends any sink stage to the decoders it keeps. Open: sink kinds for the standard feeds (APRS-IS, SBS/Beast, AIS NMEA, PSK Reporter, WSPRnet, KISS TNC)."),
 (21, "More modes (planned)", "Each new mode is a row plus a decoder or a handler program. Open in TODO.md and ROADMAP.md: the next digital voice rows (D-STAR, NXDN, System Fusion, dPMR, P25 phase 2), the DVB-T service list, picture and sound through dvbt-rx, satellite decoders run as external programs (SatDump, SatNOGS) and, as a funding track, FT8/FT4, WSPR, CW and satellite AX.25."),
 (22, "What would still change the architecture (planned)", "Attaching and detaching a radio on a running node, with the sources persisted; a GPS fix as the station; true block timestamps for the UTC-slotted modes and TETRA; a trunking follower that starts voice jobs from control-channel events. ROADMAP.md's funding tracks add a multi-stream VRT source for an FPGA channeliser, a classifier in the layer-3 slot and an agent evaluation suite."),
]

notes_html = "\n".join(
    f'<li value="{n}"{" class=\"planned\"" if n in PLANNED_NOTES else ""}><b>{esc(t)}.</b> {esc(b)}</li>' for n, t, b in sorted(NOTES))

page = f"""<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>ZetaSDR architecture</title>
<style>
:root {{ color-scheme: light dark; --fg: #1b1f24; --bg: #fbfbf9; --muted: #5a6270; --amber: {AMBER}; }}
@media (prefers-color-scheme: dark) {{ :root {{ --fg: #e6e8ec; --bg: #14171c; --muted: #9aa3b2; }} }}
html, body {{ margin: 0; background: var(--bg); color: var(--fg); font-family: {FONT}; line-height: 1.45; }}
main {{ max-width: 1680px; margin: 0 auto; padding: 20px 20px 48px; }}
h1 {{ font-size: 22px; margin: 0 0 4px; }}
p.lede {{ margin: 0 0 14px; color: var(--muted); font-size: 14px; }}
figure {{ margin: 0; }}
figure svg {{ max-width: 100%; height: auto; display: block; border: 1px solid color-mix(in srgb, var(--fg) 15%, transparent); border-radius: 8px; color: #1b1f24; }}
figcaption {{ font-size: 13px; color: var(--muted); margin: 8px 0 0; }}
details {{ margin: 6px 0 14px; font-size: 13px; color: var(--muted); }}
h2 {{ font-size: 16px; margin: 26px 0 8px; }}
ol.notes {{ padding-left: 26px; font-size: 14px; max-width: 1100px; }}
ol.notes li {{ margin: 0 0 10px; }}
ol.notes li.planned b {{ color: var(--amber); }}
code {{ font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace; font-size: 0.92em; }}
.row {{ display: flex; gap: 14px; flex-wrap: wrap; align-items: center; font-size: 13px; color: var(--muted); margin: 0 0 10px; }}
.sw {{ display: inline-block; width: 22px; height: 11px; border-radius: 3px; vertical-align: middle; margin-right: 6px; border: 1.3px solid var(--fg); background: color-mix(in srgb, var(--fg) 7%, transparent); }}
.sw.planned {{ border: 1.6px dashed var(--amber); background: transparent; }}
</style>
</head>
<body>
<main>
<h1>ZetaSDR architecture</h1>
<p class="lede">As it stands on {AS_OF}, with the planned work pencilled in. One Rust workspace of 18 crates, plus the Soapy driver crate built on its own; the diagram groups them by the layer they belong to. For the short version, how the radios, the LLM, the ACMA register and the speech daemon plug in and which of them may live on another host, see the <a href="mudmap.html">mudmap</a>. Generated by <code>docs/architecture/gen.py</code>; the same picture is in <code>docs/architecture/zetasdr-architecture.svg</code>.</p>
<div class="row"><span><span class="sw"></span>{SHIPPED}</span><span><span class="sw planned"></span>{PLANNED}</span><span>numbered discs point at the notes below</span></div>
<figure>
{svg_text.replace('style="color:#1b1f24"', '')}
<figcaption>Clients call one operation set over one transport layer; the core node turns operations into leased jobs that run graphs of stages over IQ pushed in by the sources; services outside the process sit to the right. Amber dashed boxes are not built yet.</figcaption>
</figure>

<h2>Notes</h2>
<ol class="notes">
{notes_html}
</ol>

<h2>Reading it</h2>
<ol class="notes">
<li value="1"><b>A request top to bottom.</b> <code>zeta job start --kind rs41_decode ...</code> becomes a <code>job_start</code> op (CLI or JSON, same thing), crosses the transport, and in the node asks the lease manager for the band on the source. Granted, the job runtime expands the row's graph (<code>channel → nbfm_demod → external_decode</code>), the channel stage pulls IQ from the shared bank or the direct path, the external stage spawns <code>rs41mod</code> and parses its lines into events that carry <code>position</code> and <code>t_ns</code>, and those events go out as frames on a stream the page, the CLI tail, the agent and the SondeHub sink all read the same way.</li>
<li value="2"><b>What is deliberately absent.</b> No transmit path anywhere. No decoder guesses: a protocol is labelled only on a CRC-clean frame, and <em>unknown</em> is a first-class answer with measured features. No uploads without an operator's callsign and position. Nothing is fetched or built by the node: handlers, vocoders and speech models are the operator's to install.</li>
<li value="3"><b>Where the amber lands.</b> Most open work is rows, handler programs and sink stages, not new machinery: the mode registry, the handler files and the watch's sink were built so that a new decoder or feed is a table entry. The pieces that would still change the architecture are sources attached and detached on a running node, true block timestamps, a trunking follower and the funding tracks of ROADMAP.md (a multi-stream VRT source, a layer-3 classifier, an agent evaluation suite). What earlier versions of this map pencilled in has landed: frames and signatures, the second decoder wave, digital voice, the generic sink on the watch, <code>--run-dir</code> and the public releases 0.1.0 and 0.2.0.</li>
</ol>
</main>
</body>
</html>
"""
(HERE / "index.html").write_text(page)
print("wrote", HERE / "zetasdr-architecture.svg", "and", HERE / "index.html", "height", H)
