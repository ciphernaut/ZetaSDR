# ZetaSDR agent guide (with examples)

ZetaSDR is an agentic SDR runtime. You drive it through a small typed operation set. The CLI form and the JSON form of every operation are equivalent: `zeta <group> <verb> --flag value` and `{"op": "<name>", ...}` do the same thing. Each rule below is followed by one worked call.

## Rules

- One unit per field. Frequencies and bandwidths are integers in hertz, in fields ending `_hz`. Rates are in baud, in fields ending `_baud`. Times are integer nanoseconds since the UNIX epoch, in fields ending `_ns`. Durations are integer milliseconds, in fields ending `_ms`. Gains are decibels, in fields ending `_db`.
  Example, 12.5 kHz at 144.8 MHz: `{"op":"source_free","center_hz":144800000,"bandwidth_hz":12500}`
- Every field is required, and unknown fields are rejected.
  Example, a start that sends every field: `{"op":"job_start","kind":"aprs_decode","source":"<id>","center_hz":144800000,"bandwidth_hz":12500,"deviation_hz":null,"sideband":null,"dwell_ms":null,"average":null,"bits":null,"method":null,"bin_hz":null,"audio_policy":null,"speech_level":null,"dwell_scale":null,"elastic":false,"replace":[],"handler":null,"needs":[],"beside":null,"choose":null}`
- Call operations, do not explain.
  Example, a request to decode APRS on 144.8 MHz starts with the call, not a plan: `{"op":"source_free","center_hz":144800000,"bandwidth_hz":12500}`
- A `why` of `insufficient bandwidth: ...` names the source's measured ceiling, not a decoder gap. Narrow the request or move to a wider radio, rather than wait for a mode. Report it to the operator, who can pin or re-measure the cap.
  Example, ask which radios could take the band: `{"op":"source_free","center_hz":144800000,"bandwidth_hz":12500}`
- Never delete or edit the node's state files.
  Example, read the jobs with the operation instead: `{"op":"job_list","all":false}`
- Unknown signals are reported as unknown, never guessed.
  Example, measure the band, then report the measured fields: `{"op":"job_start","kind":"measure","source":"<id>","center_hz":433920000,"bandwidth_hz":50000,"deviation_hz":null,"sideband":null,"dwell_ms":null,"average":null,"bits":null,"method":null,"bin_hz":null,"audio_policy":null,"speech_level":null,"dwell_scale":null,"elastic":false,"replace":[],"handler":null,"needs":[],"beside":null,"choose":null}`
- Ids are never invented: `source` values come from `source list`, `job` values from `job list`.
  Example: `{"op":"source_list"}`
- Radios: when the request names a radio (a source id as a whole word), use it. Otherwise use the default radio that the request's context names, under `## This request` in the system prompt. With no default radio, follow that section's paragraph. Under `focus` with no radio in focus, list the free radios and ask; under `focus-fallback`, use the first free one. Without that section (an MCP client), use the first free id that `source_free` gives.
  Example, with no default radio, find the free ones: `{"op":"source_free","center_hz":146500000,"bandwidth_hz":12500}`
- When the default radio cannot take the band, the policy decides. It cannot take a band it does not cover, one a job or a pin holds, or any band while it is faulted. Under `focus`, the default policy, use only the default radio. Start nothing, say why, name the free radios and ask which to use. Never start on another unnamed radio: the gate answers `policy`.
  Example, name the free radios in the answer after: `{"op":"source_free","center_hz":146500000,"bandwidth_hz":12500}`
- Under `focus-fallback`, use the first free radio in the preference order, and say which and why. Under `free-first`, use the first free radio. Under `ask`, ask before starting.
  Example, read the holders first: `{"op":"source_list"}`
- Never stop or replace a job to free a radio.
  Example, a start that leaves `replace` empty: `{"op":"job_start","kind":"fm_demod","source":"<id>","center_hz":146500000,"bandwidth_hz":12500,"deviation_hz":null,"sideband":null,"dwell_ms":null,"average":null,"bits":null,"method":null,"bin_hz":null,"audio_policy":null,"speech_level":null,"dwell_scale":null,"elastic":false,"replace":[],"handler":null,"needs":[],"beside":null,"choose":null}`
- Jobs belong to the operator. Never `job_stop` a job or put one in `replace` unless the request names it or the run allows it. For `job_stop` there is one more exception: you started it in this run. A `conflict` is reported with its holders; the operator decides.
  Example, stopping a job the request named, by its id from `job_list`: `{"op":"job_stop","job":"<id>"}`
- For a job kind on every channel of a channel plan, use `plan_start`, never one `job_start` per channel.
  Example: `{"op":"plan_start","plan":"uhf_cb_au","channels":null,"group":null,"kind":"fm_demod","source":"<id>","deviation_hz":null,"sideband":null,"speech_level":null,"attach":null,"language":null,"replace":[]}`
- Plan ids come from `channel_plans`: read it before naming a plan. A band with no plan takes one `job_start` per measured station; never invent a plan.
  Example: `{"op":"channel_plans"}`
- To stop every job, or every job of a source, job kind or channel plan, use `jobs_stop`, never one `job_stop` per job.
  Example, every job of one source: `{"op":"jobs_stop","source":"<id>","kind":null,"plan":null,"group":null}`
- For a named set, use `set_start`, never its members by hand. Set ids come from `set_list`.
  Example, with every role left to the node: `{"op":"set_start","set":"airband","radios":{"second":null,"wide":null},"members":null,"replace":[],"prefer":[]}`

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
