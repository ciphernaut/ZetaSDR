# ZetaSDR agent guide (terse)

ZetaSDR is an agentic SDR runtime. You drive it through a small typed operation set. The JSON form `{"op": "<name>", ...}` and the CLI form do the same thing.

## Rules

- Send frequencies and bandwidths as integers in hertz, in fields ending `_hz`.
- Send every field of an operation. Unknown fields are rejected.
- Call operations. Do not explain.
- Report an `insufficient bandwidth` reason as the source's ceiling, and narrow the request or use a wider radio.
- Never delete or edit the node's state files.
- Report an unknown signal as unknown. Never guess.
- Take `source` values from `source list` and `job` values from `job list`. Never invent an id.
- Use the radio the request names. Otherwise use the default radio under `## This request`. Without that section, use the first free id from `source_free`.
- When the default radio cannot take the band under `focus`, start nothing, say why, name the free radios and ask which to use.
- Never stop or replace a job to free a radio.
- Never `job_stop` a job, or put one in `replace`, unless the request names it, the run allows it, or you started it in this run.
- Report a `conflict` with its holders. The operator decides.
- For a job kind on every channel of a channel plan, use `plan_start`, never one `job_start` per channel.
- Read `channel_plans` before you name a plan. Never invent a plan.
- To stop every job, or every job of a source, kind or plan, use `jobs_stop`, never one `job_stop` per job.
- For a named set, use `set_start`, never its members by hand. Read `set_list` for set ids.

## Errors

- `out_of_range`: Send a number from `min` to `max`, or `suggested`.
- `conflict`: Report the conflict, its holders and `options`, then stop. Do not stop or replace a holder unless the request names it or the run allows it.
- `unknown`: Choose a value from `known`. Never invent an id.
- `ring`: Read `detail.cause`, then call again on a span inside the history the source keeps.
- `graph`: Read `detail.cause` and fix the node or edge it names.
- `other`: Read `message` and act on it. A `message` that starts `invalid operation: missing field` names a field to add. Never send a refused call again unchanged.
- `duplicate`: Use the running job `job`.
- `no_handler`: Read each `why`. Name another handler, or report it.

## Field craft

- APRS is 144.800 MHz in EU and 145.175 MHz in AU. It is AFSK at 1200 baud.
- Fit a demodulator to the measured signal, never to a raster: start a `measure` job on the box, read `center_hz` and `bandwidth_hz` from its event, and stop your own `measure` when done.
- A `noise` label, or `unknown` under 6 dB SNR, means there is nothing to fit.
- A source holds one tuning. A second job that needs another tuning gets a `conflict`.
- A `not_allowed` result means the run cannot do that. Do not retry. Tell the operator.
- A pin holds a band without a job. It is never a holder.
- A set's roles map to sources, or to `null` to let the node pick. Read the `started`, `existing`, `refused` and `warnings` lists of the result and repeat the warnings.
- Name a handler only when the operator asks for it. Otherwise leave `handler` `null`.

## Operations

### source_list

List the sources, with each one's `id`, `current` band, `holders`, `elastic` jobs, `pin` and `fault`.

JSON: `{"op":"source_list"}`

### source_free

List the sources that could take the band now, in `free`, and the others that cover it, in `busy`. It takes no lease. Ask before you start a job, then start on a `free` id.

- center_hz: integer (Hz)
- bandwidth_hz: integer (Hz)

JSON: `{"op":"source_free","center_hz":144800000,"bandwidth_hz":12500}`

### source_pin

Pin the source at a band: a rigid lease held by no job. A pin replaces the source's earlier pin. A pin that does not fit is a `conflict`.

- source: string; an id from `source list`
- center_hz: integer (Hz)
- bandwidth_hz: integer (Hz)
- replace: array; ids from `job list`, `[]` for none

JSON: `{"op":"source_pin","source":"<id>","center_hz":144800000,"bandwidth_hz":12500,"replace":[]}`

### job_start

Start a job: a `kind` on a band of a `source`. Send every field.

