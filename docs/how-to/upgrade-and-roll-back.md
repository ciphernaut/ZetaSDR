# Upgrade and roll back

This page moves a node to a newer build, and back to the build before it if the new one fails.

## Before you start

- A node built from source and installed as `~/.local/bin/zeta`, as in [Install a node](install.md).
- Room for a copy of the state directory. [The state directory](../reference/state-directory.md#what-to-back-up) says what it holds.
- For a federated link: the build for the other node too. Upgrade both ends together, as
  [Federate two nodes](federate-two-nodes.md#upgrade-both-ends-together) explains.

## What a rollback barrier is

A rollback barrier is a build that writes state an older build cannot read. After it has run, the
build before it can lose jobs or refuse files. For example, an older build skips a job record
with a field it does not know. It prints `zeta: warning: unreadable job record <file>`, and that
job does not resume.

`CHANGELOG.md` marks each barrier with the label `**Rollback barrier:**`. The entry says what
an older build does with the new state, and what to clear before you roll back.

## Upgrade

1. Fetch the new code: `git fetch`.
2. Read the new `CHANGELOG.md` entries: `git diff HEAD origin/main -- CHANGELOG.md`.
3. Note each entry labelled `**Rollback barrier:**`.
4. Do each `Deploy:` step, such as installing a newer external program.
5. Keep the running binary: `cp ~/.local/bin/zeta ~/.local/bin/zeta.previous`.
6. Build the new one: `git pull`, then `cargo build --release -p zeta`.
7. Stop `zeta serve`, for example `sudo systemctl stop zetasdr`.
8. Back up the state directory: `cp -a ~/.local/state/zetasdr ~/zetasdr-state-$(date +%F)`.
9. Install the new binary: `install -m 755 target/release/zeta ~/.local/bin/zeta`.
10. Start `zeta serve` again.

A `Deploy:` step names what the new build needs outside itself, such as a newer external
program. Every build between two releases prints the same `zeta --version`, so read the
`CHANGELOG.md` diff, not the version number.

## Check the result

- The start prints no `zeta: warning:` line.
- `zeta job list` shows the jobs that ran before the upgrade, `running` again.
- `zeta source list` shows no `fault` on a source that had none.

## Roll back

When no rollback barrier lies between the two builds:

1. Stop `zeta serve`.
2. Put the previous binary back: `install -m 755 ~/.local/bin/zeta.previous ~/.local/bin/zeta`.
3. Start `zeta serve`.

When a rollback barrier lies between them, do what its entry says before step 1, such as
clearing the jobs it names. If you cannot, restore the backup instead:

1. Stop `zeta serve`.
2. Move the newer state aside: `mv ~/.local/state/zetasdr ~/.local/state/zetasdr.newer`.
3. Restore the backup: `cp -a ~/zetasdr-state-<date> ~/.local/state/zetasdr`.
4. Put the previous binary back, then start `zeta serve`.

> [!WARNING]
> A restored backup loses everything since the backup: new jobs, stored captures, packet files
> and log lines. Keep the newer state aside until you no longer need it.

## Troubleshooting

| Symptom | Cause | Fix |
|---|---|---|
| `zeta: warning: unreadable job record <file>` at the start | An older build met a job record from a newer one | Restore the backup, or go forward to the newer build. |
| `zeta: warning: unreadable job record <file>: format N newer than supported M` | A job record is in a newer format | As above. The node leaves the file on disk. |
| `zeta serve (pid N) already owns <dir>` | The old `zeta serve` still runs | Stop it, then start the new one. |
| A mode is `unavailable` with `<program> <version> is older than <least>` | The new build needs a newer external program | Install it, as the `Deploy:` step says, then restart. |

## Related

- [The state directory](../reference/state-directory.md): every file, the resume order and what to back up.
- [CHANGELOG.md](../../CHANGELOG.md): the changes of each build, its rollback barriers and its `Deploy:` steps.
- [Install a node](install.md): the first build.
- [Troubleshoot a node](troubleshoot.md): the lines a node prints, and what to do about each.
