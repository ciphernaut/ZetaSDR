# Model bench: Implementation Plan (plan 55)

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** One command runs the node's agent requests and typed decision questions across a list of models and guide wordings, on any OpenAI-style endpoint, and prints a comparison.

**Architecture:** `scripts/agent-check.py` stays the entry point and keeps today's single-model behaviour. Four new standard-library modules beside its data files hold the bench: profiles and planning, the decision adapters, the case generator and the report. The node changes in two small places: `zeta ask --guide-file` and `zeta modes check --keep`.

**Tech Stack:** Python 3 standard library only (run with `python3 -I`); Rust 1.97 for the two CLI flags; the fake LLM in `zeta-agent` (`test-fake`) for the Rust tests.

**Spec:** `docs/superpowers/specs/2026-12-07-model-bench-design.md`. Every task reads the spec section it names.

**Models per task:** Tasks 1, 2 and 6 read existing Rust or the classifier's output and need a strong model. Tasks 3, 4, 5, 7 and 8 have complete briefs and suit a mid-tier model.

## Global Constraints

- Public repository: roles, not host names ("the field host", `field-host`). No real endpoint URL, port, model list or model-manager route in a tracked file. Examples use `http://llm-host:8080` and made-up ids such as `example-12b`.
- A key is never written to a profile file, a results file or the output. Profiles name the environment variable (`key_env`), never the key.
- Python: standard library only; every module runs under `python3 -I`. Modules live in `scripts/agent-check/` and are imported after `sys.path.insert(0, os.path.join(REPO, "scripts", "agent-check"))`.
- A run without `--models` behaves and writes exactly as today. `--compare` is unchanged except that it refuses a bench results file.
- No silent skips: a cell a model cannot run is recorded as `"na": "<reason>"`.
- The bench swaps models only through `--ensure-cmd`; it calls no model-manager route itself.
- `OPERATING.md` and `skills/zetasdr/SKILL.md` are generated: regenerate with `cargo run -q -p zeta -- operating-guide > OPERATING.md` and `... --skill > skills/zetasdr/SKILL.md` when a flag they print changes.
- Tests: per task, only its own tests and neighbours. `scripts/gates.sh` at the end. Use a private `CARGO_TARGET_DIR`.
- Until Task 5's first step is done, no code maps a `noul` answer to true or false.

## Review Focus

1. **The ensure command fails for one model mid-run.** The run records that model's cells as `na` with the command's last output line, keeps the results so far, and goes on to the next model. (Test in Task 4.)
2. **A thinking model returns empty content in the chat arm.** The cell is a failure with reason `empty content`, not a crash or a JSON error. (Test in Task 5.)
3. **A model id with spaces or shell characters reaches the ensure command.** The id arrives as one argument, with no shell involved. (Test in Task 3.)
4. **A decision answer lacks a field or its probabilities.** The field scores as wrong with reason `missing field <name>`; the other fields still score. (Test in Task 5.)
5. **The run is interrupted with Ctrl-C.** The results file on disk is valid JSON holding every finished cell, and the scratch node is stopped. (Test in Task 4.)

---

### Task 1: `zeta ask --guide-file`

Spec: "Guide styles".

**Files:**
- Modify: `crates/zeta/src/cli.rs` (`AskArgs`, near line 1223)
- Modify: `crates/zeta/src/ask.rs` (both branches that pass `&md` to `drive`, near lines 61 and 113)
- Test: `crates/zeta/tests/ask.rs`
- Regenerate: `OPERATING.md`, `skills/zetasdr/SKILL.md` if they print `ask`'s flags

**Interfaces:**
- Produces: `zeta ask --guide-file FILE`. The file's text replaces the operating guide for the system prompt and the tool notes, with and without `ZETA_NODE`. A file that cannot be read exits non-zero with `--guide-file <path>: <io error>` on stderr, before any model request.

- [ ] **Step 1: Write the failing tests** in `crates/zeta/tests/ask.rs`, following that file's existing fake-LLM tests. `FakeLlm.requests` holds each request body.

