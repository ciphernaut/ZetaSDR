# Sweep a span wider than one capture

Verified: test captures only

This page shows how to step a radio across a span wider than one capture with a `scan` job. The
scan paints one spectrum row per step: the survey of what is on a band before you decide what to
decode.

## Before you start

`source_list`: the source's `capabilities` hold the span. A source whose
`capabilities.sweep` is not `null` and holds the span (a KiwiSDR's waterfall) sweeps for itself,
with no lease and no retune. Rigid `holders` do not block a stepped scan: it starts and waits.

## Start

The band is the whole span, its centre and width; here 400-470 MHz.

```json
{"op":"job_start","kind":"scan","source":"<source>","center_hz":435000000,"bandwidth_hz":70000000,"deviation_hz":null,"sideband":null,"dwell_ms":null,"average":null,"bits":null,"method":null,"bin_hz":null,"audio_policy":null,"dwell_scale":null,"elastic":false,"replace":[],"handler":null,"needs":[],"beside":null,"choose":null}
```

`dwell_ms` and `average` at `null` give the fastest sweep (20 ms a step, no averaging), which
catches a burst. `"average":16` shows a weak steady carrier and still revisits every step each
sweep; `"dwell_ms":250` sees a faint steady signal in one dwell and sweeps slowly.

## Check the result

`job_context` of the scan: `context.scan.method` is `stepped` or `source`,
`context.scan.timing.sweep_ms` is how long one sweep takes, and `waiting` is `null` while it sweeps. The page
draws the rows on the source's tab.

## Stop

`job_stop` on the scan.

## Troubleshooting

A stepped scan is secondary. Start a decoder, a pin or a set on the source as if the
scan were not there: the request is granted, and the scan waits with `context.scan.waiting`
naming the holder, then takes the source back by itself. Never stop or `replace` a scan to
decode. `bits` (a lossy depth for a coarse occupancy survey) does not give way and is refused
while anything else holds the source. A row's `masked` ranges are no data, not low power.
