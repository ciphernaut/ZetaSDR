# Source input selection: the receive channel and antenna port at runtime (plan 52)

2026-11-28. Design, put to the operator as one approach with its calls stated; approved the same
day ("sounds good", with the note that a policy layer for the selection may come later, section
8). The plan is `docs/superpowers/plans/2026-11-28-source-input-selection.md`.

## 1. Intent and why

A radio with several receive inputs is used through one of them today. The SoapySDR driver crate
calls everything on channel 0 (`const CH` in `zeta-source-soapy-driver`), and the antenna port is
set once, at open, from `antenna=NAME` in the `--source-soapy` item. Changing either is a unit
edit and a node restart.

A port comparison on the field host's two-channel radio showed why that costs: the antenna on the
second channel delivered 5 to 13 dB more signal over most of the range, and the node could not
listen on it. A second radio there is suspected deaf for the same reason: its antenna may be on
the other channel's connector.

The operator wants to pick the input while the node runs, from the radio's menu on the page, on
every radio that offers a choice.

## 2. Goals, non-goals, anti-goals

Goals:
- **G1 One operation sets a source's input.** An input is a receive channel and one of that
  channel's antenna ports. `source_set_input` applies it; `source_list` shows the current input
  and the options.
- **G2 A switch does not restart jobs.** The capture goes on at the same centre, rate and gain
  after a short gap, as after a retune that reopens the stream.
- **G3 The choice survives.** It is kept in the source's record and applied again when the node
  opens and when a device heals, before the gain.
- **G4 Every transport has it**, because it is an `Op`: the page's source box and command line,
  the CLI, HTTP, MCP and the agent's tools.
- **G5 Only a radio with a choice shows one.** A source whose driver lists one channel with one
  port (or no port) has `input: null` and no menu entry.

Non-goals:
- Choosing the port by frequency, or by any other rule (section 8).
- Receiving on two channels at once (a second stream, coherent pairs).
- A source relayed from another node (`zeta-source-node`): its `input` is null and
  `source_set_input` on it is refused. The owning node's operator switches it there.
- Transmit ports.

Anti-goals:
- No per-radio tables. The options are what the driver lists (`listAntennas` per channel), under
  the driver's names. No port is hidden, renamed or ranked, and no channel is given a letter.
- No confirmation step. A switch changes what every job on the source hears, as a gain change
  does; the menu entry's title says so.

## 3. Approaches

- **A. The reader thread switches (chosen).** `SoapySource` already applies a gain between reads
  and already closes and opens its stream in place (`reopen`, used by a retune that changes the
  rate or the depth). An input change is one more command to the reader. Jobs keep their leases
  and their subscriptions; they see a gap.
- **B. Respawn the worker with new device arguments**, as `source_measure` does. No new device
  call sequence, but every job on the source fails and is relaunched by `recover.rs`, a gap of
  seconds and new context for each job. Rejected: G2.
- **C. Antenna in place, channel by respawn.** Two mechanisms for one setting. Rejected.

## 4. The model

In `zeta-core` (`port.rs` for the types, `ops.rs` for the op):

```rust
/// One receive input of a source: a channel and one of its antenna ports.
pub struct Input { pub channel: u16, pub antenna: String }

/// A source's input and what it could be set to; a source with no choice has none.
pub struct InputInfo { pub current: Input, pub options: Vec<Input> }
```

- `Port::input(&self) -> Option<InputInfo>`, default `None`.
- `Port::set_input(&self, input: Input) -> Result<InputInfo, PortError>`, default `Unsupported`
  ("source has one input").
- `options` is every (channel, antenna) pair the driver lists, channels ascending, antennas in
  the driver's order. A channel that lists no antenna contributes nothing. Fewer than two options:
  `input()` is `None`.
- `channel` counts from 0, as SoapySDR and the existing `--source-soapy` prose do.
- A pair that is not an option is `Unsupported` naming the options.

`Op::SourceSetInput { source, channel, antenna }`, result `source_input` carrying the
`InputInfo`. `SourceInfo` (the `source_list` record) gains `input: Option<InputInfo>`.

## 5. The device and the reader

`SoapyDevice` (`zeta-source-soapy/src/device.rs`) gains:

- `rx_antennas(&self, channel: usize) -> Result<Vec<String>, String>`;
- `input(&self) -> Result<(usize, String), String>`: the channel in use and its antenna;
- `select_input(&self, channel: usize, antenna: &str) -> Result<(), String>`: make `channel` the
  one every later per-channel call addresses, and set its antenna. With another channel than the
  current one it may be called only while no stream is open.

The driver crate keeps the channel in an atomic in place of `const CH`; every per-channel call
reads it. The mock (`mock.rs`) gets channels, antennas per channel, and records the calls.