```rust
// A guide whose `## Rules` holds MARKER_RULE and whose `## Operations` has
// `### source_list` followed by MARKER_NOTE.
#[tokio::test]
async fn a_guide_file_replaces_the_prompt_and_the_tool_notes() {
    // run `zeta ask --guide-file <file> "list the sources"` against the fake
    let first = fake.requests.lock().unwrap()[0].clone();
    assert!(first["messages"][0]["content"].as_str().unwrap().contains("MARKER_RULE"));
    let tool = first["tools"].as_array().unwrap().iter()
        .find(|t| t["function"]["name"] == "source_list").unwrap();
    assert!(tool["function"]["description"].as_str().unwrap().contains("MARKER_NOTE"));
}

#[tokio::test]
async fn a_guide_file_wins_over_a_serving_nodes_guide() { /* same asserts, with ZETA_NODE set */ }

#[test]
fn a_missing_guide_file_fails_before_any_request() {
    // exit code != 0; stderr contains "--guide-file" and the path; fake.requests is empty
}
```

- [ ] **Step 2: Run them and see them fail**

Run: `cargo test -p zeta --test ask -- guide_file`
Expected: FAIL, `unexpected argument '--guide-file'`.

- [ ] **Step 3: Add the flag and use it.** In `AskArgs`: `#[arg(long, value_name = "FILE")] pub guide_file: Option<PathBuf>`, doc comment "Use this file as the operating guide (the system prompt and the tool notes) instead of the node's". In `ask.rs`, read the file once at the top of the command and use its text in place of `md` in both branches.

- [ ] **Step 4: Run the tests and see them pass**

Run: `cargo test -p zeta --test ask`
Expected: PASS, including the file's existing tests.

- [ ] **Step 5: Regenerate the guides and check them**

Run: `cargo run -q -p zeta -- operating-guide > OPERATING.md && cargo run -q -p zeta -- operating-guide --skill > skills/zetasdr/SKILL.md && cargo run -q -p zeta -- operating-guide --check`
Expected: exit 0.

- [ ] **Step 6: Commit** (`Ask: --guide-file runs the agent on another operating guide`).

---

### Task 2: `zeta modes check --keep DIR`

Spec: "Case kinds", "Where the signals come from".

**Files:**
- Modify: `crates/zeta/src/cli.rs` (`ModesCmd::Check`, near line 1019)
- Modify: `crates/zeta/src/modes_check.rs` (`Ctx`, `run_in_scratch` near line 384, `capture` near line 502)
- Test: `crates/zeta/src/modes_check.rs` (its `tests` module) or `crates/zeta/tests/cli.rs`, whichever already runs `modes check`

**Interfaces:**
- Produces: `zeta modes check [ID] --keep DIR`. For each mode whose test ran on a capture, `DIR` holds `<mode-id>.sigmf-data` and `<mode-id>.sigmf-meta`, copied before the scratch directory is removed, whether the check passed or failed. `DIR/kept.json` is a list of `{"mode": "<id>", "meta": "<mode-id>.sigmf-meta", "center_hz": <u64>, "synthesised": <bool>}`, sorted by mode. `DIR` is created if absent. A mode without a capture-based test has no entry.

- [ ] **Step 1: Write the failing test**

```rust
#[tokio::test]
async fn keep_leaves_each_checked_modes_capture() {
    // run the check for one fast mode with a synthesised test (pick it from modes/*.json)
    // with keep = Some(dir)
    assert!(dir.join(format!("{id}.sigmf-data")).is_file());
    assert!(dir.join(format!("{id}.sigmf-meta")).is_file());
    let kept: Vec<Value> = serde_json::from_slice(&std::fs::read(dir.join("kept.json")).unwrap()).unwrap();
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0]["mode"], id);
    assert_eq!(kept[0]["synthesised"], true);
    assert!(kept[0]["center_hz"].as_u64().unwrap() > 0);
}
```

- [ ] **Step 2: Run it and see it fail** (`cargo test -p zeta keep_leaves_each_checked_modes_capture`; FAIL to compile, no `keep`).

- [ ] **Step 3: Implement.** Add `keep: Option<PathBuf>` to the CLI variant and to `Ctx`. After `run_test` returns and before `remove_scratch`, copy the capture pair `capture()` produced or pointed at. Write `kept.json` once, when the run ends.

- [ ] **Step 4: Run the test and the file's neighbours** (`cargo test -p zeta modes_check`; PASS).

- [ ] **Step 5: Commit** (`Modes check: --keep leaves each mode's test capture in a directory`).

---

### Task 3: Profiles, styles, listing and the run plan

