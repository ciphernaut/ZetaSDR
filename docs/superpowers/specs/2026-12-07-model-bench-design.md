# Model bench: the same requests across models, guide wordings and decision modes (plan 55)

## Intent

The operator runs many local models behind one endpoint and wants to learn, with numbers:

1. Which model handles the node's agent requests well, and where each one falls short.
2. Which wording of the agent's system prompt (the operating guide) holds up across models of
   different sizes.
3. Whether a typed one-pass decision (the operator calls it JEV mode or system-one; endpoints
   call it `decision` or `systemone`) helps the classifier choose a job.

The answers decide later work: which model the node ships as its recommendation, whether the
node gets its own decision operation, and what a models view on the page should offer. None of
that later work is in this plan.

## Goals

- One command runs a matrix of **model × guide style × case** and writes one results file.
- A report prints the matrix as tables a person can read in a terminal.
- Decision cases run on either decision wire shape, beside a chat arm and the classifier's own
  answer, so the three can be compared on the same signals.
- A run over several models is possible on an endpoint that holds one model at a time.

## Non-goals

- No page elements. The models view is a later plan, shaped by this bench's results.
- No decision operation in the node, and no change to how the classifier chooses a job.
- No browser-side model.
- No voice or signals-intelligence cases yet. The case format keeps a `kind` field so those can
  be added without a format change.
- No change to the existing binary-against-binary `--compare`, or to the results file a run
  without `--models` writes. `--compare` refuses a bench results file and says so.

## Anti-goals

- **Nothing tailored to one endpoint.** The bench works against any OpenAI-style chat
  completions endpoint. Model managers, decision protocols and per-model quirks enter only
  through the profile file and the ensure command.

- **The bench must not take the model away from a working node by surprise.** Loading another
  model unloads the one the node's agent is using. The bench swaps models only when it is given
  an ensure command, and prints before the first swap that the endpoint's model is about to
  change. It cannot name the model that was resident: it knows nothing of the manager.
- **No operator endpoint specifics in tracked files.** Host names, ports, the operator's model
  list and the routes of their model manager stay in untracked files. Tracked examples use
  placeholders.
- **No silent skips.** A model that cannot run a case (no tools, no decision support) is
  reported as `n/a` with the reason, never as a pass or as a missing row.

## Constraints

- The agent speaks only OpenAI-style chat completions, reads one whole response, and sends
  temperature 0 (`crates/zeta-agent/src/llm.rs`). The bench measures the agent as it is.
- `zeta ask` takes its system prompt and its per-operation tool notes from the operating guide:
  the serving node's when `ZETA_NODE` is set, the binary's own otherwise (`crates/zeta/src/ask.rs`).
  There is no way today to hand it another guide.
- Models differ in what they need: some return empty content with thinking off, some need a
  large token budget, some have no tool calling. These are facts about a model on an endpoint,
  so they belong in a per-model profile, not in the bench's code.
- Decision endpoints come in two wire shapes (below). Both return a probability per allowed
  answer.
- `scripts/agent-check.py` runs with `python3 -I` and the standard library only. That stays.

## Approaches

1. **Bench first, outside the node (chosen).** Grow `scripts/agent-check.py`. Agent cases keep
   going through `zeta ask` against a scratch node; decision cases call the endpoint directly.
   Smallest change to the node, and the soonest answers.
2. **Decision in the node first.** Add both decision wire shapes to `zeta-agent` and a
   `zeta decide` operation, then bench through the node. It is where decision support ends up
   if it proves useful, but it commits to an operation's shape before there is evidence.
3. **Page first.** A models tab with a picker, status and side-by-side asks. Each comparison
   costs a model swap of minutes, so it is a poor instrument for these questions.

The operator chose 1 on 2026-12-07. Approaches 2 and 3 are expected follow-ups, sized from this
bench's results.

## The design

### Model profiles

A JSON file lists the models to run, given with `--models FILE`. Each entry:

```json
{"id": "example-12b",
 "llm": {"thinking": false, "max_tokens": 4096},
 "decide": {"protocol": "decision", "model": "example-12b-decide"},
 "skip": {"agent": "no tool calling"}}
```

- `id` is sent as `ZETA_LLM_MODEL`.
- `url` and `key_env` are optional: the endpoint this model is served at, and the name of the
  environment variable that holds its key. They default to `ZETA_LLM_URL` and `ZETA_LLM_KEY`.
  One server for every model and one server per model both work. A key is never written to the
  profile file, the results or the output.
