# Listen to UHF CB with transcription

Verified: live radio

This page shows how to listen on the Australian UHF CB plan (`uhf_cb_au`, 80 channels on two
interleaved 12.5 kHz rasters) with narrowband FM and a transcriber on each channel. `plan_start`
replaces the 80 `job_start` and 80 `job_attach` operations this setup once took.

## Before you start

`channel_plans`: `uhf_cb_au` is listed with `bandwidth_hz` 12 500. `source_list`: no
rigid `holders` outside 476.4-477.5 MHz, no other `pin`. For transcripts the node needs a speech
backend (`GET /stt/languages` answers; without one `plan_start` with `attach` is refused naming
the stage: start without `attach`).

## Pin the band

1 000 000 Hz at 476 918 750 Hz holds ch1 (476.425) to ch80 (477.4125) with the
capture centre in the guard band between ch60 and ch21, so no channel sits on the DC spike. The
B210 answers 1 024 000 Hz. The pin outlives the jobs: the radio stays on the band when they stop,
and one-shot commands restore it.

```json
{"op":"source_pin","source":"b210","center_hz":476918750,"bandwidth_hz":1000000,"replace":[]}
```

## Start the plan

One operation for every channel (or `channels` as a list of numbers, such as
`[6, 9, 20, 27]`).
`deviation_hz` 2500 for 12.5 kHz channels; `attach` `transcribe` with the default `en`.

```json
{"op":"plan_start","plan":"uhf_cb_au","channels":null,"kind":"fm_demod","source":"b210","deviation_hz":2500,"sideband":null,"attach":"transcribe","language":null,"replace":[]}
```

For part of the plan name one of its groups (`channel_plans` lists them with their channels)
in place of `channels`, never a typed list: `lower40_voice` is ch1-40 less the data channels 22
and 23, `upper40_voice` ch41-80 less the reserved 61-63, `voice` both, `repeater_outputs` ch1-8
and 41-48, `data` ch22 and 23. "Transcribe the lower 40":

```json
{"op":"plan_start","plan":"uhf_cb_au","channels":null,"group":"lower40_voice","kind":"fm_demod","source":"b210","deviation_hz":2500,"sideband":null,"attach":"transcribe","language":null,"replace":[]}
```

Read all four lists of the answer: `started` (each with `attached` or an `attach_error`),
`existing` (left alone), `refused` (that channel's error; the rest went on) and `warnings`
(repeat them to the operator: the speech daemon has four slots, so 80 transcribers queue). Run it
again to complete a partial set.

## Check the result

`source_list`: `pin` 476 918 750 / 1 024 000 Hz, `holders` one id per channel,
`bank.dropped` 0. `job_list`: an `fm_demod` per channel and a `transcribe` with `input` set to
each. A quiet channel publishes `squelch` events and no audio; read `guarded` before calling it
broken (a strong ch20 holds ch59 and ch60 closed by design). `zeta transcripts tail --lines 50`
on the node reads what was said after the fact.

## Stop

The transcribers end with their inputs.

```json
{"op":"jobs_stop","source":"b210","kind":null,"plan":"uhf_cb_au"}
```

`"group":"lower40_voice"` beside `plan` stops only that group's channels.

Then `source_unpin` if the radio is wanted elsewhere; the pin is not a holder and `replace`
cannot name it.

```json
{"op":"source_unpin","source":"b210"}
```

## Troubleshooting

A box drawn over a CB channel on the page is about 100 kHz wide: the page fits it
first. An earlier script used a 10 000 Hz band per channel so a strong neighbour did not open the
squelch; `plan_start` uses the plan's 12 500 Hz and relies on the adjacent-channel guard instead.
`examples/python/cb_watch.py` is the alternative that runs demodulators on active channels only.

## On the page

With more than 8 idle channels the jobs list folds them into one `<n> idle fm_demod on uhf_cb_au` group, but only on evidence the page has: press **Listen to all** (the mix) and idle channels fold as the mix hears none of them; without it most demodulators stay listed, which is not a fault. `view set side jobs` gives the jobs list the whole side column.
