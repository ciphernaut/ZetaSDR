# Upgrade and roll back

This page moves a node to a newer build, and back to the build before it if the new one fails.

## Before you start

- A node built from source, as in [Install a node](install.md).
- Room for a copy of the state directory. [The state directory](../reference/state-directory.md#what-to-back-up) says what it holds.
- For a federated link: the build for the other node too. Upgrade both ends together, as
  [Federate two nodes](federate-two-nodes.md#upgrade-both-ends-together) explains.

Know your binary, your state directory (the node's `--state-dir`), and how you stop and start the
node. The steps name them as `$BIN` and `$STATE`:

| | Your own install | The deploy/pi service |
|---|---|---|
| Your binary, `$BIN` | `~/.local/bin/zeta` | `/usr/local/bin/zeta` |
| Your state directory, `$STATE` | `~/.local/state/zetasdr`, or the `--state-dir` you give | `/var/lib/zetasdr` |
| Stop the node | Ctrl-C in the terminal of `zeta serve` | `sudo systemctl stop zetasdr` |
| Start the node | Run `zeta serve` as before | `sudo systemctl start zetasdr` |
| Its lines | The terminal of `zeta serve` | `journalctl -u zetasdr` |

For your own install, set `BIN=~/.local/bin/zeta STATE=~/.local/state/zetasdr` in the shell.
For the service, set `BIN=/usr/local/bin/zeta STATE=/var/lib/zetasdr`, and put `sudo` before
each `cp`, `mv` and `install` below: root and the user `zetasdr` own those files.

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
5. Keep your binary: `cp "$BIN" "$BIN.previous"`.
6. Build the new one: `git pull`, then `cargo build --release -p zeta`.
7. Stop the node.
8. Back up your state directory: `cp -a "$STATE" "$STATE.backup-$(date +%F)"`.
9. Install the new binary: `install -m 755 target/release/zeta "$BIN"`.
10. Start the node.

A `Deploy:` step names what the new build needs outside itself, such as a newer external
program. Every build between two releases prints the same `zeta --version`, so read the
`CHANGELOG.md` diff, not the version number.

## Check the result

- The node's lines at its start hold no `zeta: warning:` line.
- With `ZETA_NODE` and `ZETA_SECRET` set, `zeta job list` shows the jobs that ran before, `running` again.
- `zeta source list` shows no `fault` on a source that had none.

## Roll back

When no rollback barrier lies between the two builds:

1. Stop the node.
2. Put the previous binary back: `install -m 755 "$BIN.previous" "$BIN"`.
3. Start the node.

When a rollback barrier lies between them, do what its entry says before step 1, such as
clearing the jobs it names. If you cannot, restore the backup instead:

1. Stop the node.
2. Move the newer state aside: `mv "$STATE" "$STATE.newer"`.
3. Restore the backup: `cp -a "$STATE.backup-<date>" "$STATE"`.
4. Put the previous binary back: `install -m 755 "$BIN.previous" "$BIN"`.
5. Start the node.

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
- [Install a node](install.md): the first build, and the deploy/pi service.
- [Troubleshoot a node](troubleshoot.md): the lines a node prints, and what to do about each.
