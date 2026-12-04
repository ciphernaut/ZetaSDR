# The speech leveller as a setting

Design doc. **Status: the operator ruled on its questions and asked for the plan on 2026-12-04;
not built.** The operator's ruling of that day: the leveller is to be settable, with a default
per protocol that a job or a set can override. It is plan 53
(`docs/superpowers/plans/2026-12-04-speech-level-setting.md`). The calls made while writing are
marked *(my call)*; the operator's rulings are in section 8.

Parents: `2026-11-14-digital-voice-design.md` (the vocoder seat) and the digital voice spike of
2026-11-28 (`TODO.md`, "Spike: digital voice is quiet"), which added the leveller. Beside it:
`2026-11-28-mix-lumpy-inputs-design.md` (plan 51), which is about speech cutting out in the mix
and is not changed by this doc.

## 1. What is there now

The spike levels vocoder speech in the seat (`zeta-dsp/src/vocoder.rs`, `Leveller`): each 20 ms
frame is scaled so a call's loud frames sit at an RMS of 0.2, at most 30 dB up and 20 dB down,
and an output keeps its level from call to call. Heard on the air, the loudness was right.

It is always on. `dmr_decode`, `p25_decode` and `m17_decode` each build their seat with a default
`SpeechLevel`, the target and the limits are constants in the source, and no row field, job
field, set field or environment variable reaches any of it. An operator whose vocoder program is
already at a good level, or who levels downstream, or who wants the program's own level for a
measurement, can only run a build without the spike.

## 2. What is wanted

- **A default per protocol.** Each mode row says whether its speech is levelled, and may give
  the target and the limits. An operator's own row in `--modes-dir` overrides the shipped one,
  as for every other row field.
- **An override per job.** `job_start` and `plan_start` take the setting; the job's record keeps
  it, so a restart, a retune and a recovered source resume it.
- **An override per set.** A set file gives one value for all its members, and a member may
  give its own.
- **Visible.** A job says which setting it runs with, where that came from, and the gain the
  leveller is applying, so a quiet call can be told from a quiet program.

Not wanted *(my calls)*:

- Changing the setting on a running job. It is set at start, like `audio_policy`; to change it,
  start the job again.
- The AM and SSB demodulators' own levelling. They are not touched. The field is named so that
  their rows could take it later (section 7).
- A per-source or node-wide switch. The row is the node-wide default; a station that wants it
  off everywhere overrides three rows.
- A fixed gain as a third choice. `ZETA_MBE_GAIN` in the vocoder program stays the place for
  that (the spike's note).

Would make it a failure even if it works: a job whose loudness changes after a restart or a
rollback because the setting was resolved differently the second time; a field that every agent
and set file must now pass on every kind.

## 3. Approaches

**A. A job field beside `audio_policy`, defaulted by the row (chosen).** The row's template
names a placeholder, `"$speech_level"`, in its decode node's params; `job_start` and
`plan_start` take `speech_level` (`"auto"`, `"off"` or `null`); `null` is the row's own default.
A set member carries the field as it carries `audio_policy`, and the set file gains one
top-level default. This is the path a per-job stage setting already takes end to end (op, check,
template, record, re-expansion, sets, CLI, the generated guide), so each layer has a neighbour to
copy and nothing new is invented. Cost: one more nullable field on two ops and the set member.

**B. A general `params` object on `job_start`, merged into the stage's params.** One mechanism
for every future per-job stage setting, which is attractive. But a decoder job's params are
written by the row's template and carried across re-expansion by stage kind
(`CARRIED_PARAMS`); an open object needs rules for which keys a job may set on which stage, how
they are checked, and how they survive a retune. That is a design of its own, and `audio_policy`
would want moving onto it at the same time. Too large for this, and not ruled out by A: when it
is built, `speech_level` and `audio_policy` both become keys of it.

**C. A row field only.** The operator copies the row into `--modes-dir` and edits it. No op
change at all, but it gives no per-job or per-set override, which is the ruling.

## 4. The setting

`speech_level` is one of:

- `"auto"`: the seat levels the speech, as the spike does.
- `"off"`: the seat publishes the vocoder program's speech as it came.
- `null` (a job or a member), or absent (a set): not said here; the next level down decides.

Resolved in this order, first one that says: the job's own field (a set member's own field
becomes this), the set's default, the row's default.

The numbers stay with the row, not the job *(my call)*: an operator tunes a target once per
protocol and program, and a job or set only switches. They are literal params of the row's
decode node, each optional, the defaults being the spike's constants:

| Param | Default | Meaning |
|---|---|---|
| `level_target_rms` | 0.2 | the RMS a call's loud frames are steered to |
| `level_max_gain_db` | 30 | the most it amplifies |
| `level_max_cut_db` | 20 | the most it attenuates |

The rise, fall and settle times stay constants; nothing heard so far asks for them to differ by
protocol.

## 5. Where each piece goes