Spec: "Model profiles", "Listing what an endpoint has", "Swapping models", "Guide styles", "Sizing a run".

**Files:**
- Create: `scripts/agent-check/bench_profiles.py`
- Create: `scripts/agent-check/models.example.json`
- Create: `scripts/agent-check/ensure-example.sh`
- Modify: `scripts/agent-check.py` (`parse_args`, `main`, `self_test`, the docstring)

**Interfaces:**
- Produces, in `bench_profiles.py`:
  - `class BenchError(Exception)`: a usage error; `main` prints `agent-check: <message>` and exits 2.
  - `load_profiles(path) -> list[dict]`. Each: `{"id": str, "url": str, "key_env": str, "llm": {"thinking": bool, "max_tokens": int | None}, "decide": {"protocol": "decision" | "systemone", "model": str, "path": str | None} | None, "skip": {kind: reason}}`. Defaults: `url` from `ZETA_LLM_URL`, `key_env` `"ZETA_LLM_KEY"`, `thinking` False, `max_tokens` None. `BenchError` on: not a list, a missing or duplicate `id`, an unknown key (named), a `protocol` outside the two, a key that looks like a secret field (`key`, `api_key`, `token`).
  - `single_profile() -> list[dict]`: the one profile for a run without `--models`, from `ZETA_LLM_MODEL`.
  - `check_style(text) -> int`: the number of `### ` headings under `## Operations`. `BenchError("style lacks section ## Rules")` or `"... ## Operations"` when absent.
  - `load_styles(dir | None) -> list[dict]`: `[{"name": "default", "path": None, "notes": None}]` first, then one per `*.md` sorted by name, `name` the file stem. `BenchError` on a file named `default.md`.
  - `ensure_argv(cmd, model) -> list[str]`: `shlex.split(cmd)` with `{model}` replaced inside each argument. `BenchError` when no argument contains `{model}`.
  - `list_models(url, key | None, get=http_get) -> list[str] | None`: ids from `GET <base>/v1/models`, resolved as `route(url, "models")`; `None` when the route answers 404.
  - `route(url, leaf) -> str`: mirrors `LlmConfig::endpoint` in `crates/zeta-agent/src/llm.rs`: strip a trailing `/chat/completions`, ensure one `/v1`, append `leaf`.
  - `starter_profiles(ids) -> list[dict]`: `{"id": id, "llm": {"thinking": false}}` per id.
  - `plan(profiles, styles, cases, runs, kinds) -> list[dict]`: blocks in model-major order. Each block: `{"model": profile, "ensure": <id to ensure>, "kind": "agent" | "decide", "cells": [...]}`. An agent cell: `{"style", "case", "runs": runs}`. A decide cell: `{"arm": "decide" | "chat" | "dsp", "case"}`. A profile with `skip[kind]` or, for the `decide` arm, no `decide` block, yields cells carrying `"na": reason`. The `dsp` arm appears once, in a block with `"model": None`.
  - `duration(plan, timeout_s) -> (cells, worst_case_seconds)`.
- New flags in `agent-check.py`: `--models FILE`, `--styles DIR`, `--ensure-cmd CMD`, `--kinds a,b`, `--only-models a,b`, `--only-styles a,b`, `--list-models`, `--make-profiles FILE`, `--report FILE`, `--make-decide-cases DIR`, `--from-capture FILE`, `--mode ID`. Later tasks wire the last four.

- [ ] **Step 1: Write the failing self-test cases.** Add `self_test()` to `bench_profiles.py`, returning the number of failures, and call it from `agent-check.py`'s `self_test`. Cases:

```python
# profiles
ok(load(<two valid entries>)[0]["key_env"] == "ZETA_LLM_KEY")
raises(load, [{"id": "a"}, {"id": "a"}], "duplicate id a")
raises(load, [{"id": "a", "api_key": "x"}], "api_key")
raises(load, [{"id": "a", "decide": {"protocol": "other", "model": "a"}}], "protocol")
# styles
ok(check_style("# T\n## Rules\nr\n## Operations\n### a\nx\n### b\ny\n") == 2)
raises(check_style, "# T\n## Operations\n### a\n", "## Rules")
# ensure: Review Focus 3
ok(ensure_argv("swap --to {model}", "a b;rm") == ["swap", "--to", "a b;rm"])
raises(ensure_argv, ("swap", "m"), "{model}")
# routes
ok(route("http://h:1", "models") == "http://h:1/v1/models")
ok(route("http://h:1/v1/chat/completions", "decision") == "http://h:1/v1/decision")
# plan: model-major, na cells, one dsp block
p = plan([A_with_decide, B_no_decide_skip_agent], [default, terse], [agent1, decide1], 3, {"agent", "decide"})
ok([b["ensure"] for b in p if b["model"]] == ["A", "A-decide", "B"])
ok(cell(p, "B", "agent")["na"] == "no tool calling")
ok(cell(p, "B", "decide", arm="decide")["na"] == "no decision protocol in the profile")
ok(sum(1 for b in p if b["model"] is None) == 1)
```

