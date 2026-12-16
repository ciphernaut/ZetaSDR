# Glossary

This page gives each core term one meaning, the API names that carry it, and the words not to use for it.

Every page uses these terms with exactly these meanings. The API names never change. Where an API
name carries a second meaning, its entry says how to read it.

## Index

- **A–C:** [artefact](#artefact), [attached job](#attached-job), [band](#band), [capture window](#capture-window), [channel plan](#channel-plan)
- **D–H:** [device](#device), [elastic](#elastic), [handler](#handler), [handler file](#handler-file), [holder](#holder)
- **J–M:** [job kind](#job-kind), [launcher](#launcher), [lease](#lease), [mode](#mode), [mode row](#mode-row)
- **P–R:** [packet file](#packet-file), [pin](#pin), [radio](#radio), [recipe](#recipe), [rigid](#rigid)
- **S–T:** [set](#set), [source](#source), [span](#span), [stage kind](#stage-kind), [stored capture](#stored-capture), [test recording](#test-recording)

## Terms

The terms below are in the spec's order. The index above is in alphabetical order.

### source

Anything a node reads IQ from: a radio, a recording, a KiwiSDR or another node's source. A
source's pin and gain persist; the source itself is named on the command line.

API names: `source_list`; the `source` field of `job_start`; the flags `--source-file`,
`--source-soapy`, `--source-kiwi`, `--source-node` and `--source-vrt`.

Not for: —

### radio

A source that is hardware, such as a SoapySDR device or a KiwiSDR.

API names: `--source-soapy`, `--source-kiwi`. The `radios` field of `set_start` maps each role to
a source of any kind, a recording included. Read it as "sources".

Not for: a recording, or another node's source. Write "source" for those.

### device

The SoapySDR device behind a radio: the hardware and its driver.

API names: the device arguments of `--source-soapy ID=ARGS`, such as `driver=hackrf`; `zeta soapy
find`, which lists the devices.

Not for: the source. A source has an id; a device has driver arguments. In prose, not for an ISM
remote or sensor either: write "remote or sensor" for one. The `device` field of an ISM event is
a field name, and keeps it.

### capture window

The band a source is tuned to now: its centre and its width. A lease decides it.

API names: `current` in `source_list`; `source_set_capture`, which sets the policy (`fit` or
`widest`) that picks the window; `source_ensure` with `widen`; `source_fit`. Many operation notes
call it "the capture".

Not for: stored IQ. That is a [stored capture](#stored-capture).

### stored capture

IQ that the node recorded and keeps in its state directory. With `--bursts-dir`, the samples of an
unpinned one are kept in that directory instead.

API names: `capture_list`, `capture_show`, `capture_classify`, `capture_delete`, `capture_pin`,
`capture_unpin`; `capture_decode`, which replays one; `bits_start`; the job kind `capture`, which
records one.

Not for: the tuned band. That is the [capture window](#capture-window).

### packet file

A pcapng file that the node writes, one packet for each decoded frame.

API names: the attachable job kind `packets`; `packets_list`, `packets_delete`; `GET
/captures/<id>.pcapng`. The `capture` field in a `packets` job's context names a packet file.

Not for: "capture". Write "packet file".

### artefact

A file a program row wrote under its run's output directory, kept in the node's state
directory, such as a picture of a pass.

API names: `artefacts_list`, `artefacts_delete`; `GET /artefacts/<id>.<ext>`; the
`decoder.artefacts` block of a mode row.

Not for: a [stored capture](#stored-capture) or a [packet file](#packet-file).

### test recording

A synthesised capture that `zeta modes check` and the tests decode.

API names: `zeta modes check`; the generators behind the `test-fixtures` feature of `zeta-dsp`.

Not for: "capture" alone. Write "test recording".

### band

A centre and a width that a request names.

API names: the `center_hz` and `bandwidth_hz` fields of `job_start`, `source_pin`, `source_ensure`
and `source_free`.

Not for: an amateur band. Write "the 2 m amateur band".

### span

A range wider than one capture window, which a job sweeps or decodes in parts.

API names: the job kind `scan`, with its `method` field (`stepped` or `source`);
`capabilities.sweep` in `source_list`; `job_retune` on a scan. The `span` field of `classify` and
`choose` is a time range (`start_ns`, `end_ns`), not a span of frequencies.

Not for: "band". A band fits in one capture window.

### lease

The right to keep a source on a band.

API names: `holders`, `pin` and `elastic` in `source_list`; the `replace` field of `job_start`,
`source_pin` and `source_ensure`; the `conflict` error; `source_free`.

Not for: —

### holder

A job or a scan that holds a lease on a source.

API names: `holders` in `source_list`, `source_free` and the `conflict` error; the `replace` field,
which lists holders to stop.

Not for: a pin. A pin is a lease that no job holds.

### pin

A lease that the operator holds, not a job.

API names: `source_pin`, `source_unpin`; `pin` in `source_list` and `source_free`.

Not for: "holder". A pin never appears in `holders`. Not for: a pinned stored capture
(`capture_pin`), which is kept from expiry.

<a id="rigid"></a><a id="elastic"></a>

### rigid / elastic

A rigid job holds its band. An elastic job follows the capture window. Only a `spectrum` job can
be elastic, as the page's spectrum is.

API names: the `elastic` field of `job_start`, for `spectrum` only. In `source_list`, `holders`
lists the rigid jobs and `elastic` the elastic ones. "Rigid" is no field: a job is rigid unless
it is elastic.

Not for: —

### job kind

What `job_start` takes as its `kind`, such as `fm_demod`. Every mode id is a job kind too.

API names: the `kind` field of `job_start`; `zeta job start --kind`; `kind` in `job_list`.

Not for: a stage kind.

### stage kind

The kind of one stage in a graph, such as `nbfm_demod`.

API names: the `kind` of each node in `graph_get`, `graph_put` and `graph_start`; the "Stage
kinds" section of `OPERATING.md`.

Not for: a job kind.

### mode

A decoder mode, the concept a user meets, such as `pocsag_decode`.

API names: `modes_list`, `modes_show`; `zeta modes check`; `--modes-dir`.

Not for: "row" alone. A [mode row](#mode-row) is the file entry that defines a mode.

### mode row

The JSON entry in `modes/*.json`, or in the operator's `--modes-dir`, that defines a mode.

API names: `modes/*.json`; `modes_show`, which gives one row as loaded; the `notes` field of a
row.

Not for: a job row on the page.

### handler

Any program that decodes a mode, the row's own decoder included. The row's own decoder is
`builtin` for a graph or frame row, and its program's name for a program row.

API names: the `handler` field of `job_start`; `handlers` in `modes_list`; `handler_policy_set`,
`handler_policy_get`.

Not for: —

### handler file

A `handlers/*.json` file that adds a handler to a mode, beside the row's own decoder.

API names: `handlers/*.json`; `--handlers-dir`.

Not for: "handler" alone. Write "handler file".

### launcher

A POSIX shell script a program block carries in its `files` and names with `launch`. The node
runs it in the run's own working directory, as `sh <script> <program> <arguments...>`, in place
of the program. The script prepares the run and ends by `exec`ing the program.

API names: the `launch` field of a program block. Its body takes no placeholder, so everything
that varies reaches it as an argument.

Not for: the program itself. The block's `programs` stays the program looked up, probed and
named in a failure.

### channel plan

A named set of channels, such as `uhf_cb_au`.

API names: `plan_start`, `channel_plans`; `zeta plans`, `zeta plan start`.

Not for: a design plan, or the view sequence of a KiwiSDR sweep.

### set

A stored file that starts several jobs, across radios, in one operation.

API names: `set_start`, `set_stop`, `set_list`; `sets/*.json`; `--sets-dir`.

Not for: `view set`, a command of the page's console, or the agent's `view_set` tool. They change
a view setting. Not for the `set` field of a stored capture either: that is the id of the job that
recorded it.

### recipe

A how-to page that names the operations for one setup, in order.

API names: none. A recipe is a page, not a file the node reads.

Not for: a set. A recipe can start one.

### attached job

A job that reads another job's stream instead of the radio, and holds no lease.

API names: `job_attach`, and the `input` it records; the attachable kinds `transcribe` and
`packets`; the `attach` field of `plan_start`.

Not for: —
