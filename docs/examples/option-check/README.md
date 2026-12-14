# Run the option check example

An example mode row for `--modes-dir`. It checks a job start's `options` on a live node. The row
carries one option, `mark`, and its events name the value its start gave it.

## Before you start

- A built `zeta` binary, and `python3` on `PATH`.

## Steps

1. Start the node with this directory as its modes directory, and on `PATH` so the
   row's program is found:

   ```bash
   PATH="$PWD/docs/examples/option-check:$PATH" \
     zeta serve --modes-dir docs/examples/option-check
   ```

2. Check that the row is listed and ready:

   ```bash
   zeta modes list
   zeta modes show option_check
   ```

3. Start it with `option_check` and an option:

   ```json
   {"op": "job_start", "kind": "option_check", "source": "<source>",
    "center_hz": 100000000, "bandwidth_hz": 12500, "options": {"mark": "b"}}
   ```

On a host where `PATH` cannot be changed, name the program with the override variable
instead: `ZETA_HANDLER_OPTION_CHECK_PY="$PWD/docs/examples/option-check/option-check.py"`.

## Check the result

- `zeta modes list` shows `option_check` as `ready`; `unavailable` means the script
  was not found.
- The job's events read `mark` `b`.
- A second start with the same options is refused as a duplicate. A start with
  `mark: c` runs as a second job.

## What the example holds

| File | What it is |
|---|---|
| `option_check.json` | The mode row, one of a kind an operator gives `--modes-dir`. |
| `option-check.py` | The program the row runs, started as its README says. |

## Related

- [Run a second decoder](../../how-to/run-a-second-decoder.md): what a mode row holds.