- [ ] **Step 2: Run it and see it fail** (`python3 -I scripts/agent-check.py --self-test`; FAIL, no module `bench_profiles`).

- [ ] **Step 3: Implement `bench_profiles.py`** to the interfaces above.

- [ ] **Step 4: Wire `--list-models` and `--make-profiles`** in `main`. `--list-models` prints one line per id per endpoint, `*` before ids the profile file covers, and `no /v1/models route at <url>` for `None`. `--make-profiles FILE` writes `starter_profiles` as indented JSON and exits 2 with `<FILE> exists` if the file is there. More than one profile without `--ensure-cmd` exits 2 with `several models need --ensure-cmd 'CMD {model}', or --only-models to run one`.

- [ ] **Step 5: Write `models.example.json`** (three made-up ids: one plain, one with a `decision` block, one with `systemone` and `"skip": {"agent": "no tool calling"}`) **and `ensure-example.sh`**: a POSIX shell script taking the model id as `$1`, posting to `"$LLM_MANAGER/ensure/$1"` and polling `"$LLM_MANAGER/status"` until it reports the id healthy, with `LLM_MANAGER` defaulting to `http://llm-host:8080/manager`. Its header comment says it is an example for one kind of manager and names the two things to change.

- [ ] **Step 6: Run the self-test and see it pass** (`python3 -I scripts/agent-check.py --self-test`; exit 0).

- [ ] **Step 7: Commit** (`Agent check: model profiles, guide styles, model listing and the run plan`).

---

### Task 4: Agent cells across the matrix

Spec: "Swapping models", "Guide styles", "Results and the report" (the file, not the report).

**Files:**
- Modify: `scripts/agent-check.py` (`ask`, `base_env`, `run_once`, `run_all`, `compare`, `self_test`)
- Create: `scripts/agent-check/styles/terse.md`, `scripts/agent-check/styles/examples.md`

**Interfaces:**
- Consumes: Task 1's `--guide-file`; Task 3's `load_profiles`, `single_profile`, `load_styles`, `plan`, `duration`, `ensure_argv`, `list_models`.
- Produces:
  - `ask(node, case, timeout, max_turns, profile=None, style=None)`: adds `--llm-thinking` when `profile["llm"]["thinking"]`, `--llm-max-tokens N` when set, `--guide-file PATH` when `style["path"]`.
  - `run_bench(args) -> int`: runs the plan and writes the bench results file after every cell.
  - The bench results file: `{"format": "bench", "zeta", "started", "runs", "max_turns", "timeout_s", "styles": [{"name", "notes"}], "cells": [...], "seconds"}`. An agent cell: `{"model", "style", "kind": "agent", "case", "passes", "runs": [{"pass", "seconds", "turns", "reason", "reason_kind"}]}` or `{..., "na": reason}`. `reason_kind` is one of `call_cut_off`, `no_tool_call`, `token_budget`, `turn_limit`, `timeout`, `end_state`, `other`.
  - `run_block_hook`: `run_bench` calls `run_decide_block(block, args, out)` for decide blocks; this task defines it as a stub that marks each cell `"na": "decision cases are not built yet"`, and Task 6 replaces it.

- [ ] **Step 1: Write the failing self-test cases** in `agent-check.py`'s `self_test`, with the node and model replaced by injected functions (`run_bench` takes `run_cell=` and `run_ensure=` for the test):