`SoapySource::set_input` follows `set_gain`'s shape: checked against the options read at open,
then handed to the live reader as `Cmd::Input { input, ack }`, else applied on the device
directly once a reader that still runs has ended.

The reader applies it between reads:

- **Same channel:** `select_input` on the running stream; the settle window is dropped as after an
  in-place retune.
- **Another channel:** close the stream, `select_input`, set the sample rate, the frequency and
  the gain setting in force on the new channel, open and activate, then carry on as after a
  reopening retune (clock re-anchored, settle dropped, a restart counted). Since the live run
  (UAT 52.2) the driver opens the device again inside `select_input` for another channel: a
  rate left on the channel it leaves otherwise pins the driver's one clock. The sequence here
  is unchanged, and it is why the rate, the frequency and the gain are set after the select.
- **A step fails:** go back to the old input by the same sequence and report the error (`Io`). If
  the way back fails too, the reader faults the port as a failed reopen does today.

After a switch the gain is read again (`read_gain`): its range may differ per channel. The gain
setting in force is carried over; if the new channel refuses it, the switch still stands, the
gain is what the driver has there, and `source_list` shows it.

Capabilities are not measured again: the link figures belong to the device, not the input.

`--source-soapy` gains `channel=N` beside `antenna=NAME`. Both give the input at open when the
record holds none. `antenna=` alone keeps meaning channel 0.

## 6. The worker, the node and persistence

- **Wire** (`zeta-source-worker/src/wire.rs`): `Cmd::SetInput { channel, antenna }`,
  `Reply::Input(InputInfo)`, `Hello.input: Option<InputInfo>` (defaulted). `PROTOCOL` goes to 4.
  `port.rs` forwards `set_input` as it forwards `set_gain`; `serve.rs` applies it. The fake worker
  takes an option that gives it inputs.
- **Node** (`node/mod.rs`): `Node::source_set_input` calls the port and writes
  `SourceRecord.input: Option<Input>` (defaulted, so older records load, and an older node reading
  a newer record ignores the field).
- **Restore:** where the node applies the recorded gain at open and in `recover.rs` after a heal,
  it applies the recorded input first. A recorded input that is no longer an option (another
  device behind the same id) is logged as the gain's refusal is, `source <id>: input: <text>`,
  and left in the record.
- **Lease:** none taken. The input is a property of the source, like the gain; holders are not
  asked. `ops.log` records the op as it records every other.

## 7. The surfaces

- **Page, the source box** (`div#src-menu` in `app.js`, shown under a radio's tab): when the
  source's record has `input`, a group headed "Input" with one button per option, `ch <n> ·
  <antenna>`, the current one marked and disabled. A click applies `source_set_input` through
  `applyOp`. Title: "every job on this radio hears the new input after a short gap".
- **Page, elsewhere:** the tab's health pairs gain `in` (`0·RX2`); the command line gains
  `source input <channel> <antenna>`; the op's result line is `input <source>: ch <n> <antenna>`.
- **CLI:** `zeta source input <id> --channel N --antenna NAME`.
- **Agents:** the op's note in `agents_md.rs`; the tool joins `zeta-agent`'s radio tools beside
  `source_set_gain`. `AGENTS.md` and the skill are regenerated.

## 8. A slot for a policy

The operator may later want the input chosen by rule (the port that suits the band, the better
of two antennas for a job). This design leaves the slot: the input is one setting written by one
op, and a policy would be a second, optional field of the source's record that decides what to
write, as `capture_policy` sits beside the capture. Nothing here assumes a human made the choice.
The idea goes to `TODO.md` as a gist; it is not built.

## 9. Tests and acceptance

- **`zeta-source-soapy`:** against the mock: options from two channels; a same-channel switch
  makes no reopen; a channel switch closes, selects, sets rate, frequency and gain, opens, in that
  order; a failed step restores the old input; a switch with no reader goes to the device; a pair
  that is not an option is refused naming them.
- **`zeta-source-worker`:** the wire round trip; the port forwards; the hello carries the input.
- **`zeta-core`:** the op persists; the record is applied at open and after a heal, before the
  gain; a source with one input refuses.
- **UI end to end:** a node whose fake-worker source has two inputs: the box lists them, a click
  switches, the mark moves; a source without `input` shows no group.
- **Live (UAT.md, plan 52):** on the two-channel radio, with a job running, switch channel from
  the page; the job keeps running, the level of a steady signal changes by what the port
  comparison measured, and the choice is still set after a node restart.

## 10. Left to the builder

The names of private helpers, the exact settle handling shared with the retune path, the fake
worker's option syntax, and where the page marks the current option (a tick or a style).
