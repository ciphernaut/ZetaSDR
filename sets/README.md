# Set files

This page gives the format of a set file. A set file names the jobs of a daily setup, so that
one operation starts them and one stops them.

A set file names radio roles, never sources: the request maps each role to a source.

## Where set files live

- The node embeds the `*.json` files here.
- It reads the operator's from `--sets-dir`. The default is `$XDG_CONFIG_HOME/zetasdr/sets`, else
  `~/.config/zetasdr/sets`.
- An operator file with an embedded set's `id` replaces it.
- A serving node reads the operator's directory again whenever its files have changed, so an edit
  needs no restart.

| Command | Operation | What it does |
|---|---|---|
| `zeta sets` | `set_list` | Lists the sets |
| `zeta set start --set <id>` | `set_start` | Starts a set |
| `zeta set stop --set <id>` | `set_stop` | Stops a set |

"Starting a named set" in [OPERATING.md](../OPERATING.md) says how a start is decided. The recipes
[for the airband set](../docs/how-to/run-airband-data-links.md) and
[the AIS set](../docs/how-to/track-vessels-with-ais.md) work them through.

## The file

Every key is required unless marked optional, and an unknown key is refused.

- `id`: the set's id, `^[a-z][a-z0-9_]*$`.
- `name`: its name for people.
- `notes`: what it is for and what to know before starting it. The page and the agent read it.
- `radios`: the roles, in the order to show them. Each key is a role (`^[a-z][a-z0-9_]*$`),
  and its value is `{"note": "..."}` saying what radio the role needs, for example `a radio
  that captures 130.0-137.0 MHz at once (8 MHz)`. A role listed twice is an error.
- `speech_level` (optional): `auto` or `off`. It is the speech level that every member with
  vocoder speech starts with, unless the member names its own. Members of other job kinds are
  left alone. A set none of whose members has vocoder speech is broken. A member whose row this node
  lacks is not counted.
- `members`: at least one member. Each is a `job_start` or a `plan_start`, named by `op`,
  without `source`, `elastic` and `replace`.

A `job_start` member:

- `id`: the member's id within the set, `^[a-z][a-z0-9_]*$`, listed once. `--members` on a
  start names members by it.
- `radio`: one of the set's roles.
- `kind`: the job kind to start, a built-in job kind or a mode row's id. `spectrum`, `scan`,
  `identify` and `choose` cannot be set members.
- `center_hz`, `bandwidth_hz`: the band, in hertz.
- `deviation_hz`, `sideband`: as `job_start` takes them; `null` for the kind's default.
- `options` (optional): the row's `decoder.options`, as `job_start` takes them. The member
  starts with them; a job already running them is the member's job (`existing`), and one
  running other values is not. Absent, each option takes its default.
- `params` (optional): a `watch` member's params for its `detect` node (`modes`, `persist_ms`,
  `hold_ms` and the rest). No other kind takes it, and it must not carry `prefer`.
- `audio_policy` (optional): for a kind with several voices (`dmr_decode`), what the main audio
  stream carries; absent is `first_active`. On a kind with one voice it breaks the set.
- `speech_level` (optional): `auto` or `off`, for a kind whose row levels its vocoder speech
  (`dmr_decode`, `p25_decode`, `m17_decode`). It wins over the set's. Absent, it is the set's,
  else the row's. On any other kind it breaks the set.

A `plan_start` member:

- `id`, `radio`, `kind`, `deviation_hz`, `sideband`: as above.
- `plan`: a channel plan's id, from `channel_plans`.
- `channels`: the plan's channel numbers to start, or `null` for every channel.
- `group` (optional): a group id of the plan (`lower40_voice`), in place of `channels`. Give
  `channels` or `group`, not both. An unknown group breaks the set, naming the plan's groups.
- `attach`: a kind to attach to each started job (`transcribe`), or `null`.
- `language`: the attached transcriber's language, or `null`.
- `speech_level` (optional): as on a `job_start` member.

## An example

`ais.json`, two decoders in one capture of one radio:

```json
{
  "id": "ais",
  "name": "AIS vessel traffic",
  "notes": "AIS on both channels in one capture of one radio.",
  "radios": {
    "radio": {"note": "a radio that captures 161.9625-162.0375 MHz at once (75 kHz)"}
  },
  "members": [
    {"id": "ais", "radio": "radio", "op": "plan_start", "plan": "ais_vhf", "channels": null,
     "kind": "ais_decode", "deviation_hz": null, "sideband": null, "attach": null,
     "language": null}
  ]
}
```

## When a file is wrong

Loading never stops the node. A file that does not parse or validate is listed `broken` by
`set_list`, with a `reason` of the form `<field>: <error>` (`members[0].params.hold_ms: ...`,
`members[1].radio: unknown role second`). A broken operator file that meant to replace an
embedded set leaves that set in force and is listed beside it as `<id>@<file name>`.

A member is checked at load as its operation checks it, with two exceptions that wait for the
start. One is a kind this node has no row for; the other is a row whose program is missing.
Neither breaks the set. That member is refused when the set starts, and the rest start.
