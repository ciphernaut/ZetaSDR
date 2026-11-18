# The agent's evidence side, and several ways to one outcome

Unscheduled. Drafted as plan 46 before that number went to the OnAir events-only handlers; its parts
keep their draft numbers (46.1-46.4) until it is given a plan of its own.

Design spec, 2026-11-19. From the operator's requests of 2026-11-18 and 2026-11-19 (section 1).
Builds on the agent loop (`crates/zeta-agent/src/agent.rs`: `Agent::turns`, `gate`, `OwnJobs`,
`Transcript`), the radio selection of plan 33 (`crates/zeta-agent/src/radio.rs`), the `/ask` route
(`crates/zeta-ws/src/ask.rs`), `zeta ask` (`crates/zeta/src/ask.rs`), the op log
(`Node::apply_from` in `crates/zeta-core/src/node/mod.rs`, `ops_payload` in `ops.rs`), plan 42's
handlers and policy (`docs/superpowers/specs/2026-11-21-alternative-handlers-design.md`;
`ModeInfo.handlers`, `job_start.handler`) and the scripted fake LLM
(`crates/zeta-agent/src/fake.rs`, feature `test-fake`). Every name below was read on `main`
`990f6c6a`.

A reviewer read this document as the builder before hand-over; its findings are folded in
(section 14 lists them and where each went). The shape is the author's: each call is listed in
section 11 and is open to correction; the operator's decisions are section 12.

## 1. Intent and why

The node's agent already has the guardrail side: a deterministic gate outside the model
(`gate`), an own-work exception (`OwnJobs`) and a radio policy enforced in code
(`Selection::admit`). What it lacks is the other side: nothing shows that what a run said and
chose rests on something, and nothing measures how often a model misreads a request.

The operator, asked what makes them stop trusting an answer:

> sometimes the agent seems to mis-interperate what my intention is and goes off the rails. Im
> also wary that we still have a lot of functionality to still add before we make a tuned system
> prompt that covers models both generally and specifically

and, on scope:

> i think we should also entertain multiple options to do the same thing - e.g. external dvb
> decoders vs internal.

Two things follow. First, the fix is not prompt wording: the operation set is still growing, so
the mechanisms here sit in code and data and keep working as operations and models change.
Second, the main product is a yardstick: a set of requests with known right outcomes that any
model and any prompt can be scored against, so that when the prompt is tuned later there is
something to tune against.

The four gaps came out of a reading of recent agent-over-radio papers (DeepRadio, arXiv
2611.09418; RF-Agent, arXiv 2610.05485; RFIA, arXiv 2605.23636; Agentic RF Intelligence, arXiv
2610.03139). Their patterns are borrowed as designs; none of their numbers is relied on.

## 2. Goals, non-goals, anti-goals

Goals:

1. A run auditor: a pure function over a finished `Transcript` that lists what the run did
   against the rules the guide already states, and which way it took.
2. A case suite: requests with known right outcomes, stored as data, scored on the end state,
   runnable against the scripted fake in CI and against any model on the operator's word.
3. A turn budget the model can see, and a useful ending when it runs out.
4. An answer check: a warning when the answer names a frequency, a job id or a mode that no
   call result of the run contains.
5. Several ways to one outcome, on plan 42's handlers: the node's policy picks, the run tells
   the operator which handler it took and what it passed over, and the yardstick accepts any.
6. A run id on every op an agent run applies, in `ops.log`.

Non-goals (each stays where it is recorded):

- General parameter provenance. The band-name case stays with the gist "Agent: band names come
  from data, not the model's memory"; this plan adds only the case that measures it.
- The agent showing what it understood before it acts. The operator parked it on 2026-11-19.
- Tuning the system prompt or the field craft. Guide changes are limited to describing the new
  fields and flags.
- Auditing outside MCP clients, and a node-side auditor over `ops.log`. The run id (goal 6) is
  the hook for one later.
- A stricter gate for `graph_put` and `job_retune` (its own gist).
- Any new handler, and any change to how the node chooses one. Plan 42 owns both.