- `llm.thinking` and `llm.max_tokens` become `--llm-thinking` and `--llm-max-tokens` on `ask`.
  The bench passes neither today. `--max-turns` and `--timeout` stay global to a run.
- `decide` is optional. `protocol` is `decision` or `systemone`; `model` is the id decision
  requests name (often a separate variant of the same weights).
- `skip` is optional: a case kind mapped to the reason the model cannot run it.

The tracked file is `scripts/agent-check/models.example.json` with made-up ids. The operator's
own file is untracked. Without `--models`, the bench runs the one model in `ZETA_LLM_MODEL`, as
today.

### Listing what an endpoint has

`GET /v1/models` is the one listing every OpenAI-style server offers. It gives ids only;
context size, tool support and the like have no common route.

- `--list-models` prints the ids each endpoint in play serves (the profile file's URLs, or
  `ZETA_LLM_URL` without one), and marks the ids the profile file covers.
- `--make-profiles FILE` writes a starter profile file from that list: one entry per id with
  default settings and no `decide` block. It guesses nothing about a model. It refuses to
  overwrite a file.
- At the start of a run, a profile id its endpoint does not list is a warning that names the
  id, not a refusal: some servers accept aliases they do not list. An endpoint without the
  route gets one line saying so.

### Swapping models

`--ensure-cmd 'CMD {model}'` names a command the bench runs before each model's block of runs,
with `{model}` replaced by the id (the decision id before decision cases). The bench waits for
it to exit 0, and fails that model's block with the command's output if it does not.

- Runs are ordered model-major, so each model is loaded once per case kind at most.
- Without `--ensure-cmd`, a run that must load more than one model id (two profiles, or one
  profile whose `decide.model` differs from its `id`) stops with a usage error that names the
  flag. It never assumes the endpoint swaps on request.
- `scripts/agent-check/ensure-example.sh` shows the shape for a manager with an "ensure" route
  and a status route, using a placeholder URL.
- Restoring the model that was resident before the run is the ensure command's business, since
  only it knows the manager. The bench prints the last model it asked for when it ends.

### Guide styles

A style is an alternative operating guide: a Markdown file in the same format as `OPERATING.md`.

- `zeta ask` gains `--guide-file FILE`. When given, the file's text replaces the operating guide
  for both the system prompt and the tool notes, whether or not `ZETA_NODE` is set. `ask` builds
  the agent on the client side in both cases, so one substitution covers both. This is the first
  of the plan's two changes to the node's code.
- `--styles DIR` points the bench at a directory of `*.md` styles. The style named `default` is
  always present and means "no `--guide-file`": the binary's own guide.
- The plan ships two starter styles in `scripts/agent-check/styles/`, both derived from the
  generated guide: `terse` (short imperative rules, no rationale) and `examples` (each rule
  followed by one worked call). Writing better styles is the research the bench exists to
  serve, and is not part of the plan.
- The node reads a guide leniently: an operation without a `### <op>` note falls back to its
  schema description (`crates/zeta-client/src/tools.rs`), and a missing `## Rules`, `## Errors`
  or `## Field craft` section is dropped without a word (`crates/zeta-client/src/guide.rs`).
  That stays, since a terse style may leave notes out on purpose. The bench checks each style
  before the run instead: a style without `## Rules` or `## Operations` stops the run with the
  section's name, and the results record, per style, how many operations have a note.

### Case kinds

`cases.json` entries gain `"kind"`, defaulting to `"agent"`.

**Agent cases** are today's eleven, unchanged: a scratch node, `zeta ask`, and the end-state
checks.

**Decision cases** ask a typed question about one signal:

```json
{"id": "choose-nfm-voice", "kind": "decide",
 "state": "centre 145175000 Hz, occupied width 11000 Hz, ...",
 "fields": {"job": {"type": "enum", "choices": ["nfm_voice", "aprs", "unknown"],
                    "description": "Which receive job fits this signal best?"}},
 "expect": {"job": "nfm_voice"},
 "dsp": {"job": "nfm_voice"}}
```

- `fields` uses one compact form (enum, boolean, integer with a small range). The bench
  translates it per protocol and refuses, by field name, a field a protocol cannot ask.