**Rows.** A row whose decode stage has a vocoder seat gains a top-level `speech_level`
(`"auto"` or `"off"`), and its decode node's params gain `"level": "$speech_level"`. The row
check requires the two together: a template that names the placeholder on a row without the
field, or the field on a row whose template does not name it, is refused when the row is loaded,
with the row's id in the message. Shipped defaults:
`dmr_decode` and `p25_decode` `"auto"`, which is what the spike does today and what was heard to
be right for DMR; `m17_decode` `"off"` until it has been heard (the operator's ruling, section
8). `modes_list` shows the field, so an agent can see which
kinds take the setting and what each defaults to.

**Ops.** `job_start` and `plan_start` gain `speech_level`, nullable, left out of the serialised
op when `null` (as `dwell_scale` is) so a CLI or node of this build can still start a job on an
older node. On a kind whose row does not name the placeholder it is refused,
`speech_level: <kind> has no vocoder speech`, by one check that both ops and the set loader
share (the shape of `check_audio_policy`). The CLI gains `--speech-level auto|off`.

**Template and record.** `template::expand` fills `"$speech_level"` with the job's value, or
the row's default when the job gave none. The job record keeps what the job was asked
(`Some` or `None`), not what it resolved to, so a job left on the row's default follows a row
edit at its next start, and a job that asked keeps its answer. Re-expansion (restart, retune,
recovery) passes the record's value through, as it passes `audio_policy`. A record written
before this field reads as `None`. A build from before this field
parses the record of a job that asked none, but it validates the stored graph against the
stage's params before re-expanding it, and its DMR, P25 and M17 params refuse the `level` that
`template::expand` fills in for every voice job; a record of a job that asked does not parse at
all. A rollback past this build therefore needs the voice jobs cleared.

**Sets.** `Member::JobStart` and `Member::PlanStart` gain an optional `speech_level`. The set
file gains an optional top-level `speech_level`, applied when the set starts to every member
that left its own out and whose row takes the setting; members of other kinds are not touched
and not refused by it. The loader checks a member's own field with the shared check and names
the member in the error. A set-level value on a set where no member takes it is refused when
the set is loaded, so a typo is not silently inert. `set_start` itself takes no override
*(my call)*: the set file is the place, and operator sets are re-read when their files change.

**The stages.** `VocoderEnv` gains the resolved setting and the three numbers; the seat builds
a `Leveller` for `auto` and none for `off`. The three decoders read `level` and the `level_*`
params from their node's params in place of today's `SpeechLevel::default()` alone. A param out
of range (a target not in 0..1, a negative limit) is refused at launch, naming the param.
`SpeechLevel`, the level an output carries from call to call, is unchanged.

**What the job reports.** The job's context for the mode (`job_context.dmr`, `.p25`, `.m17`)
gains `speech_level`: the `setting` in force and, when `auto`, `gain_db`, the gain the leveller
held at the end of the last call. Where the setting came from is read off the job's record:
its `speech_level` is the value the job (or its set) asked for, and absent when the row
decided. The page's job detail shows it where it shows the rest of the context. A
control on the page's start form is left out *(my call)*: the page starts these jobs from a
row's defaults today, and a set or the CLI covers the override.

**Docs.** The per-operation notes in `crates/zeta/src/operating_guide.rs` for both ops, the
three rows' `notes`, the sets README, and the regenerated `OPERATING.md` and
`skills/zetasdr/SKILL.md`. `TODO.md`'s spike entry is updated to say the setting exists.

## 6. Tests and acceptance

- Seat: `off` publishes the fake vocoder's samples unchanged; `auto` reaches the target (the
  spike's tests, now built through the setting); the three numbers are honoured.
- Template: the placeholder is filled from the job, and from the row when the job gave `null`.
- Ops: the field is refused on a kind without vocoder speech, on both ops; accepted on the
  three rows; kept in the record and resumed across a restart and a retune.
- Sets: a set default reaches the members that take it and no others; a member's own value
  wins; the two load errors.
- Rows: the two row-check refusals; `zeta modes check` still passes on the shipped rows.
- Because rows and set shapes change, the UI suite runs once before landing.
- Live (for `UAT.md`): one DMR job at the default and one with `speech_level: off` on the same
  channel, heard one after the other, and the context showing `auto` with a gain against `off`.

## 7. Left open by design

- `"auto"` and `"off"` are the whole vocabulary now. A later value (a named profile, a number)
  fits the same field without a new one.
- The AM and SSB rows could name `"$speech_level"` to make their own levelling switchable the
  same way; the check and the field would not change.
- Approach B's general per-job params, if it is ever built, absorbs this field.

## 8. The operator's rulings (2026-12-04)

1. **M17's default** is `"off"` until its speech has been heard; DMR and P25 are `"auto"`.
2. **No numbers per job or per set.** The target and limits stay on the row; a job and a set
   switch between `auto` and `off` only.
3. **The page** shows the setting in the job's detail; the start form offers no switch.
4. **Landing.** The setting is built on the leveller spike and the two land together.
