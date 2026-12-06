# The mix and inputs that arrive in lumps

Design doc. **Status: the operator ruled on its questions and asked for the plan on
2026-11-28; built (2026-12-06).** From the digital voice spike of the same day (`TODO.md`,
"Spike: digital voice is quiet"): with the level right, DMR speech heard through the mix still
cut out. It is plan 51
(`docs/superpowers/plans/2026-11-28-mix-lumpy-inputs.md`). The calls made while writing are
marked *(my call)*; the operator's rulings are in section 7.

Parents: `2026-11-14-digital-voice-design.md` (the vocoder seat, the main stream of a stage with
two voices) and the mix's own design (plan 22). Beside it: `2026-11-28-smooth-pictures-design.md`
(plan 50), which meets the same cap from DVB-T sound and cures it upstream with a pacer in
`av_decode`; this doc does not change that.

## 1. What is wrong

The mix (`zeta-dsp/src/mix.rs`) keeps a queue per input, takes 20 ms from each on a 20 ms tick,
waits 40 ms (`PREBUFFER_MS`) before feeding an input that was idle, and drops what an input
queues beyond 200 ms (`QUEUE_CAP_SAMPLES`), counting it as `dropped_ms`. The cap is there so a
radio whose clock runs fast loses samples instead of building delay. It assumes an input's audio
arrives about as evenly as it was spoken.

A vocoder's speech does not. Measured on the field host on 2026-11-28, one `dmr_decode` job on a
busy talkgroup, the mix over every source:

- Polling the job's main audio stream every 55 ms, 30 of 141 polls that carried audio carried 9
  to 11 frames at once (180 to 220 ms), at the start of an over and inside it; the rest carried 1
  to 4. The poll misses what is published between two polls, so the lumps are at least that long.
- One over put 18 frames (360 ms) on the job's stream and 6 on the mix's output. Another put 54
  against 46, with a 99 ms hole in the mix's spans.
- The mix counted 1000 ms dropped and 4 underruns for that job over about 25 s of speech, and
  1280 ms more in the next 20 minutes. No other input carried speech, and the capture path
  logged no lag and no overflow.

So a lump longer than what the queue has room for is cut at its head, and between lumps the 40 ms
runs dry. The operator hears both as speech cutting out. Where the lumps come from is not
measured: the stage decodes a block of IQ at a time, and the main stream of a two-voice stage
writes a span only once its decisions for it are final (`main_stream.rs`); either would do it.
Nothing is lost on the job's own stream, so the page playing the job directly, and a
`transcribe` attached to it, are not affected.

## 2. Goal and non-goals

- **Goal.** Speech that arrives in lumps of up to half a second plays through the mix whole and
  evenly, with `dropped_ms` and `underruns` staying 0 for it on a healthy node.
- **Kept.** An input that arrives evenly (an FM channel) is not delayed more than today. A source
  whose clock runs fast still cannot build delay without bound.
- **Not here.** Making the stages publish evenly (section 6, the alternative); the page's own
  playout buffer; stereo inputs; DVB-T sound's pacer (plan 50).

## 3. Design: the mix plays an input at its own time, held back by what the input needs

Every audio frame carries the span of the signal it was made from, and the mix already has a
wall clock that its spans share. Today the mix ignores an input's spans and plays samples as they
come. Instead:

- **A playout delay per input.** For each frame the mix notes how long after its span's start
  it arrived (its *offset*). The smallest offset of the last 10 s is the input's *base*: the
  least time its audio takes to reach the mix. A sample of signal time `t` is due at `t + base +
  d`, where `d` is the input's delay. A tick takes from an input only the samples that are due.
  A lump is then played out over its own length instead of being cut, and the gap before the
  next lump is covered by what the last one still holds. Only the differences between offsets
  matter, so a source whose spans are on another clock (a recording) is served the same.
- **The delay follows the input.** `d` is the spread of the offsets of the last 10 s (largest
  less smallest) plus 20 ms, at least today's 40 ms and at most **600 ms** *(my call: a
  superframe and a half; the longest lump seen was 360 ms)*. It grows as soon as a frame shows a
  wider spread, and falls back only while the input is silent, so speech is never squeezed. An
  even input keeps 40 ms and plays as today.
- **The cap becomes a bound on drift, not on a lump.** Samples more than 200 ms overdue (an
  input whose clock runs ahead of the node's makes more than a tick can play) are dropped,
  oldest first, and counted, as today; so is what an input queues more than `d` plus 200 ms
  ahead.
- **Spans that cannot be trusted.** A frame with no span (zero, or ending where it starts) or one
  that starts before the frame ahead of it is played as it comes: straight after the last frame
  if that one ended under 100 ms ago, as a new burst otherwise. The input is then listed as
  `unclocked` in the job's context, so a stage with wrong spans is seen.
- **What the context says.** `job_context.mix` gains `delay_ms` by job beside `dropped_ms` and
  `underruns`, so the operator and a test can read what an input was given.

The mix's output spans, its soft limit, mutes, the active set and its events do not change.

## 4. What the operator notices

A DMR or P25 call in the mix is whole, and is heard up to about 0.4 s later than it would be on
the job's own stream; an FM channel is heard when it is today. Two radios hearing the same call
no longer line up to the sample in the mix when one is a vocoder and the other is not; they did
not before either, since the vocoder's speech was already late and cut.

## 5. Tests

- Unit, in `mix.rs`'s bed: an input fed 360 ms lumps every 360 ms comes out whole, in order and
  without a hole, `dropped_ms` 0, `delay_ms` settled under the ceiling; an even 20 ms input keeps
  `delay_ms` 40; an input 1 % fast drops and counts; spans on another clock (a day old) play
  the same; a frame with no span plays as it comes and is noted; `d` falls back after 10 s of
  even arrival, in a silence.
- The existing `mix` tests (`crates/zeta/tests/mix.rs`, the two-tone and 100 ms block cases)
  hold with their thresholds unchanged.
- Live acceptance: the set of the measurement, one busy talkgroup through the mix for ten
  minutes: `dropped_ms` and `underruns` 0 for the job, and the operator's ear.

## 6. The alternative: pace at the source

Plan 50 paces DVB-T sound where it is made, because the picture needs the same clock. The same
could be done in the vocoder seat or the main stream: hold speech and release it 20 ms at a time
by its spans. It would also even out the job's own stream for the page. It is not proposed here
*(my call)* because it is one pacer per kind of lumpy stage (the seat, the main stream, the next
decoder that batches), each adding its delay for every reader, `transcribe` included, which does
not need it; and the mix would still cut the next lumpy input nobody paced. One mechanism where
many inputs meet covers them all. The two do not conflict: a paced input simply never grows its
delay.

## 7. The operator's rulings (2026-11-28)

1. The mix or the source (sections 3 and 6)? **The mix.**
2. Is up to about half a second of delay on a lumpy input in the mix acceptable for following
   live traffic? **Yes.**
3. Should the page's direct play of a job get the same care in this plan, or wait until it is
   heard to cut? **Wait.** (The page has its own buffer, to 500 ms; nothing was measured there.)