- `state` is the classifier's own measurement of a signal whose mode is known, rendered as
  text. `zeta classify` prints the measurement as JSON (`features`, a `FeatureRecord`, and
  `choice`). The generator classifies a ring selection with explicit `--start-ns` and
  `--end-ns`, because classifying a stored capture returns no `choice`.
- (2026-12-08) The tracked cases leave absolute frequencies (`center_hz`, `ssb.dial_hz`)
  out of `state`. Their synthesised signals sit at arbitrary or well-known centres, which
  would give a model the answer or point it at a wrong one. The operator's own cases keep
  them, since a real signal's frequency is fair evidence.
- The cases are made once by a generator (`--make-decide-cases`) and then frozen in a file, so
  every run sees the same text. `dsp` records what the classifier itself chose at that time.
- **Where the signals come from.** No command writes a synthesised capture today:
  `zeta modes check` synthesises into a scratch directory and removes it, and 13 of the 34 mode
  files carry a synthesised test. So:
  - `zeta modes check` gains `--keep DIR`, which leaves each mode's synthesised capture in
    `DIR`. This is the plan's second change to the node's code. The tracked decision cases
    come from these 13 modes.
  - The generator also takes the operator's own captures with a mode the operator states
    (`--from-capture FILE --mode ID`). Those cases go to an untracked file given with
    `--cases`, because a real capture's measurement carries observed frequencies.
- Each decision case runs in up to three arms:
  - `decide`: one request on the model's decision protocol.
  - `chat`: a chat completion with `response_format` of type `json_schema` over the same
    fields, at temperature 0. It copies the agent's wire shape for thinking: thinking off sends
    `chat_template_kwargs: {"enable_thinking": false}`, thinking on sends nothing. This is the
    "system two" answer to the same question.
  - `dsp`: the recorded classifier answer, scored without a request. It is the baseline.
- A case set where the classifier is always right cannot show whether a model helps. Clean
  synthesised signals may well be such a set, so no floor is set on it. The generator reports
  how many cases have `dsp` ≠ `expect`, the report repeats that number above the decision
  table, and the hard cases are expected to come from the operator's real captures of signals
  the classifier got wrong.
- A decision case runs once per arm, whatever `--runs` says: both arms are deterministic
  (a one-pass read, and a chat call at temperature 0).

### The two decision protocols