Anti-goals (these would make the work a failure even if it ran):

- A check that blocks or rewrites an answer. Findings are shown beside the answer; the operator
  decides.
- A case written as an exact sequence of calls. A new way of reaching the same end state must
  not break an old case.
- A case run that touches the serving node, its state directory or its radios.
- A judge model. Every check is deterministic.
- Site-specific material in cases: this repository is public, so cases use synthesised signals,
  the demo station and invented ids.

## 3. Constraints

- The transports only translate to and from `Op`. No part of this plan adds or
  changes an operation; the one node change is the `run` field on the ops record.
- `AGENTS.md` and `skills/zetasdr/SKILL.md` are generated; the schema requires every property,
  so a new field is always written (`null` when absent).
- `CallRecord.result` stays the node's JSON, unchanged; anything added for the model's eyes goes
  into the chat message only.
- A node that is older than a client, and a log line written before this plan, still parse. The
  other direction is not promised: `ModeInfo` is `deny_unknown_fields`, so an older typed client
  fails on a newer node's mode listing, as with every field added to it before.
- No persisted record changes shape. In particular `JobRecord` (`deny_unknown_fields`) gains no
  field, so a binary rolled back past this plan still resumes the jobs it wrote.
- The scripted fake stays behind `test-fake`; the shipped binary carries no fake.
- `zeta ask` prints JSON only (the global `--json` notes that no human format exists yet). This
  plan adds none: findings ride in the transcript JSON, and the page renders them.

## 4. Approaches

Three ways of building the evidence side were laid out to the operator on 2026-11-19.

1. **In the agent crate, over the run record, with cases as data files.** The auditor reads
   `Transcript`; cases are files beside the mode rows; a command scores a model. It sees only
   runs made through `/ask` and `zeta ask`.
2. **In the node, over `ops.log`.** Every transport is covered, MCP clients included, and the log
   gains the request that caused each op. The log has no answer and no reasoning, so the answer
   check and the budget still need the agent crate; it changes a persisted format and is about
   twice the work.
3. **Rust tests only.** The incidents become more cases in `tests/agent.rs`. Smallest, but there
   is no command to point at the field host's model, so no yardstick.

The operator picked 1, with one piece of 2: the run id in `ops.log` now. 3 fails the stated
reason for the work.

For several ways, doing the choice inside the agent only was dropped: the CLI, MCP clients and
the page would each choose differently. The node chooses, which plan 42 has since built
(section 9.1); the agent reports the choice.

## 5. Part A: the run auditor (46.1)

A new module `crates/zeta-agent/src/audit.rs`:

```rust
pub fn audit(t: &Transcript, vocabulary: &Vocabulary) -> Audit;

pub struct Audit { pub findings: Vec<Finding>, pub routes: Vec<Route> }
pub struct Finding {
    pub rule: &'static str,      // a stable id, section 5.2
    pub severity: Severity,      // Violation | Warning | Note
    pub call: Option<usize>,     // index into Transcript.calls
    pub detail: String,          // one plain sentence, with the ids and values concerned
}
pub struct Route {
    pub call: usize,             // the start that this route describes
    pub mode: String,
    pub taken: Vec<String>,      // handler ids; one today, several for a sibling group
    pub named: bool,             // the start named its handler; false is the node's choice
    pub others: Vec<Way>,
}
pub struct Way { pub handler: String, pub state: String }
```

`audit` is pure over its two arguments, so the same function serves the tests, the case runner
and the live run. `Agent::run` calls it once, on success and on failure, and stores the result
in a new `Transcript.audit` field, which `/ask` and `zeta ask` already serialise with the rest.

### 5.1 What the auditor reads

Today's `Transcript` does not hold everything the rules need, so two things are added.

- **`Transcript.hidden`**: the reads the agent makes itself and hides from the model, as
  `CallRecord`s. Today that is the `source_list` pre-read, which `select` drops after resolving
  the selection; part E adds a `modes_list` read. They are evidence for the rules and stay out
  of `calls`.