```python
# ask flags
ok(ask_argv(case, 32, profile(thinking=True, max_tokens=8192), style("terse", "/s/terse.md"))
   [-7:-1] == ["--llm-thinking", "--llm-max-tokens", "8192", "--guide-file", "/s/terse.md", ...])
# Review Focus 1: a failing ensure marks that model na and the run goes on
out = bench(models=[A, B], run_ensure=fails_for("A", "manager: no such model"))
ok(all(c["na"] == "ensure failed: manager: no such model" for c in cells(out, "A")))
ok(all("passes" in c for c in cells(out, "B")))
# Review Focus 5: an interrupt leaves a valid file with the finished cells
out = bench(models=[A], run_cell=raises_keyboard_interrupt_on(3))
ok(len(json.load(open(out_path))["cells"]) == 2 and node_stopped)
# compare refuses bench files
ok(compare_code(bench_file, bench_file) == 1 and "bench results" in compare_text)
# no --models: today's file shape, byte for byte keys
ok(set(single_run_output) == {"zeta", "model", "started", "runs", "max_turns", "timeout_s", "cases", "seconds"})
```

- [ ] **Step 2: Run it and see it fail** (`python3 -I scripts/agent-check.py --self-test`).

- [ ] **Step 3: Implement.** `base_env` takes the profile and sets `ZETA_LLM_URL`, `ZETA_LLM_MODEL` and, when the variable `key_env` names is set, `ZETA_LLM_KEY` from it. `run_all` keeps today's path when `--models` is absent and calls `run_bench` otherwise. `run_bench` applies `--only-models`, `--only-styles`, `--only` and `--kinds` before planning; a name in a filter that matches nothing is a `BenchError` naming it. Before the first cell `run_bench` prints the cell count and worst-case duration, the warning for each profile id its endpoint does not list, and, when an ensure command is given, `the endpoint's model is about to change`. The ensure command runs with `subprocess.run(argv, capture_output=True, text=True, timeout=900)`. `KeyboardInterrupt` is caught around the cell loop: write the file, stop the node, exit 130. At the end print `last model asked for: <id>`.

- [ ] **Step 4: Write the two starter styles.** Start each from the generated `OPERATING.md`, keeping the heading structure (`## Rules`, `## Errors`, `## Field craft`, `## Operations`, `### <op>`). `terse.md`: each rule as one imperative sentence, no rationale, notes only for the operations the eleven agent cases use. `examples.md`: the generated rules, each followed by one worked call as JSON. Both must pass `check_style`.

- [ ] **Step 5: Run the self-test and see it pass.**

- [ ] **Step 6: Commit** (`Agent check: the agent cases across models and guide styles, with a bench results file`).

---

### Task 5: The decision adapters and the chat arm

Spec: "The two decision protocols", "Case kinds" (the arms).

**Files:**
- Create: `scripts/agent-check/bench_decide.py`
- Modify: `scripts/agent-check.py` (`self_test` calls `bench_decide.self_test()`)
- Modify: `docs/superpowers/specs/2026-12-07-model-bench-design.md` (close the open item)

**Interfaces:**
- Consumes: `route`, `BenchError` from Task 3.
- Produces, in `bench_decide.py`:
  - `INSTRUCTIONS = "Answer each question about the state below; use only what it says."`
  - `SO_MAX_QUESTIONS = 64`, `SO_MAX_CHOICES = 26`, `SO_MAX_LEVELS = 10`.
  - A compact field: `{"type": "enum", "choices": [...], "description"}`, `{"type": "boolean", "description"}`, or `{"type": "integer", "minimum", "maximum", "description"}`.
  - `decision_request(model, state, fields) -> dict`: `{"model", "instructions": INSTRUCTIONS, "schema": fields, "contexts": [state], "return_probs": True}`.
  - `decision_answers(resp, fields) -> dict[name, {"value", "probability"} | {"missing": True}]`: reads `resp["results"][0]["fields"]`.
  - `systemone_request(model, state, fields) -> dict`: `{"model", "state": INSTRUCTIONS + "\n\n" + state, "questions": {...}, "chat_template_kwargs": {"enable_thinking": False}}`; enum → `{"type": "choice", "instructions": description, "criteria": {choice: None, ...}}`, boolean → `{"type": "noul", "instructions": description}`, integer → `{"type": "score", "instructions": description, "criteria": [str levels]}`. `BenchError` naming the field when a limit above is exceeded.
  - `systemone_answers(resp, fields) -> dict` in the same shape; the probability is the answer's `confidence` when present, else the top probability.
  - `json_schema(fields) -> dict`: a strict object schema, every field required, `additionalProperties` false.
  - `chat_request(model, state, fields, thinking, max_tokens) -> dict`: system `INSTRUCTIONS`, user `state`, `response_format` `{"type": "json_schema", "json_schema": {"name": "decision", "schema": ..., "strict": True}}`, `temperature` 0, `max_tokens` (default 512, or 8192 with thinking), and `chat_template_kwargs: {"enable_thinking": False}` only when `thinking` is False.
  - `chat_answers(resp, fields) -> dict`: values with `"probability": None`; `BenchError("empty content")` on empty content, `BenchError("unparseable: <first 80 chars>")` on bad JSON.
  - `run_arm(arm, profile, case, post=post_json) -> {"correct": bool, "fields": {name: {"value", "probability", "correct"}}, "seconds": float, "reason": str | None}`: every field in `case["expect"]` must match for `correct`; a missing field gives reason `missing field <name>`; a `BenchError` or HTTP error gives `correct` False with its message as reason. For `arm == "dsp"`, values come from `case["dsp"]` with no request.
  - `post_json(url, body, key | None, timeout=120) -> dict`.