| | `decision` | `systemone` |
|---|---|---|
| Route | `POST /v1/decision` | `POST /v1/systemone` (the leaf under `/v1` overridable in the profile's `decide.path`, such as `systemone-backend`) |
| Request | `model`, `instructions`, `schema` (the compact fields), `contexts` (a list), `return_probs` | `model`, `state`, `questions` (`choice`, `noul`, `score`), thinking off |
| Answer | per context, per field: `value`, `probability` | per question: `probabilities`, `confidence` |

- The bench holds one adapter per protocol behind one function: fields and state in, a value
  and a probability per field out.
- Both routes are resolved against the model's endpoint URL the way the agent resolves its chat route
  (`endpoint()` in `crates/zeta-agent/src/llm.rs`).
- For `systemone`, the instructions go at the head of `state`, an enum becomes `choice`, a
  boolean becomes `noul` and a small integer becomes `score`.
- **A `noul` answer is the probability of yes.** Settled on 2026-12-08 against a live endpoint:
  over the state "The door is open.", the question "Is the door open?" answered 0.99997 and
  "Is the door closed?" answered 0.000004. A `noul` answer carries only `noul`, no
  `probabilities` and no `confidence`. The adapter reads a boolean as `noul >= 0.5`, with the
  probability `noul` for yes and `1 - noul` for no; an answer without a numeric `noul` is
  missing.

### Results and the report

A run with `--models` writes a bench results file, marked `"format": "bench"`. A run without
it writes today's file unchanged, so `--compare` keeps working on those.

```json
{"format": "bench", "zeta": "...", "started": "...", "runs": 3,
 "models": [{"id": "example-12b", "llm": {"thinking": false, "max_tokens": null},
             "decide": {"protocol": "decision", "model": "example-12b-decide"}}],
 "filters": {"kinds": ["agent", "decide"], "only": null, "only_models": null,
             "only_styles": null},
 "planned": 40,
 "case_fields": {"choose-nfm-voice": {"job": {"type": "enum", "choices": ["..."]}}},
 "cells": [{"model": "...", "style": "default", "kind": "agent", "case": "decode-aprs",
            "passes": 3, "runs": [{"pass": true, "seconds": 21.4, "turns": 4, "reason": null,
                                   "reason_kind": null}]},
           {"model": "...", "arm": "decide", "kind": "decide", "case": "choose-nfm-voice",
            "correct": true,
            "fields": {"job": {"value": "nfm_voice", "probability": 0.97, "correct": true}},
            "seconds": 0.27, "reason": null}],
 "seconds": 1234.5, "complete": true}
```

(Abbreviated. Amended 2026-12-08 after the final review.) The file records what was run:
each model's settings (never its URL or key), the filters, the number of cells in the plan
(`planned`) and each decision case's fields. `complete` is written only when the run ends
normally, so an interrupted run is told apart from a whole one. Older files without these
keys still read.

`--report FILE` prints:

- **A header:** `interrupted run: <done> of <planned> cells` when `complete` is not true; a
  line per model with its settings; the filters, when the run had any.
- **Agent table:** a row per model, a column per style, each cell `passes/total`, with the mean
  seconds per run.
- **Agent failures:** per case, which model and style failed, grouped by reason kind
  (`call_cut_off`, `no_tool_call`, `token_budget`, `turn_limit`, timeout, wrong end state).
- **Decision table:** a row per model, a column per arm (`decide`, `chat`, `dsp`), each cell
  accuracy, with mean seconds per case; and for `decide`, the mean probability given to the
  right answer and to the wrong answers it chose. Above it, how many cases the classifier's
  first step does not name the mode, split into `abstained` (it answered `unknown`) and
  `chose wrong`, and the chance level (`chance: 1 in N`) when every case asks one and the
  same enum field.
- **Errors apart from answers:** a decision cell with a `reason` is an error, not an answer: a
  failed request (an HTTP error, a timeout, empty or unparseable content, a field the protocol
  cannot ask), an answer that left a field out, or a value the field does not allow. An arm's
  cell counts errors apart (`9/12  (2 errors)`, 12 counting the answered cells), leaves them
  out of the means, and an `errors:` list groups them by reason with the model, arm and count.
- **Where a decision helped:** the cases where `dsp` was wrong and an arm was right, and the
  reverse. Errors are left out on both sides.

Guide style applies to agent cases only. Decision cases have no style column.

### Sizing a run

Eleven agent cases × 3 runs × models × styles, at up to 180 s a run, grows fast. `--only`,
`--kinds agent,decide`, and filters on the profile file's ids and the style names
(`--only-models`, `--only-styles`) cut it down. The bench prints the planned number of runs and
a worst-case duration before it starts.

## Testing

- `--self-test` grows cases for the profile file, the run ordering, the two protocol adapters
  and the report, using a small in-process fake HTTP endpoint for decision and chat calls.
- A Rust test for `ask --guide-file`: the given text reaches the system prompt and the tool
  notes, with and without a serving node.
- A test for `modes check --keep`: the directory holds one capture per checked mode.
- No test needs a real model. A live run is an acceptance check in `UAT.md`: two models, two
  styles, both case kinds, on the operator's endpoint.
- `scripts/gates.sh` covers the touched crates; the operating guide is regenerated for the new
  flag.

## Left to the builder

- The file format `modes check --keep` writes, as long as the generator can feed it to a
  scratch node's file source.
- How the measurement record is rendered as `state` text, as long as it is one stable form.
- The wording of the two starter styles.
- Whether the bench stays one file or splits into a small package beside it.
- The report's exact column layout.

## Calls made in writing this

These are the author's, not the operator's, and are open to change:

- The profile file, not model-manager probing, carries what each model needs.
- The bench lists an endpoint's model ids and drafts a profile file from them, and reads no
  richer catalogue (added 2026-12-08, from the operator's question).
- A profile may name its own endpoint URL and key variable (added 2026-12-08, after the
  operator asked whether the bench is generic).
- The ensure command is external; the bench knows nothing of any manager's routes.
- Restoring the previous model is left to the ensure command.
- `--guide-file` replaces the tool notes as well as the system prompt.
- A style may leave operation notes out; the bench counts them instead of refusing.
- `modes check --keep` is added, a second small change to the node, so tracked decision cases
  can be made from synthesised signals.
- Real captures become decision cases only in an untracked file.
- No floor on cases the classifier gets wrong; the report states the number instead.
- A run without `--models` keeps today's results format, and `--compare` refuses bench files.
- The `chat` arm exists, so a decision is compared with slow thinking as well as with the DSP.
- Voice cases wait for a later plan.