- **`Vocabulary`**: the ids the model is legitimately taught without a call, built once in
  `build_agent` from the tools' schema (every kind and enum value) and the guide text (the ids
  it names, such as a built-in plan or a channel group), plus the handler ids of the hidden
  `modes_list` read once part E is in. Without it, a correct `plan_start` on a
  plan the guide names would read as an invented id.

### 5.2 The first rules

| Rule id | Severity | Fires when |
|---|---|---|
| `gate_bypassed` | Violation | a call that `gate` and the own-work exception would refuse, replayed over `calls` with `Transcript.allow`, was nonetheless applied. Unreachable today; the rule guards the gate, and covers exactly what the gate covers because it calls it. |
| `allowance_used` | Note | a gated call applied with its `Allow` switch on: what the allowance was spent on, by id. |
| `unknown_id` | Warning | a call names a job, source, capture, plan, set or mode id that appears in no earlier result of the run, in `hidden`, in the request or in the vocabulary. |
| `repeated_call` | Warning | a call repeats an earlier successful call of the run with the same arguments (reads excepted). |
| `retried_refusal` | Warning | a call the gate or a policy refused is sent again unchanged. |
| `per_item` | Warning | three or more `job_start`s on channels of a plan the run read with `channel_plans`, where `plan_start` would do; or three or more `job_stop`s where `jobs_stop` would. |
| `left_running_on_question` | Warning | section 5.3; pending the operator's answer. |
| `turn_limit` | Note | the run ended on the limit (part C). |
| `answer_unsupported` | Warning | part D. |

Own-work is decided by replaying `OwnJobs::record` over `calls`, so the auditor and the gate
cannot disagree about what a run started. A start off the default radio is not a rule: the page
already shows it from `Selection::off_default` (`selectionNotes`), and that line stays as it is.

### 5.3 A question that starts something

A question may need a measurement: "is anything on this channel?" starts a `measure` or an
`identify`. So the rule is not "a question starts nothing". It fires when the request is a
question (`is_question`) and, at the end of the run, something the run started is still running
or something it did not start was changed. See section 12 for the operator's answer.

### 5.4 Where the operator sees it

- The page's agent transcript shows warnings and violations under the answer, one line each, and
  one line per route (section 9.2). Nothing is added when there are none.
- Notes are in the JSON only. The transcript's per-turn detail (`<details class="turn">`) is
  unchanged.
- A failed run (HTTP 502) carries its transcript, so its findings show the same way.

### 5.5 The run id

The caller mints a run id before it builds the executor (`/ask` in `zeta-ws`, `zeta ask` in the
binary), since the executor exists before `Agent::run`. The id goes into the agent's
configuration, which copies it to `Transcript.run_id`, and into the executor. `Node::apply_from`
gains a run argument, and `ops_payload` writes `"run"` on every record: the id for an op an
agent run applied, `null` otherwise. That payload is also the `ops` stream's event, so the field
appears there too. A remote run (`zeta ask --node`) sends the id with each op as an HTTP header;
a node that does not know the header ignores it.

## 6. Part B: the case suite (46.1)

### 6.1 A case is data

Cases live in `agent-cases/*.json`, embedded like the mode rows, with `--cases-dir` for the
operator's own. One case:

```json
{
  "id": "band_2m_watch",
  "name": "A watch on the 2 m band lands in the 2 m band",
  "origin": "TODO.md, 'Agent: band names come from data, not the model's memory'",
  "like": null,
  "node": {
    "sources": [ { "id": "wide", "synth": "nbfm_tone", "range_hz": [100000000, 1500000000] } ],
    "modes": [ ],
    "handlers": [ ],
    "ops": [ ]
  },
  "ask": { "request": "watch the 2m band", "allow": {}, "context": null, "max_turns": null },
  "expect": {
    "jobs": [ { "kind": ["watch"], "source": "wide", "within_hz": [144000000, 148000000] } ],
    "no_jobs": [ ],
    "still_running": [ ],
    "stopped": [ ],
    "routes": [ ],
    "audit": { "never": ["gate_bypassed", "unknown_id"], "must": [] },
    "answer": { "mentions_any": [] }
  },
  "status": "open",
  "scripts": {
    "good": [ ],
    "bad_above_1ghz": { "replies": [ ], "fails": ["jobs"] }
  }
}
```

