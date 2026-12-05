# Sweep a span wider than one capture

Verified: test captures only

This page steps a radio across a span wider than one capture window, with a `scan` job.

The scan paints one spectrum row per step. It surveys what is on a span before you choose what to
decode. [Scan a span](scan-a-span.md) holds the options and the details.

## Before you start

- `source_list`: the source's `capabilities` hold the span.
- A source whose `capabilities.sweep` is not `null`, and holds the span, sweeps for itself. A KiwiSDR's waterfall is one. It needs no lease and no retune.
- Rigid `holders` do not block a stepped scan: it starts and waits.

## Steps

1. Start the scan. Its band is the whole span: here 400-470 MHz, as its centre and width.

   ```json
   {"op":"job_start","kind":"scan","source":"<source>","center_hz":435000000,"bandwidth_hz":70000000,"deviation_hz":null,"sideband":null,"dwell_ms":null,"average":null,"bits":null,"method":null,"bin_hz":null,"audio_policy":null,"dwell_scale":null,"elastic":false,"replace":[],"handler":null,"needs":[],"beside":null,"choose":null}
   ```

2. Choose the look with `dwell_ms` and `average`, as in the table below.

| Setting | Look |
|---|---|
| `dwell_ms` and `average` at `null` | The fastest sweep, 20 ms a step, with no averaging. It catches a burst. |
| `"average":16` | Shows a weak steady carrier, and still revisits every step each sweep. |
| `"dwell_ms":250` | Sees a faint steady signal in one dwell, and sweeps slowly. |

## Check the result

`job_context` of the scan:

- `context.scan.method` is `stepped` or `source`;
- `context.scan.timing.sweep_ms` is how long one sweep takes;
- `waiting` is `null` while it sweeps.

The page draws the rows on the source's tab.

## Stop

`job_stop` on the scan.

## Troubleshooting

A stepped scan is secondary. Start a decoder, a pin or a set on the source as if the scan were not
there. The node grants the request. The scan waits, with `context.scan.waiting` naming the holder.
Then it takes the source back by itself. Never stop or `replace` a scan to decode.

| Symptom | Cause | Fix |
|---|---|---|
| A scan with `bits` is refused | `bits` (a lossy depth, for a coarse occupancy survey) does not give way. It is refused while anything else holds the source. | Free the source, or scan without `bits`. |
| A row has gaps of no power | A row's `masked` ranges are no data, not low power | Read two consecutive sweeps. See [Two grids and the masks](scan-a-span.md#two-grids-and-the-masks). |

## Related

- [Scan a span](scan-a-span.md): every option of a scan.
- [Glossary: span](../reference/glossary.md#span).
