# Listen to UHF CB with transcription

Verified: live radio

This page listens on the Australian UHF CB channels, with narrowband FM and a transcriber on each channel.

The channel plan is `uhf_cb_au`: 80 channels on two interleaved 12.5 kHz rasters. One `plan_start`
replaces the 80 `job_start` and 80 `job_attach` operations this setup once took.

## Before you start

- `channel_plans`: `uhf_cb_au` is listed, with `bandwidth_hz` 12 500.
- `source_list`: no rigid `holders` outside 476.4-477.5 MHz, and no other `pin`.
- For transcripts, the node needs a speech backend: `GET /stt/languages` answers.

Without a speech backend, the node refuses `plan_start` with `attach`, and names the stage. Start
without `attach` then.

## Steps

1. Pin the radio to 1 000 000 Hz at 476 918 750 Hz.

   ```json
   {"op":"source_pin","source":"b210","center_hz":476918750,"bandwidth_hz":1000000,"replace":[]}
   ```

2. Start the channel plan on every channel, with a transcriber attached to each.

   ```json
   {"op":"plan_start","plan":"uhf_cb_au","channels":null,"kind":"fm_demod","source":"b210","deviation_hz":2500,"sideband":null,"attach":"transcribe","language":null,"replace":[]}
   ```

3. Read all four lists of the answer, and repeat the `warnings` to the operator.
4. Run the same `plan_start` again, if the set is partial.

The pinned band holds ch1 (476.425) to ch80 (477.4125). Its centre is in the guard band between
ch60 and ch21, so no channel sits on the DC spike. The B210 answers 1 024 000 Hz.

The pin outlives the jobs. The radio stays on the band when they stop, and one-shot commands
restore it.

`deviation_hz` is 2500 for 12.5 kHz channels. `attach` is `transcribe`, with the default `en`.

The answer has four lists:

| List | What it holds |
|---|---|
| `started` | The channels started, each with `attached` or an `attach_error`. |
| `existing` | The channels already running, left alone. |
| `refused` | That channel's error. The rest went on. |
| `warnings` | Warnings to repeat to the operator. The speech daemon has four slots, so 80 transcribers queue. |

## Start part of the channel plan

`channels` can be a list of numbers, such as `[6, 9, 20, 27]`. For part of the channel plan, name
one of its groups in place of `channels`, never a typed list. `channel_plans` lists the groups,
under `groups`, with their channels.

| Group | Channels |
|---|---|
| `lower40_voice` | ch1-40, less the data channels 22 and 23 |
| `upper40_voice` | ch41-80, less the reserved 61-63 |
| `voice` | both |
| `repeater_outputs` | ch1-8 and 41-48 |
| `data` | ch22 and 23 |

"Transcribe the lower 40":

```json
{"op":"plan_start","plan":"uhf_cb_au","channels":null,"group":"lower40_voice","kind":"fm_demod","source":"b210","deviation_hz":2500,"sideband":null,"attach":"transcribe","language":null,"replace":[]}
```

## From the command line

The same channel plan from the CLI:

```bash
./target/debug/zeta plans [--plan uhf_cb_au]     # channel plans with their channels and named groups expanded
./target/debug/zeta plan start --plan uhf_cb_au --kind fm_demod --source b210 --channels 1,2,5-8 --attach transcribe   # one lease decision, one job per channel
./target/debug/zeta plan start --plan uhf_cb_au --kind fm_demod --source b210 --group lower40_voice --attach transcribe   # a named group in place of --channels (jobs stop --plan P --group G stops it)
```

## Hear every channel in one stream

A mix plays one audio stream of every demodulator. It takes no lease and makes no transcript. On
the page, **Listen to all** starts it.

```bash
./target/debug/zeta mix start [--sources b210,hackrf]   # one audio stream of every demodulator (no lease, no transcript)
```

## Check the result

- `source_list`: `pin` 476 918 750 / 1 024 000 Hz, `holders` one id per channel, and `bank.dropped` 0.
- `job_list`: an `fm_demod` per channel, and a `transcribe` with `input` set to each.
- `zeta transcripts tail --lines 50` on the node reads what was said, after the fact.

A quiet channel publishes `squelch` events and no audio. Read `guarded` before you call it
broken. A strong ch20 holds ch59 and ch60 closed by design.

## Stop

1. Stop the channel plan's jobs on the source. The transcribers end with their inputs.

   ```json
   {"op":"jobs_stop","source":"b210","kind":null,"plan":"uhf_cb_au"}
   ```

2. Unpin the source, if another job needs the radio elsewhere.

   ```json
   {"op":"source_unpin","source":"b210"}
   ```

`"group":"lower40_voice"` beside `plan` stops only that group's channels. The pin is not a holder,
and `replace` cannot name it.

## On the page

With more than 8 idle channels, the jobs list folds them into one group:
`<n> idle fm_demod on uhf_cb_au`. It folds them only on evidence the page has. Press
**Listen to all** (the mix), and the idle channels fold as the mix hears none of them. Without it,
most demodulators stay listed, which is not a fault.

`view set side jobs` gives the jobs list the whole side column.

## Troubleshooting

| Symptom | Cause | Fix |
|---|---|---|
| A box drawn over a CB channel on the page is about 100 kHz wide | The page fits the box first | Nothing. |
| A strong neighbour opens a channel's squelch | `plan_start` uses the channel plan's 12 500 Hz, and relies on the adjacent-channel guard. An earlier script used a 10 000 Hz band per channel instead. | Read `guarded` on the channel. |
| You want demodulators only on the active channels | `plan_start` runs one on every channel | Run `examples/python/cb_watch.py`. See [Transcribe a channel](transcribe-a-channel.md#only-the-channels-in-use). |

## Related

- [Transcribe a channel](transcribe-a-channel.md): the attached `transcribe` job.
- [Speech backends](../reference/speech-backends.md): the speech daemon and its slots.
- [Glossary: channel plan](../reference/glossary.md#channel-plan).
