# Register queries

This page gives the format of a register query file, and lists the queries the node embeds.

A licence register answers "who is licensed to transmit here". The questions the node asks one
are data: one JSON file per query under `registers/<provider>/`.

- The node embeds the files here.
- It reads the operator's from `--registers-dir DIR` (or `ZETA_REGISTERS_DIR`; no default), laid
  out the same way, `<provider>/<id>.json`.
- An operator file with an embedded query's provider and `id` replaces it.

The one provider today is `acma`, the Australian register, reached as a service the operator
attaches with `--knowledge-acma URL`. Its queries are in [acma](acma/).

## The file

Every key is required, and an unknown key is refused.

- `id`: the query's id. It must be the file's name without `.json`.
- `provider`: the provider's id. It must be the name of the directory the file is in.
- `name`: one line saying what the query returns.
- `call`: `execute_sql`, the only call a register query makes.
- `sql`: the query text. It starts with `SELECT` or `WITH`, holds no `;`, and marks each
  parameter as `{name}`.
- `params`: the parameters, each `{"name": ..., "kind": ...}`. A name is letters, digits and
  `_`. Every placeholder in `sql` is declared here, and every parameter declared here is used.
- `limit`: the most rows to return, 1 to 5000.
- `columns`: the column aliases the query must return, at least one. The provider's code reads
  the result by these names.

A parameter's `kind` says what can be substituted for it, and nothing else ever is:

- `number`: a finite number.
- `id`: a register id, `^[0-9A-Za-z/_.-]{1,64}$`, written into the query in single quotes.

## The `acma` queries

| Query | Returns | Parameters |
|---|---|---|
| `candidates` | Devices at a site whose licensed band overlaps the signal, inside a box around the station | `lo_hz`, `hi_hz`, `lat_min`, `lat_max`, `lon_min`, `lon_max`, `center_hz` |
| `area_devices` | Devices licensed for an area with no site, whose band overlaps the signal | `lo_hz`, `hi_hz` |
| `plan_span` | Spectrum plan segments a band overlaps, with their services and footnote text | `lo_hz`, `hi_hz` |
| `licence_related` | Every frequency on a licence | `licence_no` (an id) |
| `site_channels` | Every channel at a site, with its licence and holder | `site_id` (an id) |
| `link_far_end` | The other end of a point-to-point link from a site on a frequency | `site_id` (an id), `center_hz` |

`candidates` is the query that lists the licensed candidates. When it fails, the answer cannot
say "nothing licensed", only that the register did not answer.

A replacement keeps its query's `id`, parameters and `columns`, since the provider's code reads
the result by them. It changes the `sql`, for a register mirror with other table names, say.

## Checking

```bash
zeta --knowledge-acma URL registers check [PROVIDER] [--center-hz HZ] [--bandwidth-hz HZ]
```

`registers check` runs every query, the embedded ones and the operator's, against the attached
register. It uses sample values: a signal at 400.5 MHz, 1 MHz wide, unless the flags give another.
It prints one line for each query:

- `<provider>/<id>: ok <rows> rows <ms> ms`;
- `fail: <reason>`;
- `skipped: <reason>`.

It needs no radio and opens no node. It exits 0 only when nothing failed. A query that takes a
register id is skipped on a quiet band, where no `candidates` row gives one.

## When a file is wrong

A file can fail to parse, break a rule above or not match its path. The node then reports it at
startup as `zeta: registers: <file>: <field>: <error>; using the built-in register queries`. The
node runs on the embedded queries alone.