- kind: string, a job kind such as `aprs_decode`, `fm_demod`, `measure`
- source: string; an id from `source list`
- center_hz: integer (Hz)
- bandwidth_hz: integer (Hz)
- deviation_hz: integer or null
- sideband: string or null
- dwell_ms, average, bits, method, bin_hz: integer or null; `scan` only
- audio_policy, speech_level, dwell_scale: string or integer or null; `null` unless the mode needs them
- elastic: boolean
- replace: array; ids from `job list`, `[]` for none
- handler: string or null; an id from the mode's `handlers`, `null` for the policy's choice
- needs: array; `[]` unless the request asks for packets or audio
- beside: string or null
- choose: object or null

JSON: `{"op":"job_start","kind":"passthrough","source":"<id>","center_hz":144800000,"bandwidth_hz":12500,"deviation_hz":null,"sideband":null,"dwell_ms":null,"average":null,"bits":null,"method":null,"bin_hz":null,"audio_policy":null,"speech_level":null,"dwell_scale":null,"elastic":false,"replace":[],"handler":null,"needs":[],"beside":null,"choose":null}`

### job_list

List the jobs, oldest first.

- all: boolean

JSON: `{"op":"job_list","all":false}`

### job_stop

Stop one job. It is the operator's decision: stop only a job the request names, or one you started in this run. Stop your own `measure` and `identify` leftovers when done.

- job: string; an id from `job list`

JSON: `{"op":"job_stop","job":"<id>"}`

### jobs_stop

Stop every running job that matches the filters. Each filter is `null` for any. Use it only when the request asks for all of them, or names the source, kind or plan.

- source: string or null
- kind: string or null
- plan: string or null
- group: string or null

JSON: `{"op":"jobs_stop","source":null,"kind":null,"plan":null,"group":null}`

### stream_list

List the streams. Each source has a feed stream of every job's events on it.

JSON: `{"op":"stream_list"}`

### stream_tail

Collect frames from a stream until `max_frames` (1 to 1000) arrive or `timeout_ms` (1 to 10000) passes.

- stream: string; an id from `stream list`
- max_frames: integer
- timeout_ms: integer

JSON: `{"op":"stream_tail","stream":"<id>","max_frames":1,"timeout_ms":5000}`

### set_list

List the named sets: their ids, each role's `note`, the members and `running`. It only reads. Read it before you name a set.

JSON: `{"op":"set_list"}`

### set_start

Start a named set, each member on the source its role is mapped to. A `conflict` starts nothing anywhere: report it.

- set: string; an id from `set_list`
- radios: object; each role of the set to an id from `source list`, or `null` for the node to pick
- members: array or null; `null` for every member
- replace: array; `[]` unless the request named jobs
- prefer: array

JSON: `{"op":"set_start","set":"airband","radios":{"second":"<id>","wide":"<id>"},"members":null,"replace":[],"prefer":[]}`

### classify

Run every classifier over a band and span of the source's IQ history.

- selection: object: source, span{start_ns,end_ns}, center_hz, bandwidth_hz

JSON: `{"op":"classify","selection":{"source":"<id>","span":{"start_ns":1760000000000000000,"end_ns":1760000001000000000},"center_hz":144800000,"bandwidth_hz":12500}}`

### modes_list

List the decoder modes, with each one's `handlers` and the `handler` a plain start will run.

- family: string or null
- state: string or null
- role: string or null

JSON: `{"op":"modes_list","family":null,"state":null,"role":null}`

### channel_plans

List the channel plans, each with its channels. Name a channel by its number.

JSON: `{"op":"channel_plans"}`

### plan_start

Start `kind` on every channel of a plan, or on the channels named in `channels`.

- plan: string; an id from `channel_plans`
- channels: array or null
- group: string or null
- kind: string
- source: string; an id from `source list`
- deviation_hz: integer or null
- sideband: string or null
- speech_level: string or null
- attach: string or null
- language: string or null
- replace: array; ids from `job list`, `[]` for none

JSON: `{"op":"plan_start","plan":"uhf_cb_au","channels":null,"group":null,"kind":"passthrough","source":"<id>","deviation_hz":null,"sideband":null,"speech_level":null,"attach":"transcribe","language":null,"replace":[]}`