- [ ] **Step 1: Settle which way `noul` points, on a live endpoint.** This needs a `systemone` model; ask the operator which endpoint to use if none is configured. Send one request with two `noul` questions over the state `The door is open.`: "Is the door open?" and "Is the door closed?". Record both numbers. Replace the spec's "Open, to settle" item with the finding, as one of: `noul` is the probability of yes; `noul` is the probability of no; or the model answers both alike, in which case the boolean mapping reads `probabilities` only and a `noul` without them is `missing`. Commit the spec change (`Spec: which way a noul answer points`).

- [ ] **Step 2: Write the failing self-test cases** in `bench_decide.self_test()`. Start a `http.server` in a thread that answers `/v1/decision`, `/v1/systemone` and `/v1/chat/completions` from canned bodies, and use these fields throughout: `mode` (enum `nfm_voice`, `aprs`, `unknown`), `voice` (boolean), `level` (integer 0 to 9).

```python
# translation
ok(systemone_request("m", "S", F)["questions"]["mode"]["criteria"] == {"nfm_voice": None, "aprs": None, "unknown": None})
ok(systemone_request("m", "S", F)["state"].startswith(INSTRUCTIONS + "\n\nS"))
raises(systemone_request, ("m", "S", {"x": enum_of(27)}), "x")
raises(systemone_request, ("m", "S", {"x": integer(0, 10)}), "x")
ok("chat_template_kwargs" not in chat_request("m", "S", F, True, None))
ok(chat_request("m", "S", F, False, None)["chat_template_kwargs"] == {"enable_thinking": False})
# answers, both protocols, against the fake endpoint
r = run_arm("decide", decision_profile, case_expecting(mode="nfm_voice"))
ok(r["correct"] and abs(r["fields"]["mode"]["probability"] - 0.97) < 1e-9)
r = run_arm("decide", systemone_profile, case_expecting(mode="nfm_voice", voice=True))
ok(r["correct"])            # with the mapping Step 1 found
# Review Focus 4: a missing field
r = run_arm("decide", decision_profile_missing_voice, case_expecting(mode="nfm_voice", voice=True))
ok(not r["correct"] and r["reason"] == "missing field voice" and r["fields"]["mode"]["correct"])
# Review Focus 2: empty content from a thinking model
r = run_arm("chat", chat_profile_empty_content, case_expecting(mode="nfm_voice"))
ok(not r["correct"] and r["reason"] == "empty content")
# dsp arm: no request
r = run_arm("dsp", None, dict(case_expecting(mode="aprs"), dsp={"mode": "unknown"}), post=must_not_be_called)
ok(not r["correct"])
```

- [ ] **Step 3: Run it and see it fail.**

- [ ] **Step 4: Implement `bench_decide.py`.** The systemone route's leaf is `profile["decide"]["path"]` or `systemone`; the decision route's is `decision`.

- [ ] **Step 5: Run the self-test and see it pass.**

- [ ] **Step 6: Commit** (`Agent check: typed decisions on two protocols, a chat arm and the classifier's baseline`).

---

### Task 6: Decision cases: the generator and the runner

Spec: "Case kinds", "Where the signals come from".