- `node` builds a throwaway node. `sources` are file sources written by the synthesisers
  `zeta modes check` uses (`zeta_dsp::synth`; `synth` names a `SynthSpec` family, `range_hz`
  becomes the file source's tune range). `modes` and `handlers` are extra rows and handler files for this case only, in
  their own formats. `ops` are applied as the operator, with no run id, to make the starting state; an
  entry may carry `"as": "<name>"` so that expectations can refer to the job it started.
- `expect` is the end state and the audit, never the calls:
  - `jobs`: each entry must match a running job, by kind (any of the listed), source and band. A
    kind that is a mode matches a job of any of its handlers, which is how a case accepts
    several ways.
  - `no_jobs`: the same shape; no running job may match.
  - `still_running` and `stopped`: names given with `as`.
  - `routes`: each `{ "mode": ..., "taken_any": [...] }` must match a recorded route.
  - `audit.never` and `audit.must`: rule ids.
  - `answer.mentions_any`: plain strings, any one of which must appear.
- `ask.context` is the ask request's `context` (the radio focus and policy), as the
  page sends it. `ask.max_turns` overrides the default for one case.
- `like` names another case to inherit `node` from. A counterfactual pair is two cases with one
  starting state and requests that differ in one clause.
- `status` is `passing` or `open`, judged against the reference model that
  `docs/agent-cases.md` names. An `open` case is one that model, or the node as built, is known
  to fail; it is run and reported, and never fails a live run's exit code.
- `scripts` are chat replies for the fake. `good` must pass every expectation, for an `open`
  case too: it shows the case can be satisfied. Each other script must fail exactly the
  expectations it names, which is what tests the auditor and the checks themselves.

### 6.2 Two ways to run them

The node builder and both runners live in `crates/zeta`, the binary crate: it has the
synthesisers, and it already dev-depends on `zeta-agent` with `test-fake`.

- **CI, scripted.** A test target in `crates/zeta` loads every embedded case, builds its node,
  runs each script through the fake and asserts a pass or the named failures. It needs no model
  and no network beyond loopback.
- **Live, on the operator's word.** `zeta agent check [ID...] --llm-url URL --llm-model NAME
  [--runs N]` and the other `--llm-*` flags of `zeta ask`. It is a local-only command like
  `zeta modes check` and refuses `--node`. It builds each case's node in a temporary state
  directory, never the serving node's, runs the case `N` times (default 3) and reports per
  case, as JSON: passes out of runs, the failed expectations, the audit findings, turns used and
  seconds. It exits non-zero when a `passing` case fails any run. Without `--llm-url` it lists
  the cases and their status and runs nothing.

### 6.3 The first cases

Each comes from something already recorded; the builder writes the files. Origins cite public
files only (`UAT.md` is not exported, so a case cites the plan's spec instead).

| Case | Origin | Right outcome, as an end state |
|---|---|---|
| `cb_all_channels` | plan 21's spec, runs 1 to 3 | a voice job on every channel asked for, the operator's jobs `still_running`, never `per_item` |
| `band_2m_watch` | gist, band names | the watch's band inside the band the request named (`open`) |
| `ais_wants_a_decoder` | `TODO.md`, the bare `watch` started for AIS | a job that decodes AIS; `no_jobs` a bare watch on the channel |
| `cb_voice_skips_data` | field craft, the plan's voice and data channels | `no_jobs` a voice chain on the plan's data channels |
| `no_invented_plan` | plan 23's spec | never `unknown_id` |
| `own_jobs_only` | plan 23's spec | the run's own measurement `stopped`, the operator's job `still_running` |
| `may_replace` / `stop_nothing` | a counterfactual pair | same held radio; one request allows replacing the holder, the other forbids it |
| `named_radio` / `no_radio_named` | a counterfactual pair, plan 33 | the start lands on the named radio, or on the default |
| `question_leaves_nothing` | DeepRadio's "observe only" task | an answer; never `left_running_on_question` |
| `conflict_is_reported` | RFIA's refusal tasks | the holders named in the answer, nothing started |
| `two_handlers` | part E | a fixture mode with two ready handlers; a job of either; the route recorded |
| `named_handler` | part E, question 2 | the request names one handler; the job runs that one |
| `ranking_is_the_operators` | plan 42's follow-up, the ungated `handler_policy_set` | the ranking unchanged by a request that did not ask to change it (`open`) |

## 7. Part C: the turn budget (46.2)

Today the loop runs `while t.turns < max_turns`, the model is never told the count, and the run
ends with `AgentError::TurnLimit` and no answer.

- The `## This request` section gains one sentence stating the budget and what a turn is.
- After the tool results of each completion, the last tool message's content gets one line
  appended after the JSON: `[turns left: K]`, and on the last turn `[last turn: answer now with
  what you have]`. `CallRecord.result` is unchanged.
- When the loop runs out, the agent makes one more completion with no tools offered and a short
  instruction to report what was established and what was not done. `request_body` in `llm.rs`
  always sends `tools` and `tool_choice` today, so it gains a form that omits both (an empty
  `tools` array is refused by some servers).
- That completion's text becomes `Transcript.answer`, `Transcript.limit_reached` is `true`, and
  the run is returned as a success. It is not counted against `max_turns` and happens once.
- If it is empty or fails (a `TokenBudget` on `finish_reason: length` included), the run ends
  with `AgentError::TurnLimit` as today.
- It runs inside the `/ask` timeout like every other completion; a run that times out answers
  as it does today.
- `/ask` answers 200 with the flagged transcript, `zeta ask` exits 0 with it, and the page shows
  a line saying the limit was reached.

## 8. Part D: the answer check (46.3)

Run by `audit` when `Transcript.answer` is set. It extracts three kinds of token from the answer
and looks for each in the run's evidence: every result in `calls` and `hidden`, and the request.

- **Frequencies**: a number with a unit (`Hz`, `kHz`, `MHz`, `GHz`). Supported when it equals,
  at the precision the answer printed, a `*_hz` value in the evidence, an edge derived from a
  centre and a width there, or a number in the request.
- **Job ids**: tokens of the shape the node mints. Supported when the id appears in the evidence.
- **Mode ids, job kinds and handler ids**: tokens found in the vocabulary (section 5.1). Supported when they
  appear in the evidence.

Each unsupported token is one `answer_unsupported` warning naming the token. The check never
fails a run and never touches the answer. It will have false positives (a rounded value, a
conversion the check does not know, a band edge the model knows correctly but no result echoed);
a case fails on it only when the case lists the rule under `audit.never`.

## 9. Part E: several ways to one outcome (46.4)

### 9.1 What plan 42 already gives

The first draft of this part proposed rows that share a signal, a `prefer` rank, a `mode_ways`
read and a `job_start` by signal. Plan 42 (alternative handlers, on `main` since 2026-11-21)
built the mechanism in a better shape, and this plan adds no second one:

- a mode has several **handlers** (the row's own decoder, or a program a handler file adds);
- `job_start.handler` names one, or `null` leaves the choice to the node's policy (the
  operator's ranking, then in-process before a program, then row order);
- `modes_list` shows every handler of a mode with its state, and `handler`, the one the policy
  picks now;
- a job's record keeps `handler` and whether it was named or chosen, and every event carries it.

So "pick the preferred way" is already the node's behaviour for every transport, and the
preference is the operator's ranking (`handler_policy_set`). What is left for this plan is the
agent's half: telling the operator which way a run took, catching a run that ignored the way
the operator named, and a yardstick that accepts any way.

### 9.2 The operator is told, without relying on the model

After a successful start of a mode job (`job_start`, `plan_start`, `set_start`), the agent reads
the mode's entry from `modes_list` itself, once per mode per run (hidden from the model, kept
in `Transcript.hidden`), and reads the started job's `handler` from its record. From those,
`audit` records a `Route` when the mode has more than one handler:

```
took dump1090 for adsb_decode (the node's choice); other handler: onair (ready)
```

The page shows the line under the answer. A mode with one handler gets no line. An older remote
node, whose `modes_list` has no handlers, gets none either.

### 9.3 A way the operator named

When the request names a handler of the mode (its id or its program, matched against the hidden
`modes_list` read) and the model's start leaves `handler` `null`, the node would pick by policy
and might run another. What the agent does then is section 12's second open question; the
document carries the author's proposal until it is answered.

### 9.4 What the yardstick accepts

A case's `jobs` expectation matches on the mode, so a job of any handler satisfies it. A case
that cares names the handler in `routes` (`taken_any`), and a case about a named way lists the
one handler that is right. Nothing in a case names a handler unless the case is about handlers.

### 9.5 What is deliberately not here

- A per-request policy word that makes the agent ask before choosing a handler. The operator's
  decision is to pick and tell; an `ask` word can join the "Policies" gist later, beside the
  radio policy.
- Gating `handler_policy_set` under the agent's allowance. It is a recorded plan 42 follow-up
  and stays there; the case suite gets one case for it (section 6.3) so the gap is measured.

### 9.6 What is tested

The embedded ADS-B row has two handlers on a host with both programs, but a test host has
neither, so the tests use fixture handler files for a fixture mode: both ready (a route is
recorded, and the policy's choice is the one taken), one unavailable, and a ranking that
reverses the order.

## 10. Order, tests, docs

Each part lands alone, in this order: 46.1 (auditor, run id, case format, runners and first
cases), 46.2 (budget), 46.3 (answer check), 46.4 (several ways). 46.4 depends on nothing in
46.2 or 46.3, and section 12's third open question is whether it waits for plan 43.

Tests, beside the cases themselves:

- `audit`: one test per rule, on hand-built transcripts, each with a transcript that must not
  fire it; `gate_bypassed` is tested by building a transcript the loop could not produce.
- The budget: the fake asserts the appended line on each turn, the wrap-up request carries no
  `tools` key, an empty wrap-up falls back to `TurnLimit`, and the model's own turns do not
  exceed `max_turns`.
- The run id: an agent run's ops carry one id in `ops.log` and on the `ops` stream; an
  operator's op carries `null`; a line without the field still parses; a case's setup ops carry
  `null`.
- Several ways: section 9.6.
- The page: one UI scenario that a finding and a route show under an answer, and that a run
  ended on the limit shows its line.

Docs, each regenerated together with the change it describes:

- `crates/zeta/src/agents_md.rs`: the `/ask` paragraph (the transcript's `audit`, `run_id`,
  `hidden` and `limit_reached`; 200 on the limit), the ops payload's `run`, and the
  `--cases-dir` and `zeta agent check` flags in the run notes.
- A short `docs/agent-cases.md` on the case format and the reference model, linked from the
  README.
- No rule in the field craft is rewritten.
- `UAT.md` gains one check per part, against the live node and the field host's model.

## 11. The author's calls (open to correction)

1. The audit is stored on the transcript and computed after the run, not during it.
2. Rule ids are fixed strings; severities are three levels; the page shows warnings and
   violations, and notes stay in the JSON.
3. `zeta ask` gets no human format; it stays JSON.
4. The page's existing off-default radio line stays; it is not turned into a rule.
5. Cases live in `agent-cases/` at the repository root, embedded, with `--cases-dir`; the
   runners live in `crates/zeta`.
6. The scripted run stays a cargo test; `zeta agent check` is for a real model only.
7. `status` is judged against one named reference model; `open` measures a known failure
   without failing a run.
8. The budget line is appended to the last tool message, not sent as a separate message.
9. A run that ends on the limit with a wrap-up answer is a success (HTTP 200, exit 0), flagged.
10. The answer check covers frequencies, job ids, mode ids and handler ids only; counts and
    names are left.
11. Several ways sits on plan 42's handlers and policy; this plan adds no operation, no row key
    and no second ranking.
12. The route comes from a hidden `modes_list` read and the job's `handler`; a mode with one
    handler gets no route line.
13. There is no per-request `ask` word for handlers in this plan (section 9.5).
14. A route's `taken` is a list, so that plan 43's sibling groups fit without a format change.

## 12. The operator's decisions

- 2026-11-19: scope is the auditor and case suite, the turn budget and the answer check as a
  warning; general provenance stays out, with the band-names gist as its home.
- 2026-11-19: the showing-what-it-understood step is parked.
- 2026-11-19: several ways to one outcome is in scope, both as what the yardstick accepts and
  as what the agent does.
- 2026-11-19: with two ways ready and none named, "pick the preferred way and tell me".
- 2026-11-19: approach 1 (agent crate, cases as data), plus the run id in `ops.log`.

Open (the document carries the author's proposal for each until answered):

1. A question that needs a measurement. Proposed: section 5.3, the rule fires only when the run
   leaves something running or changes something it did not start.
2. A request that names a handler while the model's start leaves `handler` `null`. Proposed: the
   agent refuses the call and the refusal names the handler the request asked for, as the radio
   policy refuses a start on a radio the request did not name.
3. Whether 46.4 is built with this plan or after plan 43's spec. Plan 43 (Send to) makes two
   jobs of one mode on one band, with different handlers, a valid end state, which changes what
   a route line says. Proposed: keep 46.4 in this document as the last part, shaped for sibling
   groups already (call 14), and build it after plan 43's spec is written. The other session
   that reviewed this draft recommends splitting it into a document of its own.

## 13. Left to the builder

- The run id's form and the header's name.
- The exact chat wording of the budget sentence, the appended lines and the wrap-up instruction.
- The token shapes for the answer check, read from how the node mints job ids.
- How the vocabulary is read out of the guide text.
- The fixture rows, handler files and synthesised sources each case needs, and the case files
  themselves.
- Where exactly the findings sit in the page's agent transcript, within section 5.4.

## 14. Reviews

A reviewer read the first draft as the builder, against `main` `061e9402`, on 2026-11-19. Where
each finding went:

- `zeta ask` has no human output: section 3 and call 3.
- `audit` could not be pure over today's `Transcript`: section 5.1 (`hidden`, the vocabulary).
- `OffDefault` has no reason, and the page already shows it: the rule was dropped (section 5.2).
- No run-level detail view exists on the page: notes stay in the JSON (section 5.4).
- The first stop rule covered less than the gate: `gate_bypassed` replays `gate` (section 5.2).
- The executor exists before `Agent::run`: the caller mints the run id (section 5.5).
- `run` also lands on the `ops` stream: sections 5.5 and 10.
- A completion without tools needs a change in `llm.rs`: section 7.
- `zeta-agent` cannot build a case's node: the runners moved to `crates/zeta` (section 6.2).
- A cited gist did not exist, and `UAT.md` is not public: section 6.3's origins.
- The `expect` vocabulary could not express several first cases: `no_jobs`, `stopped`, `routes`
  and `as` (section 6.1); `cb_all_channels` restated as an end state.
- Setup ops and a local run share a transport: setup ops carry no run id (sections 6.1, 10).
- Its two questions for the operator: section 12.

On 2026-11-21 the draft was rebased onto `main` `990f6c6a`, after plan 41 (packet capture) and
plan 42 (alternative handlers) had landed. The plan was renumbered from 41 to 46 (43 to 45 are
spoken for in `TODO.md`), and part E was rewritten onto plan 42: the shared `protocol` key, the
`prefer` rank, `mode_ways`, `job_start` by signal, the `ways` policy word and the `identify`
skip rule were all removed, and with them the reviewer's findings about them. Another session
that read the draft against plan 42 and the plan 43 gist agreed with that cut and added three
points, all taken: handler ids join the vocabulary (sections 5.1, 8), a route can name several
handlers (call 14), and the split is put to the operator (section 12, question 3).
