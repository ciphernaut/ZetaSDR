# Run the option check example

An example mode row for `--modes-dir`: it checks a job start's `options` on a live node. The
mode row carries one option, `mark`, and its events name the value its start gave it.

A second mode row, `finish_check`, checks the `decoder.finish` block the same way. Its
program runs until the node asks it to finish, so a job's stop is answered by the
program's own clean exit.

## Before you start

- A built `zeta` binary, and `python3` on `PATH`.

## Steps

1. Make a test recording to serve as the source:

   ```bash
   cargo run -q -p zeta-source-file --features test-fixtures --example gen_tone -- scratch/fx
   ```

2. Start the node with this directory as its modes directory, and on `PATH` so the
   mode row's program is found:

   ```bash
   PATH="$PWD/docs/examples/option-check:$PATH" ZETA_SECRET=correct-horse-battery \
     zeta --state-dir scratch/opt --source-file tone=scratch/fx/tone.sigmf-meta \
       --modes-dir docs/examples/option-check serve --listen 7979
   ```

3. From a second shell, reach that node and check that the mode row is listed and ready:

   ```bash
   export ZETA_NODE=http://127.0.0.1:7979 ZETA_SECRET=correct-horse-battery
   zeta modes list
   zeta modes show option_check
   ```

4. Start the mode row with an option:

   ```bash
   zeta job start --kind option_check --source tone \
     --center-hz 100000000 --bandwidth-hz 12500 --option mark=b
   ```

5. Or start it with the row's second option, `stop_after_s`, and watch the run end
   by itself:

   ```bash
   zeta job start --kind option_check --source tone \
     --center-hz 100000000 --bandwidth-hz 12500 --option mark=b \
     --option stop_after_s=5
   zeta job list
   ```

6. Read the events back from the node. `zeta stream list` names the source's feed, the
   `event` stream whose `source` is `tone`; `zeta stream tail` collects its next frames
   (`--then-tail` is not supported with `--node`):

   ```bash
   zeta stream tail --stream <the feed's ID> --max-frames 3 --timeout-ms 5000
   ```

On a host where `PATH` cannot be changed, name the program with the override variable
instead: `ZETA_HANDLER_OPTION_CHECK_PY="$PWD/docs/examples/option-check/option-check.py"`.

## Check the result

- `zeta modes list` shows `option_check` as `ready`; `unavailable` means the script
  was not found.
- The job's events read `mark` `b`, one a second.
- A second start with the same options is refused as a duplicate. A start with
  `mark: c` runs as a second job.
- A start with `stop_after_s: 5` stops by itself once its second count is reached:
  `zeta job list` shows the record `stopped`, its context noting the run's end. The
  program exits 0 with its input still open, and the row's `ends` reads that exit as
  the run's own normal end, not a failure.

## What the example holds

| File | What it is |
|---|---|
| `option_check.json` | The mode row, one of a kind an operator gives `--modes-dir`. |
| `option-check.py` | The program the mode row runs, started as its README says. |
| `finish_check.json` | The finish check's mode row, run the same way. |
| `finish-check.py` | Its program, ended by an ask, not by its input's end. |

## Related

- [Run a second decoder](../../how-to/run-a-second-decoder.md): what a mode row holds.