**Files:**
- Create: `scripts/agent-check/bench_gen.py`
- Create: `scripts/agent-check/decide-cases.json` (generated, then committed)
- Modify: `scripts/agent-check.py` (`run_decide_block`, case loading, `main`)

**Interfaces:**
- Consumes: Task 2's `--keep` and `kept.json`; Task 5's `run_arm`; the `Node` class and `source_flags` in `agent-check.py`.
- Produces, in `bench_gen.py`:
  - `state_text(features: dict) -> str`: one stable rendering of `zeta classify`'s `features`: keys sorted, null values dropped, nested objects flattened as `outer.inner`, joined as `key value` with `, `. The same input always gives the same text.
  - `dsp_mode(classification: dict, modes: list[str]) -> str`: the mode id the classification's `choice` names when it is in `modes`, else `"unknown"`. Read `crates/zeta-core/src/choice.rs` and `crates/zeta-core/src/ops.rs` (`ClassifyResult`) for the shape.
  - `make_case(case_id, features, classification, expect_mode, modes) -> dict`: `{"id", "kind": "decide", "state", "fields": {"mode": {"type": "enum", "choices": modes + ["unknown"], "description": "Which decoder mode fits this signal best?"}}, "expect": {"mode": expect_mode}, "dsp": {"mode": ...}}`.
  - `make_cases(zeta, keep_dir, work) -> list[dict]`: for each `kept.json` entry, start a scratch node with the capture as a file source, wait until its ring holds two seconds, run `zeta classify` on the last two seconds at the capture's centre and width (explicit `--start-ns` and `--end-ns`), and build a case with id `decide-<mode>`. `modes` is every kept mode id, sorted.
  - `case_from_capture(zeta, meta_path, mode, modes, work) -> dict`: the same for one capture the operator names; id `decide-local-<stem>`.
- `agent-check.py`: `--make-decide-cases KEEP_DIR --zeta BIN --out FILE` writes the list and prints `N cases, M where the classifier's answer differs from the mode`. `--from-capture META --mode ID --cases FILE` appends one case to `FILE`, creating it. `--cases` may be given more than once; the lists are joined and a duplicate id is a `BenchError`. Without `--cases`, both tracked files are loaded.
- `run_decide_block(block, args, out)` replaces Task 4's stub: one `run_arm` per cell, appended as `{"model", "arm", "kind": "decide", "case", "correct", "fields", "seconds", "reason"}`; `model` is `None` for the `dsp` arm.

- [ ] **Step 1: Write the failing self-test cases** in `bench_gen.self_test()`:

```python
f = {"bandwidth_hz": 11000, "center_hz": 145175000, "snr_db": 21.5, "symbol_rate_baud": None,
     "ssb": {"sideband": "usb", "dial_hz": 1}}
ok(state_text(f) == "bandwidth_hz 11000, center_hz 145175000, snr_db 21.5, ssb.dial_hz 1, ssb.sideband usb")
ok(state_text(dict(reversed(list(f.items())))) == state_text(f))
c = make_case("decide-aprs", f, CLASSIFICATION_CHOOSING_APRS, "aprs", ["aprs", "pocsag"])
ok(c["fields"]["mode"]["choices"] == ["aprs", "pocsag", "unknown"] and c["dsp"] == {"mode": "aprs"})
ok(dsp_mode(CLASSIFICATION_WITH_NO_CHOICE, ["aprs"]) == "unknown")
```

Take the two canned classifications from a real `zeta classify` run on a kept capture, trimmed.

- [ ] **Step 2: Run it and see it fail.**

- [ ] **Step 3: Implement `bench_gen.py` and the wiring.**

- [ ] **Step 4: Generate the tracked cases.**

Run: `cargo run -q -p zeta -- modes check --keep "$CLAUDE_JOB_DIR/tmp/kept"` then `python3 -I scripts/agent-check.py --make-decide-cases "$CLAUDE_JOB_DIR/tmp/kept" --zeta target/debug/zeta --out scripts/agent-check/decide-cases.json`
Expected: at least 10 cases, and the summary line. Record the line's two numbers in the commit message. Check the file holds no observed frequency: every `center_hz` is one a mode's test row names.

- [ ] **Step 5: Run the self-test and see it pass.** It includes one new case: `run_decide_block` over the tracked cases, with `run_arm` injected, yields exactly one `dsp` cell per case with `"model": None`.

