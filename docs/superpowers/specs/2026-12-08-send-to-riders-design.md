# Send to between a rider and its demodulator

From the operator, 2026-12-08: "RDS decodes should have a 'send to' to broadcast FM and vice
versa." Approved as below the same day ("build it as above").

## Intent

A broadcast FM station has two halves on the page: the audio (`wfm_demod`) and its data
(`rds_decode`, which rides with `wfm_demod`). The operator looks under the job menu's **Send to**
to get from one to the other. Today Send to lists only the other handlers of the job's own mode;
the audio job reaches RDS through a separate entry (Next, **Decode: RDS**), and an RDS job running
on its own has no entry that leads to the audio.

## Goals

- A running demodulator's **Send to** lists each row that rides with it and is not attached to
  it, by the row's short name (`RDS`). Choosing it attaches the rider (`job_attach`), as Decode:
  RDS did.
- **Decode: RDS** under Next is removed: one place to look.
- A rider row's job running on its own (not attached) lists in **Send to** each demodulator its
  row rides with, by the box menu's name for it (`FM broadcast audio`). Choosing it starts that
  demodulator on the job's source, centre and band, as the box menu's Listen entry would on that
  band. The decoder job runs on untouched.

## Non-goals

- No new operation and no node change: the page composes `job_attach` and `job_start`.
- The standalone decoder is not re-homed as a rider under the new demodulator, and nothing is
  stopped: stopping a job is the operator's act.
- A job already attached to its demodulator gets no new entry.
- A row's external handlers still do not ride (`TODO.md`, "Riding for a row's external handlers").

## Anti-goals

- Nothing specific to RDS in the code: both directions read the mode rows' `rides.with`.

## Approaches

1. **Both directions in Send to, read from `rides` (chosen).** The submenu gains two kinds of
   element beside the handlers. Page only; the rider entry moves rather than being duplicated.
2. Keep Decode: RDS under Next and add Send to entries as well. Two entries for one act; rejected.
3. Send to FM re-homes the RDS job as a rider (stop it, start the audio, attach). One channel
   instead of two, but the page would stop a job the operator did not stop; rejected. The channel
   bank shares the capture between the two jobs anyway.

## Design

`actions.js`, the job menu's `send_to` entry. Its submenu is, in order:

1. the mode's other handlers, as now (only for an unowned job that is no replay);
2. the riders of the job's kind or of its row's `builtin`, not yet attached, each greyed with the
   row's reason when it is not ready, or with `needs <w> kHz, the job's band is <bw> kHz` under
   the row's narrowest (the rules of the removed `ride` entry, unchanged);
3. for a job whose row has `rides.with`: each of those kinds that has a demodulator entry on the
   box menu, left out while a running, unattached job of that kind sits on the job's source at
   its centre, and for a replay.

The entry is offered on a running job that is not attached, when its submenu has an element. The
`ride` entry and its `data-action="ride"` go.

## Left to the builder

The helper names, and the page scenarios' shape.