- [ ] **Step 6: Commit** (`Agent check: decision cases from the modes' own test signals, and the operator's captures as local cases`).

---

### Task 7: The report

Spec: "Results and the report".

**Files:**
- Create: `scripts/agent-check/bench_report.py`
- Modify: `scripts/agent-check.py` (`--report FILE` in `main`; `self_test`)

**Interfaces:**
- Consumes: the bench results file from Tasks 4 and 6.
- Produces: `report(results: dict) -> str`, four sections in this order, each under a line `== <title> ==`:
  1. `Agent cases`: a row per model, a column per style; a cell is `passes/total  mean_s` or `n/a`. Below it, per style, `notes: <n> of the operations have a note`.
  2. `Agent failures`: per case, lines `model / style: <reason_kind> ×<count>`; omitted when there are none.
  3. `Decision cases`: first the line `the classifier's first step does not name the mode on <M> of <N> cases`; then a row per model with columns `decide`, `chat`, each `correct/total  mean_s`, and for `decide` the mean probability on right answers and on wrong ones; then a `classifier` row from the `dsp` cells. When `M` is 0, add `this case set cannot show a model helping the classifier`.
  4. `Where a decision helped`: per model and arm, the case ids where `dsp` was wrong and the arm right, and the reverse.
  A results file without `"format": "bench"` raises `BenchError("not a bench results file")`.

- [ ] **Step 1: Write the failing self-test cases** over one canned results dict (two models, two styles, two agent cases, three decide cases, one `na` cell, one case where `dsp` is wrong and `decide` right):

```python
t = report(R)
ok("A" in t and "3/6" in t and "n/a" in t)
ok("the classifier's first step does not name the mode on 1 of 3 cases" in t)
ok("call_cut_off ×2" in t)
ok("decide-pocsag" in section(t, "Where a decision helped"))
ok("cannot show a model helping" in report(R_WITH_DSP_ALWAYS_RIGHT))
raises(report, OLD_FORMAT, "not a bench results file")
```

- [ ] **Step 2: Run it and see it fail.**
- [ ] **Step 3: Implement `bench_report.py`**; columns padded to the widest cell, plain ASCII apart from `×`.
- [ ] **Step 4: Run the self-test and see it pass.**
- [ ] **Step 5: Commit** (`Agent check: --report prints a bench as tables`).

---

### Task 8: Words, gates and the live check

**Files:**
- Modify: `scripts/agent-check.py` (the docstring: every new flag, the profile and case formats, one worked command line)
- Modify: `CHANGELOG.md`, `TODO.md`, `UAT.md`
- Modify: `.gitignore` (`scripts/agent-check/models.json`, `scripts/agent-check/*.local.json`, `scripts/agent-check/ensure.sh`)

- [ ] **Step 1: Update the docstring**, and make `--self-test` assert that every flag `parse_args` accepts appears in it.
- [ ] **Step 2: `CHANGELOG.md`**: the bench, `ask --guide-file`, `modes check --keep`.
- [ ] **Step 3: `TODO.md`**: the section "Models: a bench across models, guide wordings and decision modes (plan 55)" exists from the planning commit. Replace its "not built yet" line with what landed, and keep these gists: a models view on the page (name, status, picker), sized from the bench's results; a decision operation in the node, if decisions help the classifier; voice and later signals cases as new case kinds; Chrome's built-in model, parked by the operator on 2026-12-07; better guide styles as the standing research.
- [ ] **Step 4: `UAT.md`**, plan 55: (1) `--list-models` shows the endpoint's ids; (2) `--make-profiles` drafts a file; (3) a bench of two models × two styles × both case kinds finishes and `--report` prints all four sections; (4) a model with no decision protocol shows `n/a` in the `decide` column; (5) after the run the endpoint holds the model the ensure script restores.
- [ ] **Step 5: Run the gates.**

Run: `CARGO_TARGET_DIR="$CLAUDE_JOB_DIR/target" scripts/gates.sh`, then `bash scripts/public-check.sh` and `bash scripts/check-doc-links.sh`
Expected: all clean.

- [ ] **Step 6: Commit** (`Model bench: the docstring, the changelog, the open work and the acceptance checks`).
- [ ] **Step 7: The live check, with the operator's word.** A bench run swaps the endpoint's model several times. Ask before running it, then run UAT items 1 to 5 with the operator's untracked profile file and ensure script, and report the tables.
