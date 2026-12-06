//! The SoapySDR [`Port`]: one receive channel read on a dedicated thread.
//!
//! SoapySDR reads block, so each active stream is owned by a `std::thread`
//! named `soapy-<id>` that reads blocks of `max(16 384, rate / 100)` samples
//! with a 100 ms timeout and sends them on the source's broadcast. Blocks are
//! stamped from the sample count: `t0 = anchor + count · 1e9 / rate` (integer
//! ns), `anchor` being the wall clock when the stream was activated. An
//! overflow (samples lost in the driver), a retune or a reopen anchors at
//! `max(now, end of the last block)`, so `t0` jumps forward and never back.
//!
//! A stream is never ahead of the wall clock (a buffered sample is stamped
//! when it was captured, before it is read), so a block ending more than
//! [`MAX_AHEAD_NS`] after now means the driver hands back buffers faster than
//! the rate (SoapyHackRF replaying a stale buffer after a rate change): the
//! stream is closed and reopened, and reads are discarded until the wall clock
//! has passed the end of the last block sent. More than [`MAX_RESTARTS`]
//! restarts within a minute fault the source. A rate change reopens the stream
//! for the same reason, instead of reactivating it in place.
//!
//! A tune delivers only settled samples ([`Port::tune`]'s contract): the
//! reader discards what follows its own retune. After a `set_frequency` in
//! place that took `D`, it reads [`settle_chunk`] samples at a time and drops
//! them until a read that started at least the settle after the call returned
//! had to wait for its samples (its wall time at least half the time they
//! span: the driver's backlog, taken before the return, is drained), or
//! that brought the samples dropped to `(B + D + settle) × rate` and one read
//! more. `B` is how far the reads were behind when the call was made: the time
//! since a read last drained the driver (from the start of one that waited,
//! the end of one that got nothing) less the time the samples read since span.
//! A reader woken late finds a backlog its read leaves, and a loaded host
//! wakes it late. After the stream (re)opened (the first tune, a rate change)
//! it drops `settle × rate` samples. The clock anchors again when the window
//! ends. The settle is the radio's ([`crate::caps::front_end`]) or `settle_ms=`
//! ([`SoapySource::with_settle`]). An overflow inside the window is the tune's
//! own (the reader was blocked in the call) and counts as a tune gap
//! ([`PortStats::tune_gaps`]), not as an overflow.
//!
//! A device whose native format is `CS16` also hands its samples out raw,
//! around [`Port`], for a worker's `sc16` ring ([`SoapySource::raw_sc16`]).
//! While a raw receiver lives the reader reads `CS16` unconverted
//! ([`SoapyRx::read_sc16`]) and converts a read (by [`cs16_to_cf32`]) only
//! for the port's own receivers; it runs while either side has one. The
//! tune's window above comes before that split.
//!
//! The overall receive gain is read when the source opens and set by
//! [`Port::set_gain`]: through the reader thread between reads while a stream
//! runs (so a gain change and a retune keep their order), on the device
//! directly otherwise.
//!
//! A device whose link carries more than one sample depth
//! ([`crate::caps::link_depths`]) opens each stream with the stream argument
//! of the depth in force ([`Port::depth`]). The depth is fixed when a stream is
//! set up, so [`Port::set_depth`] ends the reader (under the gate, as the rate
//! probe's end does: nothing needs ordering between reads, since the stream
//! goes) and the next tune opens a stream at the new depth.
//!
//! The receive input (a channel and one of its antenna ports, [`Port::input`])
//! is read when the source opens and set by [`Port::set_input`], ordered with
//! retunes and gain changes as the gain is: through the reader between reads,
//! on the device directly while no reader runs. Another antenna on the stream's
//! channel is set on the running stream, and its settle dropped as after a tune
//! in place. Another channel closes the stream, addresses the channel, sets the
//! rate, the centre and the gain setting in force there and opens a new stream,
//! counted as a restart and dropped as after a reopen. A step that fails takes
//! the device back to the old input the same way; when that fails too the
//! device is lost, as when a reopen fails. The gain is read again after a
//! switch: the new channel may have another range, or refuse the setting.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc as std_mpsc;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use num_complex::Complex;
use tokio::sync::{broadcast, oneshot};
use zeta_core::port::{
    GainInfo, Input, InputInfo, IqBlock, IqReceiver, Port, PortError, PortStats, Sc16Block,
    Sc16Receiver, Tuning,
};
use zeta_core::types::{Capabilities, Claim, Depth, Hz, SourceId, Timestamp};

use crate::caps::{
    LinkDepth, RateModel, capabilities, front_end, is_uhd, link_depths, next_rate_above,
    pick_format, pick_rate, probe_rate_ranges, uhd_ladder,
};
use crate::convert::cs16_to_cf32;
use crate::device::{RangeHz, ReadError, SoapyDevice, SoapyRx, WireFormat};

/// Blocks buffered per receiver.
const BROADCAST_CAPACITY: usize = 64;
/// Smallest read, in samples.
const MIN_BLOCK: usize = 16_384;
/// Smallest read while a tune settles, in samples (see [`settle_chunk`]).
const MIN_SETTLE_CHUNK: usize = 1024;
/// Timeout of one blocking read.
const READ_TIMEOUT_US: i64 = 100_000;
/// Consecutive read timeouts (1 s without samples) that fault the port.
const QUIET_READS: u32 = 10;
/// Consecutive overflows with no successful read in between that fault the
/// source: a driver that overflows forever delivers nothing.
pub const MAX_OVERFLOW_RUN: u32 = 100;
/// Default wait of `tune` for the reader thread to apply a retune.
const RETUNE_ACK: Duration = Duration::from_secs(2);
/// Default bound of `set_input`'s waits on the reader thread, its ack and a
/// running reader's end together: a channel switch closes, selects, sets the
/// rate, centre and gain, and opens again (twice when it goes back), and may
/// outlast [`RETUNE_ACK`] on a real device. Under the worker port's reply bound
/// (7 s), with room for the device calls after a reader's end and the pipe.
const INPUT_ACK: Duration = Duration::from_secs(5);
/// Window of [`SoapySource::measured_rate_hz`].
const RATE_WINDOW: Duration = Duration::from_secs(10);
/// How far (ns) a block's end may run ahead of the wall clock before the
/// stream is restarted.
pub const MAX_AHEAD_NS: u64 = 2_000_000_000;
/// Stream restarts within [`RESTART_WINDOW`] the source survives; one more
/// faults it.
pub const MAX_RESTARTS: u32 = 5;
/// Window of [`MAX_RESTARTS`].
const RESTART_WINDOW: Duration = Duration::from_secs(60);

#[derive(Default)]
struct Status {
    fault: Option<String>,
    current: Option<Tuning>,
    /// Requested centre and picked rate of the stream as applied, for the
    /// unchanged-band check; updated by the reader when it applies a retune.
    band: Option<(u64, u64)>,
    /// End of the last block sent (ns); a new stream never anchors before it.
    last_end: u64,
    overflows: u64,
    /// Overflows inside a tune's window (see [`PortStats::tune_gaps`]).
    tune_gaps: u64,
    timeouts: u64,
    /// Streams restarted because their stamps ran ahead of the wall clock, or
    /// opened again on another channel ([`switch`]).
    restarts: u64,
    /// When each restart of a stream ahead of the clock within the last
    /// [`RESTART_WINDOW`] happened (a switch is the operator's, and never
    /// counts toward [`MAX_RESTARTS`]).
    restart_times: VecDeque<Instant>,
    /// `(when, samples)` per block over the last [`RATE_WINDOW`].
    window: VecDeque<(Instant, u64)>,
    /// Samples received since the source opened, never reset (see
    /// [`SoapySource::samples_delivered`]).
    delivered: u64,
    /// The overall receive gain as last applied (read at open); `None` for a
    /// device that reports no gain range.
    gain: Option<GainInfo>,
    /// The receive input in use and the options, read at open; `None` for a
    /// device with fewer than two.
    input: Option<InputInfo>,
}

/// A command handed to the reader thread, applied between reads.
enum Cmd {
    Retune(Retune),
    /// A checked gain (see [`apply_gain`]), acknowledged with the gain after it
    /// or the failed device call.
    Gain {
        db: Option<f64>,
        ack: oneshot::Sender<Result<GainInfo, String>>,
    },
    /// A checked input (see [`switch`]), acknowledged with the input after it
    /// or the failed device call.
    Input {
        input: Input,
        ack: oneshot::Sender<Result<InputInfo, String>>,
    },
}

/// The device's inputs as read now: every antenna port each receive channel
/// lists, and the one in use; `None` for fewer than two ([`InputInfo::of`]) or
/// a device that cannot say which is in use. A channel whose ports cannot be
/// listed is left out, and a current input that is not among the options
/// lists none: each says so in one line naming source `id`.
fn read_input(id: &SourceId, dev: &dyn SoapyDevice) -> Option<InputInfo> {
    let channels = dev.rx_channels().ok()?;
    let mut options = Vec::new();
    for ch in 0..channels {
        let Ok(channel) = u16::try_from(ch) else {
            break;
        };
        match dev.rx_antennas(ch) {
            Ok(names) => {
                options.extend(names.into_iter().map(|antenna| Input { channel, antenna }))
            }
            Err(e) => eprintln!(
                "zeta: soapy {}: antennas of ch {ch}: {e}; its ports are left out",
                id.0
            ),
        }
    }
    let (ch, antenna) = dev.input().ok()?;
    let current = Input {
        channel: u16::try_from(ch).ok()?,
        antenna,
    };
    if options.len() >= 2 && !options.contains(&current) {
        eprintln!(
            "zeta: soapy {}: input ch {} {} is not among the ports listed; no input is offered",
            id.0, current.channel, current.antenna
        );
    }
    InputInfo::of(current, options)
}

/// Address `input`'s channel and set its antenna.
fn select_input(dev: &dyn SoapyDevice, input: &Input) -> Result<(), String> {
    let (ch, ant) = (input.channel, &input.antenna);
    dev.select_input(usize::from(ch), ant)
        .map_err(|e| format!("soapy select_input({ch},{ant}): {e}"))
}

/// Record that the device is on `input` and read its gain again, as its range
/// may differ per channel (a device that reports none keeps the gain recorded):
/// the input after it. Only for a source with inputs.
fn on_input(dev: &dyn SoapyDevice, status: &Mutex<Status>, input: Input) -> InputInfo {
    let gain = read_gain(dev);
    let mut st = status.lock().unwrap();
    st.gain = gain.or(st.gain);
    let info = st
        .input
        .as_mut()
        .expect("an input is checked against the options before it is set");
    info.current = input;
    info.clone()
}

/// The gain setting in force, as [`apply_gain`] takes it (`None`: automatic
/// gain); nothing for a device without a gain it reports.
fn gain_setting(st: &Status) -> Option<Option<f64>> {
    let g = st.gain?;
    match g.automatic {
        true => Some(None),
        false => g.db.map(Some),
    }
}

/// The device's gain as read now: `None` when it reports no usable range.
fn read_gain(dev: &dyn SoapyDevice) -> Option<GainInfo> {
    let (min_db, max_db) = dev.gain_range().ok()?;
    if !(min_db.is_finite() && max_db.is_finite() && min_db <= max_db) {
        return None;
    }
    let automatic_available = dev.has_gain_mode().unwrap_or(false);
    let automatic = automatic_available && dev.gain_mode().unwrap_or(false);
    let db = match automatic {
        true => None,
        false => dev.gain().ok(),
    };
    Some(GainInfo {
        db,
        min_db,
        max_db,
        automatic,
        automatic_available,
    })
}

/// Apply a gain [`SoapySource::check_gain`] accepted: `None` turns automatic
/// gain on; a value turns it off (where the device has it) and sets the overall
/// gain, read back. The result is recorded in `status`; after a failed call the
/// device is read again so `status` says what it runs at.
fn apply_gain(
    dev: &dyn SoapyDevice,
    status: &Mutex<Status>,
    db: Option<f64>,
) -> Result<GainInfo, String> {
    let Some(mut info) = status.lock().unwrap().gain else {
        return Err("source has no adjustable gain".into());
    };
    let applied = match db {
        None => dev
            .set_gain_mode(true)
            .map_err(|e| format!("soapy set_gain_mode(true): {e}"))
            .map(|()| {
                info.automatic = true;
                info.db = None;
            }),
        Some(d) => (|| {
            if info.automatic_available {
                dev.set_gain_mode(false)
                    .map_err(|e| format!("soapy set_gain_mode(false): {e}"))?;
            }
            dev.set_gain(d)
                .map_err(|e| format!("soapy set_gain({d}): {e}"))?;
            info.automatic = false;
            info.db = Some(dev.gain().unwrap_or(d));
            Ok(())
        })(),
    };
    let mut st = status.lock().unwrap();
    match applied {
        Ok(()) => {
            st.gain = Some(info);
            Ok(info)
        }
        Err(e) => {
            st.gain = read_gain(dev).or(st.gain);
            Err(e)
        }
    }
}

/// A retune: acknowledged once applied and recorded in [`Status`], or with
/// the reason it was not.
struct Retune {
    center_hz: u64,
    /// The rate picked for `bandwidth_hz`.
    rate_hz: u64,
    /// The band the capture must cover: an actual rate below it is refused.
    bandwidth_hz: u64,
    ack: oneshot::Sender<Result<(), RateError>>,
}

/// Why a rate could not be applied.
#[derive(Debug)]
enum RateError {
    /// A device call failed: the port faults.
    Io(String),
    /// The device gives less than the band: refused, the capture unchanged.
    Narrow(String),
}

/// A rate the device runs at: `asked` is what was set (the picked rate, or
/// the one retried above it), `actual` what the device reads back.
#[derive(Clone, Copy)]
struct Rate {
    asked: u64,
    actual: u64,
}

/// Set `rate_hz` and read the actual rate back. An actual rate below
/// `bandwidth_hz` (a device that rounded down) is asked once more at the next
/// rate above both it and the request (see [`next_rate_above`]): asking
/// below the request cannot help. Still short, it is refused.
fn set_rate(
    dev: &dyn SoapyDevice,
    rates: &RateModel,
    rate_hz: u64,
    bandwidth_hz: u64,
) -> Result<Rate, RateError> {
    let set = |hz: u64| -> Result<Rate, RateError> {
        dev.set_sample_rate(hz as f64)
            .map_err(|e| RateError::Io(format!("soapy set_sample_rate({hz}): {e}")))?;
        let actual = dev
            .sample_rate()
            .map_err(|e| RateError::Io(format!("soapy sample_rate: {e}")))?
            .round() as u64;
        if actual == 0 {
            return Err(RateError::Io(
                "soapy sample_rate: device reports 0 Hz".into(),
            ));
        }
        Ok(Rate { asked: hz, actual })
    };
    let mut got = set(rate_hz)?;
    if got.actual < bandwidth_hz
        && let Some(next) = next_rate_above(rates, got.actual.max(got.asked))
    {
        got = set(next)?;
    }
    if got.actual < bandwidth_hz {
        return Err(RateError::Narrow(format!(
            "soapy: device gives {} Hz for {} Hz, below the {bandwidth_hz} Hz band",
            got.actual, got.asked
        )));
    }
    Ok(got)
}

/// A running reader thread; dropping it asks the thread to stop (it exits
/// after the read in progress, at most 100 ms, and deactivates the stream).
struct Reader {
    cmds: std_mpsc::Sender<Cmd>,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl Reader {
    fn alive(&self) -> bool {
        self.handle.as_ref().is_some_and(|h| !h.is_finished())
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// A SoapySDR device's receive channel (the one its driver addresses, or the
/// one [`Port::set_input`] chose) as a push [`Port`]. Nothing
/// touches the device until the first `tune`; dropping the source stops its
/// reader thread. The broadcast lives as long as the source, so receivers
/// taken before a fault (the node's ring feeder) resume after a retune; a
/// reader's end is reported through [`Port::fault`].
pub struct SoapySource {
    id: SourceId,
    caps: Capabilities,
    dev: Arc<dyn SoapyDevice>,
    freq: Vec<RangeHz>,
    rates: Arc<RateModel>,
    format: WireFormat,
    tx: broadcast::Sender<IqBlock>,
    /// The raw blocks of a `CS16` stream ([`SoapySource::raw_sc16`]).
    raw: broadcast::Sender<Sc16Block>,
    status: Arc<Mutex<Status>>,
    reader: Mutex<Option<Reader>>,
    retune_timeout: Duration,
    ppm: f64,
    /// How long a tune takes to settle after `set_frequency` returns.
    settle: Duration,
    /// Set with the fault when the reader gave the device up as lost: the
    /// device is never called again and `tune` refuses.
    lost: Arc<AtomicBool>,
    /// Serialises `tune`, which may wait on the reader thread.
    gate: tokio::sync::Mutex<()>,
    /// The sample depths the device's link can carry (empty: one depth).
    links: Vec<LinkDepth>,
    /// The bits of the depth the next stream opens at (`None`: the driver's
    /// default, no stream argument).
    bits: Mutex<Option<u8>>,
    /// Where the device is attached ([`Port::attachment`]), as the worker found
    /// it; `None` until it is set, or where it cannot be told.
    attachment: Option<String>,
}

impl SoapySource {
    /// Query the device's ranges and formats once; no streaming yet. As
    /// [`SoapySource::with_device_args`] with no device arguments.
    pub fn with_device(id: SourceId, dev: Arc<dyn SoapyDevice>) -> Result<Self, PortError> {
        Self::with_device_args(id, dev, "")
    }

    /// Query the device's ranges and formats once; no streaming yet. `args`
    /// (the SoapySDR device arguments it was opened with) and its driver key
    /// decide whether it is a UHD device, whose rate range is probed at its
    /// maximum clock (see [`probe_rate_ranges`]) and whose rates are exact
    /// divisors of that clock (see [`uhd_ladder`]). The settle after a tune is
    /// the radio's (see [`front_end`]) until [`SoapySource::with_settle`].
    pub fn with_device_args(
        id: SourceId,
        dev: Arc<dyn SoapyDevice>,
        args: &str,
    ) -> Result<Self, PortError> {
        let io = |e: String| PortError::Io(format!("soapy {}: {e}", dev.driver_key()));
        let probe = is_uhd(args, &dev.driver_key());
        let rates = probe_rate_ranges(dev.as_ref(), probe).map_err(io)?;
        if probe {
            let max = rates.iter().map(|r| r.max_hz).fold(0.0, f64::max);
            eprintln!(
                "zeta-source-soapy: {}: sample-rate range max {} Hz after probe",
                id.0,
                max.round() as u64
            );
        }
        let caps = capabilities(dev.as_ref(), &rates).map_err(io)?;
        let rates = Arc::new(if probe {
            uhd_ladder(&rates)
        } else {
            RateModel::Ranges(rates)
        });
        let freq = dev.frequency_ranges().map_err(io)?;
        let (native, supported) = dev.formats().map_err(io)?;
        let format = pick_format(native, &supported).map_err(PortError::Unsupported)?;
        let status = Status {
            gain: read_gain(dev.as_ref()),
            input: read_input(&id, dev.as_ref()),
            ..Status::default()
        };
        let fe = front_end(&dev.driver_key(), &dev.hardware_key());
        let links = link_depths(dev.as_ref(), &fe);
        Ok(Self {
            id,
            caps,
            dev,
            freq,
            rates,
            format,
            tx: broadcast::channel(BROADCAST_CAPACITY).0,
            raw: broadcast::channel(BROADCAST_CAPACITY).0,
            status: Arc::new(Mutex::new(status)),
            reader: Mutex::new(None),
            retune_timeout: RETUNE_ACK,
            ppm: 0.0,
            settle: fe.settle,
            lost: Arc::new(AtomicBool::new(false)),
            gate: tokio::sync::Mutex::new(()),
            links,
            bits: Mutex::new(None),
            attachment: None,
        })
    }

    /// Correct a device that reads `ppm` parts per million high: the hardware
    /// is tuned that much higher than every frequency this source reports
    /// (`current`, blocks, the band keep the requested centre).
    pub fn with_ppm(mut self, ppm: f64) -> Self {
        self.ppm = ppm;
        self
    }

    /// How long a tune takes to settle after the device's `set_frequency`
    /// returns, in place of the radio's default (see [`front_end`];
    /// `settle_ms=` in the device args): the reader discards the samples taken
    /// until then (see the module's notes).
    pub fn with_settle(mut self, d: Duration) -> Self {
        self.settle = d;
        self
    }

    /// Assert the part of a capture the device's front end passes flat
    /// (`usable=` in the device args), in place of
    /// [`crate::caps::USABLE_DEFAULT`]: the record's `usable_fraction`.
    pub fn with_usable(mut self, usable: f64) -> Self {
        self.caps.usable_fraction = Claim::Asserted(usable);
        self
    }

    /// How long `tune` waits for the reader thread to apply a retune
    /// (default 2 s); past it the port faults with `soapy retune timed out`.
    /// `set_gain` waits as long, `set_input` two and a half times as long
    /// ([`INPUT_ACK`], 5 s, at the default).
    pub fn with_retune_timeout(mut self, d: Duration) -> Self {
        self.retune_timeout = d;
        self
    }

    /// The rates this source asks its device for, built at open.
    pub fn rate_model(&self) -> &RateModel {
        &self.rates
    }

    /// Replace the capability record's `max_bandwidth_hz` (the worker's rate
    /// cap, measured by [`crate::probe::probe_rate_cap`] or asserted by
    /// `max_rate_hz=`), before the source is shared. A later `tune` never
    /// changes it.
    pub fn set_max_bandwidth(&mut self, claim: Claim<Hz>) {
        self.caps.max_bandwidth_hz = claim;
    }

    /// The device's serial number, as its driver names it; `None` when it names
    /// none.
    pub fn serial(&self) -> Option<String> {
        self.dev.serial()
    }

    /// Record where the device is attached (a USB radio's
    /// [`crate::attach::usb_attachment`]), which [`Port::attachment`] then
    /// reports, before the source is shared.
    pub fn set_attachment(&mut self, a: Option<String>) {
        self.attachment = a;
    }

    /// The device's samples as it gives them, around [`Port::subscribe`], for
    /// a worker's `sc16` ring: `Some` when the stream's format (the host's, the
    /// one the reader reads) is `CS16`, `None` for a `CS8` or `CF32` device.
    /// Its blocks follow the same tunes, windows and stamps as the port's, so
    /// both obey [`Port::tune`]'s contract; while a raw receiver lives the
    /// reader reads them unconverted and converts only for `subscribe`'s.
    pub fn raw_sc16(&self) -> Option<Sc16Receiver> {
        (self.format == WireFormat::Cs16).then(|| self.raw.subscribe())
    }

    /// The sample depths the device's link can carry, deepest first, read at
    /// open; empty for a device with one.
    pub fn link_depths(&self) -> &[LinkDepth] {
        &self.links
    }

    /// Fill the capability record's `depths` (each depth's rate cap, from
    /// [`crate::probe::probe_depths`] or [`crate::probe::asserted_depths`])
    /// and run the source at `own`, one of them (see
    /// [`crate::probe::own_depth`]): the record's `max_bandwidth_hz` becomes
    /// `own`'s cap, the figure for the source's own depth. Before the source
    /// is shared; a later [`Port::set_depth`] changes the depth in force, never
    /// the record.
    pub fn set_depths(&mut self, depths: Vec<Depth>, own: u8) {
        if let Some(d) = depths.iter().find(|d| d.bits == own) {
            self.caps.max_bandwidth_hz = d.max_bandwidth_hz.clone();
            *self.bits.get_mut().unwrap() = Some(own);
        }
        self.caps.depths = depths;
    }

    /// Open the next stream at the link depth of `bits` (`None`: the
    /// driver's default): the stream is stopped, its reader waited for, and
    /// the tuning forgotten, so the next tune opens one. For the probe, which
    /// streams each depth before the record lists any, and for
    /// [`Port::set_depth`].
    pub(crate) async fn use_depth(&self, bits: Option<u8>) {
        let _gate = self.gate.lock().await;
        self.join_reader().await;
        let mut st = self.status.lock().unwrap();
        st.current = None;
        st.band = None;
        *self.bits.lock().unwrap() = bits;
    }

    /// The stream argument of the depth the next stream opens at (none for
    /// the driver's default).
    fn stream_args(&self) -> Vec<(String, String)> {
        let bits = *self.bits.lock().unwrap();
        self.links
            .iter()
            .filter(|l| Some(l.bits) == bits)
            .map(|l| l.arg.clone())
            .collect()
    }

    /// Stop the reader and wait for it to end (it deactivates its stream on
    /// the way out). The caller holds the gate.
    async fn join_reader(&self) {
        // Dropping the reader asks its thread to stop.
        let handle = self
            .reader
            .lock()
            .unwrap()
            .take()
            .and_then(|mut r| r.handle.take());
        if let Some(h) = handle {
            let _ = tokio::task::spawn_blocking(move || h.join()).await;
        }
    }

    /// Stop the stream and wait for its reader to end, which deactivates and closes the
    /// stream on its way out; the tuning is forgotten, so a later tune opens a new one.
    /// Dropping the source only asks the reader to stop: a process about to exit (the
    /// soapy worker) calls this first, so no driver call is still running on the reader
    /// thread while the exit tears the driver's own state down.
    pub async fn close(&self) {
        let _gate = self.gate.lock().await;
        self.join_reader().await;
        let mut st = self.status.lock().unwrap();
        st.current = None;
        st.band = None;
    }

    /// After the rate probe: stop the stream and wait for its reader to end,
    /// then forget the tuning, the probe's overflows, tune gaps, timeouts and
    /// stream restarts (the restart window too) and any fault a rung left, so the
    /// source is as a fresh open leaves it (nothing tuned, nothing counted
    /// against it). A device given up as lost keeps its fault: that is final.
    pub(crate) async fn end_probe(&self) {
        let _gate = self.gate.lock().await;
        self.join_reader().await;
        let mut st = self.status.lock().unwrap();
        st.current = None;
        st.band = None;
        st.window.clear();
        st.overflows = 0;
        st.tune_gaps = 0;
        st.timeouts = 0;
        st.restarts = 0;
        st.restart_times.clear();
        if !self.is_lost() {
            st.fault = None;
        }
    }

    /// Read overflows (samples dropped by the driver) since the source opened
    /// (the rate probe's own excluded).
    pub fn overflows(&self) -> u64 {
        self.status.lock().unwrap().overflows
    }

    /// Reads that timed out (100 ms without samples) since the source opened
    /// (the rate probe's own excluded).
    pub fn read_timeouts(&self) -> u64 {
        self.status.lock().unwrap().timeouts
    }

    /// Samples received since the source opened, the rate probe's own
    /// included: a counter that is never reset, so the difference of two reads
    /// is what arrived between them.
    pub fn samples_delivered(&self) -> u64 {
        self.status.lock().unwrap().delivered
    }

    /// Samples per second actually delivered over the last 10 s (since the
    /// last retune), for reports and the rate probe.
    pub fn measured_rate_hz(&self) -> Option<f64> {
        let st = self.status.lock().unwrap();
        let (first, last) = (st.window.front()?, st.window.back()?);
        let secs = last.0.duration_since(first.0).as_secs_f64();
        let n: u64 = st.window.iter().skip(1).map(|(_, n)| n).sum();
        (secs > 0.0).then(|| n as f64 / secs)
    }

    /// Refuse a gain the device cannot take: `None` without automatic gain, a
    /// value outside the range, any gain on a device without a gain range.
    fn check_gain(&self, db: Option<f64>) -> Result<(), PortError> {
        let Some(g) = self.status.lock().unwrap().gain else {
            return Err(PortError::Unsupported(
                "source has no adjustable gain".into(),
            ));
        };
        match db {
            None if !g.automatic_available => Err(PortError::Unsupported(format!(
                "source {} has no automatic gain",
                self.id.0
            ))),
            Some(d) if !(g.min_db..=g.max_db).contains(&d) => Err(PortError::Unsupported(format!(
                "gain_db {d} out of range {}..={} dB for source {}",
                g.min_db, g.max_db, self.id.0
            ))),
            _ => Ok(()),
        }
    }

    /// [`Port::set_gain`] on the device directly, for a source nothing streams
    /// from yet (the driver's `gain=` at open): the same checks, texts and
    /// device calls. Once the source is shared, use [`Port::set_gain`], which
    /// orders the change with retunes.
    pub fn set_gain_now(&self, db: Option<f64>) -> Result<GainInfo, PortError> {
        self.check_gain(db)?;
        if let Some(e) = self.lost_error() {
            return Err(e);
        }
        apply_gain(self.dev.as_ref(), &self.status, db).map_err(PortError::Io)
    }

    /// Refuse an input that is not one of the options read at open, and any on
    /// a device with fewer than two.
    fn check_input(&self, want: &Input) -> Result<(), PortError> {
        match &self.status.lock().unwrap().input {
            None => Err(PortError::Unsupported("source has one input".into())),
            Some(info) => info.check(want),
        }
    }

    /// [`Port::set_input`] on the device directly, for a source nothing streams
    /// from yet (the driver's `channel=` and `antenna=` at open): the same checks,
    /// texts and device calls. Once the source is shared, use [`Port::set_input`],
    /// which orders the change with retunes.
    pub fn set_input_now(&self, input: Input) -> Result<InputInfo, PortError> {
        self.check_input(&input)?;
        if let Some(e) = self.lost_error() {
            return Err(e);
        }
        self.select_now(input)
    }

    /// Put the device on `to` while no stream is open: address it, and on another
    /// channel set the gain setting in force there (a gain it refuses leaves the
    /// driver's, read back). The next tune sets the rate and centre.
    fn select_now(&self, to: Input) -> Result<InputInfo, PortError> {
        let dev = self.dev.as_ref();
        let (from, gain) = {
            let st = self.status.lock().unwrap();
            let from = st.input.as_ref().map(|i| i.current.channel);
            (from, gain_setting(&st))
        };
        select_input(dev, &to).map_err(PortError::Io)?;
        if from != Some(to.channel)
            && let Some(g) = gain
        {
            let _ = apply_gain(dev, &self.status, g);
        }
        Ok(on_input(dev, &self.status, to))
    }

    /// Whether the reader gave the device up as lost (unplugged, an overflow
    /// storm, a failed retune): final, every later `tune` refuses.
    pub fn is_lost(&self) -> bool {
        self.lost.load(Ordering::SeqCst)
    }

    /// The error of a call on a source whose device was given up as lost; no
    /// device call has been made.
    fn lost_error(&self) -> Option<PortError> {
        self.lost.load(Ordering::SeqCst).then(|| {
            let fault = self.fault().unwrap_or_default();
            PortError::Io(format!("device lost: {fault}; restart the node"))
        })
    }

    fn fail(&self, msg: String) -> PortError {
        self.status.lock().unwrap().fault = Some(msg.clone());
        PortError::Io(msg)
    }

    /// The answer on the live, unfaulted reader, retuning it when the band
    /// changed; `Ok(None)` when a new stream is needed.
    async fn retune_live(
        &self,
        center_hz: u64,
        rate_hz: u64,
        bandwidth_hz: u64,
    ) -> Result<Option<Tuning>, PortError> {
        let ack = {
            let reader = self.reader.lock().unwrap();
            let Some(r) = reader.as_ref().filter(|r| r.alive()) else {
                return Ok(None);
            };
            let st = self.status.lock().unwrap();
            if st.fault.is_some() {
                return Ok(None);
            }
            let covers = st.current.is_some_and(|c| c.bandwidth_hz.0 >= bandwidth_hz);
            if st.band == Some((center_hz, rate_hz)) && covers {
                return Ok(st.current);
            }
            let (ack, done) = oneshot::channel();
            let cmd = Cmd::Retune(Retune {
                center_hz,
                rate_hz,
                bandwidth_hz,
                ack,
            });
            if r.cmds.send(cmd).is_err() {
                return Ok(None);
            }
            done
        };
        match tokio::time::timeout(self.retune_timeout, ack).await {
            // The reader recorded the applied band in `status` before acking.
            Ok(Ok(Ok(()))) => Ok(self.status.lock().unwrap().current),
            Ok(Ok(Err(RateError::Io(m)))) => Err(PortError::Io(m)),
            // Refused: the reader kept the capture it had.
            Ok(Ok(Err(RateError::Narrow(m)))) => Err(PortError::Unsupported(m)),
            Ok(Err(_)) => Ok(None),
            Err(_) => {
                // The device is mid-retune and the reader may still apply it
                // (and then record it). Fault and stop the reader so the next
                // tune reopens, whatever band it asks for.
                if let Some(r) = self.reader.lock().unwrap().as_ref() {
                    r.stop.store(true, Ordering::Relaxed);
                }
                Err(self.fail("soapy retune timed out".into()))
            }
        }
    }

    /// Configure and activate a new stream, then start its reader thread.
    /// A rate the device gives below `bandwidth_hz` is refused
    /// (`Unsupported`) before the stream opens; `current` stays `None`.
    fn open_stream(
        &self,
        center_hz: u64,
        rate_hz: u64,
        bandwidth_hz: u64,
    ) -> Result<Tuning, PortError> {
        let dev = &self.dev;
        let rate =
            set_rate(dev.as_ref(), &self.rates, rate_hz, bandwidth_hz).map_err(|e| match e {
                RateError::Io(m) => self.fail(m),
                RateError::Narrow(m) => PortError::Unsupported(m),
            })?;
        let actual = rate.actual;
        set_centre(dev.as_ref(), center_hz, self.ppm).map_err(|m| self.fail(m))?;
        let args = self.stream_args();
        let mut rx = dev
            .open_rx(self.format, &args)
            .map_err(|e| self.fail(format!("soapy open_rx({:?}): {e}", self.format)))?;
        rx.activate()
            .map_err(|e| self.fail(format!("soapy activate: {e}")))?;
        let cur = Tuning {
            center_hz: Hz(center_hz),
            bandwidth_hz: Hz(actual),
        };
        {
            // Cleared before the thread starts, so a fault it raises sticks.
            let mut st = self.status.lock().unwrap();
            st.fault = None;
            st.current = Some(cur);
            st.band = Some((center_hz, rate_hz));
            st.window.clear();
        }
        let (cmds, cmds_rx) = std_mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let ctx = Ctx {
            id: self.id.0.clone(),
            dev: self.dev.clone(),
            format: self.format,
            rates: self.rates.clone(),
            tx: self.tx.clone(),
            raw: self.raw.clone(),
            status: self.status.clone(),
            stop: stop.clone(),
            cmds: cmds_rx,
            ppm: self.ppm,
            settle: self.settle,
            lost: self.lost.clone(),
            args,
        };
        let handle = std::thread::Builder::new()
            .name(format!("soapy-{}", self.id.0))
            .spawn(move || run(ctx, rx, center_hz, rate_hz, rate))
            .map_err(|e| self.fail(format!("soapy reader thread: {e}")))?;
        *self.reader.lock().unwrap() = Some(Reader {
            cmds,
            stop,
            handle: Some(handle),
        });
        Ok(cur)
    }
}

/// The frequency to ask the hardware for: `center_hz` raised by `ppm` parts per
/// million.
fn hw_hz(center_hz: u64, ppm: f64) -> u64 {
    (center_hz as f64 * (1.0 + ppm / 1e6)).round() as u64
}

/// Tune the hardware to `center_hz` corrected by `ppm` ([`hw_hz`]).
fn set_centre(dev: &dyn SoapyDevice, center_hz: u64, ppm: f64) -> Result<(), String> {
    let hw = hw_hz(center_hz, ppm);
    dev.set_frequency(hw as f64)
        .map_err(|e| format!("soapy set_frequency({hw}): {e}"))
}

fn out_of_range(field: &'static str, value: u64, min: u64, max: u64) -> PortError {
    PortError::OutOfRange {
        field,
        value,
        min,
        max,
        suggested: None,
    }
}

fn claim(c: &Claim<Hz>) -> u64 {
    c.value().0
}

#[async_trait]
impl Port for SoapySource {
    fn id(&self) -> &SourceId {
        &self.id
    }

    fn capabilities(&self) -> &Capabilities {
        &self.caps
    }

    /// Validates the centre against the device's ranges and, with a depth in
    /// force, the band against its cap ([`Port::depth`]), and picks the
    /// smallest supported rate at least `bandwidth_hz` wide (on a UHD device
    /// the smallest exact divisor of its master clock). A device that gives less
    /// than the band is asked once for the next rate above the request, then
    /// refused with `Unsupported`, the capture as it was. An unchanged band on a
    /// live, unfaulted reader is a no-op; a changed one is applied by the
    /// reader between reads; otherwise (first tune, fault, reader gone) the
    /// stream is (re)opened, which clears the fault. Returns the capture band:
    /// the requested centre, the device's actual sample rate wide. The reader
    /// meets the settled-samples contract by discarding the tune's backlog and
    /// settle before it sends a block at the new centre (see the module's
    /// notes); `tune` returns once the device is retuned, not after the settle.
    async fn tune(&self, t: Tuning) -> Result<Tuning, PortError> {
        let (center, bw) = (t.center_hz.0, t.bandwidth_hz.0);
        let (fmin, fmax) = (claim(&self.caps.tune_min_hz), claim(&self.caps.tune_max_hz));
        let c = center as f64;
        if !self.freq.iter().any(|r| r.min_hz <= c && c <= r.max_hz) {
            return Err(out_of_range("center_hz", center, fmin, fmax));
        }
        let depth = self.depth();
        let cap = depth.as_ref().map(|d| claim(&d.max_bandwidth_hz));
        let max_rate = cap.unwrap_or_else(|| claim(&self.caps.max_bandwidth_hz));
        if cap.is_some_and(|cap| bw > cap) {
            return Err(out_of_range("bandwidth_hz", bw, 1, max_rate));
        }
        let rate = (bw > 0)
            .then(|| pick_rate(&self.rates, bw))
            .flatten()
            .ok_or_else(|| out_of_range("bandwidth_hz", bw, 1, max_rate))?;

        if let Some(e) = self.lost_error() {
            return Err(e);
        }
        let _gate = self.gate.lock().await;
        // A call ahead of this one may have lost the device while it waited.
        if let Some(e) = self.lost_error() {
            return Err(e);
        }
        if let Some(cur) = self.retune_live(center, rate, bw).await? {
            return Ok(cur);
        }
        // A new stream: stop the old reader (finished or faulted) and wait for
        // it to deactivate its stream before the device is reconfigured.
        self.join_reader().await;
        // The reader has exited, so `lost` is final: a retune that was queued
        // when it lost the device was dropped, not applied.
        if let Some(e) = self.lost_error() {
            return Err(e);
        }
        {
            let mut st = self.status.lock().unwrap();
            st.current = None;
            st.band = None;
        }
        self.open_stream(center, rate, bw)
    }

    fn current(&self) -> Option<Tuning> {
        self.status.lock().unwrap().current
    }

    fn subscribe(&self) -> IqReceiver {
        self.tx.subscribe()
    }

    fn fault(&self) -> Option<String> {
        self.status.lock().unwrap().fault.clone()
    }

    fn gain(&self) -> Option<GainInfo> {
        self.status.lock().unwrap().gain
    }

    fn attachment(&self) -> Option<String> {
        self.attachment.clone()
    }

    fn depth(&self) -> Option<Depth> {
        let bits = (*self.bits.lock().unwrap())?;
        self.caps.depths.iter().find(|d| d.bits == bits).cloned()
    }

    /// A depth the record lists: the stream is closed and the tuning
    /// forgotten (the next tune opens a stream at it), whatever was in force.
    async fn set_depth(&self, bits: u8) -> Result<Depth, PortError> {
        let depths = &self.caps.depths;
        if depths.is_empty() {
            return Err(PortError::Unsupported("source has one sample depth".into()));
        }
        let Some(d) = depths.iter().find(|d| d.bits == bits) else {
            let listed: Vec<String> = depths.iter().map(|d| d.bits.to_string()).collect();
            return Err(PortError::Unsupported(format!(
                "source {} has no {bits}-bit depth; its link carries {}",
                self.id.0,
                listed.join(", ")
            )));
        };
        if let Some(e) = self.lost_error() {
            return Err(e);
        }
        self.use_depth(Some(bits)).await;
        Ok(d.clone())
    }

    fn stats(&self) -> Option<PortStats> {
        let measured_rate_hz = self.measured_rate_hz().map(|r| r.round() as u64);
        let st = self.status.lock().unwrap();
        Some(PortStats {
            measured_rate_hz,
            overflows: st.overflows,
            timeouts: st.timeouts,
            restarts: st.restarts,
            tune_gaps: st.tune_gaps,
        })
    }

    /// Checked against the range read at open (refusals are `Unsupported` with
    /// the op's texts), then applied by the live, unfaulted reader between
    /// reads, after any retune queued before it. Otherwise on the device
    /// directly, once a reader that is still running (faulted, or stopped after
    /// a retune timeout, and maybe inside a device call) has ended: past
    /// `retune_timeout` that is `Io` and nothing is applied. A reader that does
    /// not ack within `retune_timeout` is `Io` too, and drops the change if it
    /// has not started it (the ack is gone). A failed device call is `Io` and
    /// does not fault the port.
    async fn set_gain(&self, db: Option<f64>) -> Result<GainInfo, PortError> {
        self.check_gain(db)?;
        if let Some(e) = self.lost_error() {
            return Err(e);
        }
        let _gate = self.gate.lock().await;
        if let Some(e) = self.lost_error() {
            return Err(e);
        }
        let cmd = |ack| Cmd::Gain { db, ack };
        let bound = self.retune_timeout;
        if let Some(g) = self.on_reader("set_gain", bound, cmd).await? {
            return Ok(g);
        }
        self.reader_ended("set_gain", bound).await?;
        if let Some(e) = self.lost_error() {
            return Err(e);
        }
        apply_gain(self.dev.as_ref(), &self.status, db).map_err(PortError::Io)
    }

    fn input(&self) -> Option<InputInfo> {
        self.status.lock().unwrap().input.clone()
    }

    /// Checked against the options read at open, then applied as
    /// [`Port::set_gain`] is: by the live, unfaulted reader between reads (see
    /// the module's notes), else on the device directly once a reader still
    /// running has ended, with the same texts. The wait for the reader's ack
    /// and for a running reader's end share one bound, [`INPUT_ACK`] (scaled
    /// with `retune_timeout`), as a channel switch reopens the stream. A failed
    /// switch is `Io`, the device back on the old input.
    async fn set_input(&self, input: Input) -> Result<InputInfo, PortError> {
        self.check_input(&input)?;
        if let Some(e) = self.lost_error() {
            return Err(e);
        }
        let _gate = self.gate.lock().await;
        if let Some(e) = self.lost_error() {
            return Err(e);
        }
        let to = input.clone();
        let cmd = move |ack| Cmd::Input { input: to, ack };
        let (started, bound) = (Instant::now(), self.input_timeout());
        if let Some(info) = self.on_reader("set_input", bound, cmd).await? {
            return Ok(info);
        }
        let left = bound.saturating_sub(started.elapsed());
        self.reader_ended("set_input", left).await?;
        if let Some(e) = self.lost_error() {
            return Err(e);
        }
        self.select_now(input)
    }
}

impl SoapySource {
    /// `set_input`'s bound: [`INPUT_ACK`], scaled as `retune_timeout` is from
    /// [`RETUNE_ACK`], so a test that shortens one shortens both.
    fn input_timeout(&self) -> Duration {
        self.retune_timeout
            .mul_f64(INPUT_ACK.as_secs_f64() / RETUNE_ACK.as_secs_f64())
    }

    /// Hand the command `cmd` makes to the live, unfaulted reader and wait up
    /// to `bound` for its ack: `Ok(None)` when no reader takes it (none is
    /// live, it faulted, or it ended before applying it), so the caller goes
    /// to the device. Past the bound it is `Io` (`soapy <call> timed out`) and
    /// the ack is closed, so a reader that has not started the command skips
    /// it. The caller holds the gate.
    async fn on_reader<T: Send>(
        &self,
        call: &str,
        bound: Duration,
        cmd: impl FnOnce(oneshot::Sender<Result<T, String>>) -> Cmd + Send,
    ) -> Result<Option<T>, PortError> {
        let done = {
            let reader = self.reader.lock().unwrap();
            let live = reader.as_ref().filter(|r| r.alive());
            match live {
                Some(r) if self.status.lock().unwrap().fault.is_none() => {
                    let (ack, done) = oneshot::channel();
                    r.cmds.send(cmd(ack)).ok().map(|()| done)
                }
                _ => None,
            }
        };
        let Some(done) = done else {
            return Ok(None);
        };
        match tokio::time::timeout(bound, done).await {
            Ok(Ok(r)) => r.map(Some).map_err(PortError::Io),
            // The reader ended before applying it: the device is free.
            Ok(Err(_)) => Ok(None),
            // Dropping `done` closes the ack: the reader skips the command.
            Err(_) => Err(PortError::Io(format!("soapy {call} timed out"))),
        }
    }

    /// Wait up to `bound` for a reader thread that is still running to end, so
    /// a direct device call (`call`, named in the error) never overlaps one of
    /// its own. The reader is left in place (a later `tune` joins and replaces
    /// it).
    async fn reader_ended(&self, call: &str, bound: Duration) -> Result<(), PortError> {
        let deadline = Instant::now() + bound;
        loop {
            let running = self
                .reader
                .lock()
                .unwrap()
                .as_ref()
                .and_then(|r| r.handle.as_ref())
                .is_some_and(|h| !h.is_finished());
            if !running {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(PortError::Io(format!(
                    "soapy {call}: the reader thread has not stopped"
                )));
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
}

/// What the reader thread shares with the source.
struct Ctx {
    id: String,
    dev: Arc<dyn SoapyDevice>,
    /// The wire format the stream was opened with, for [`reopen`].
    format: WireFormat,
    rates: Arc<RateModel>,
    tx: broadcast::Sender<IqBlock>,
    raw: broadcast::Sender<Sc16Block>,
    status: Arc<Mutex<Status>>,
    stop: Arc<AtomicBool>,
    cmds: std_mpsc::Receiver<Cmd>,
    ppm: f64,
    settle: Duration,
    lost: Arc<AtomicBool>,
    /// The stream argument of the depth the stream was opened at, for
    /// [`reopen`].
    args: Vec<(String, String)>,
}

impl Ctx {
    fn fault(&self, m: String) {
        self.status.lock().unwrap().fault = Some(m);
    }

    /// Fault the source and mark its device lost (set after the fault, so a
    /// refused `tune` can name it).
    fn lose(&self, m: String) {
        self.fault(m);
        self.lost.store(true, Ordering::SeqCst);
    }

    /// Whether the next read is taken raw: a `CS16` stream someone takes the
    /// raw blocks of ([`SoapySource::raw_sc16`]).
    fn raw_read(&self) -> bool {
        self.format == WireFormat::Cs16 && self.raw.receiver_count() > 0
    }

    /// Send the raw read `raw` stamped `(t0, rate, centre)`, and its
    /// conversion into `cf32` (`buf`, as long) only while `subscribe` has
    /// receivers.
    fn send_raw(&self, at: (Timestamp, Hz, Hz), raw: &[Complex<i16>], buf: &mut [Complex<f32>]) {
        let (t0, sample_rate_hz, center_hz) = at;
        let _ = self.raw.send(Sc16Block {
            t0,
            sample_rate_hz,
            center_hz,
            samples: raw.into(),
        });
        if self.tx.receiver_count() > 0 {
            cs16_to_cf32(raw, buf);
            let _ = self.tx.send(IqBlock {
                t0,
                sample_rate_hz,
                center_hz,
                samples: (&*buf).into(),
            });
        }
    }
}

fn now_ns() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as u64)
}

fn block_len(rate_hz: u64) -> usize {
    MIN_BLOCK.max(usize::try_from(rate_hz / 100).unwrap_or(usize::MAX))
}

/// Sample-count clock: `t0 = anchor + count · 1e9 / rate`.
struct Clock {
    anchor: u64,
    count: u64,
    rate: u64,
}

impl Clock {
    fn at(&self, count: u64) -> u64 {
        self.anchor + (u128::from(count) * 1_000_000_000 / u128::from(self.rate)) as u64
    }

    /// Start counting again from `max(now, end of the last block)`.
    fn reanchor(&mut self, rate: u64) {
        self.anchor = now_ns().max(self.at(self.count));
        self.count = 0;
        self.rate = rate;
    }
}

/// A stream that is gone: what `rx` holds between closing the old stream and
/// opening the new one in [`reopen`] (and after a failed open, until the
/// reader exits).
struct Closed;

impl SoapyRx for Closed {
    fn activate(&mut self) -> Result<(), String> {
        Err("stream closed".into())
    }
    fn deactivate(&mut self) -> Result<(), String> {
        Ok(())
    }
    fn abandon(self: Box<Self>) {}
    fn read(&mut self, _: &mut [Complex<f32>], _: i64) -> Result<usize, ReadError> {
        Err(ReadError::Fatal("stream closed".into()))
    }
}

/// Close the stream and open and activate a new one in the same format and
/// depth. The old one is closed first, so the driver drops any buffer it still
/// held (SoapyHackRF keeps a half-read one across `activateStream`).
fn reopen(ctx: &Ctx, rx: &mut Box<dyn SoapyRx>) -> Result<(), String> {
    *rx = Box::new(Closed);
    open(ctx, rx)
}

/// Open and activate a new stream in `rx`'s place (which holds [`Closed`]).
fn open(ctx: &Ctx, rx: &mut Box<dyn SoapyRx>) -> Result<(), String> {
    *rx = ctx
        .dev
        .open_rx(ctx.format, &ctx.args)
        .map_err(|e| format!("soapy open_rx({:?}): {e}", ctx.format))?;
    rx.activate().map_err(|e| format!("soapy activate: {e}"))
}

/// How [`apply`] retuned.
enum Tuned {
    /// On the running stream: its `set_frequency` took `took` and returned at
    /// `returned`.
    InPlace { took: Duration, returned: Instant },
    /// The stream was closed and a new one opened.
    Reopened,
}

/// Apply a retune between reads: a rate change (or a rate short of the band)
/// closes the stream before the rate and frequency are set, then opens a new
/// one, so the device is never reconfigured under an active stream. `picked`
/// is the rate picked for the stream running at `rate`. A refused rate
/// restores `rate.asked` and reopens the stream on the old centre (the
/// frequency is set only once the rate holds); a device error leaves the
/// stream to fault.
fn apply(
    ctx: &Ctx,
    rx: &mut Box<dyn SoapyRx>,
    cmd: &Retune,
    picked: u64,
    rate: Rate,
) -> Result<(Rate, Tuned), RateError> {
    let io = RateError::Io;
    let dev = ctx.dev.as_ref();
    if cmd.rate_hz == picked && rate.actual >= cmd.bandwidth_hz {
        let called = Instant::now();
        set_centre(dev, cmd.center_hz, ctx.ppm).map_err(io)?;
        let returned = Instant::now();
        let took = returned.duration_since(called);
        return Ok((rate, Tuned::InPlace { took, returned }));
    }
    *rx = Box::new(Closed);
    let got = match set_rate(dev, &ctx.rates, cmd.rate_hz, cmd.bandwidth_hz) {
        Err(RateError::Narrow(m)) => {
            set_rate_again(dev, &ctx.rates, rate).map_err(io)?;
            open(ctx, rx).map_err(io)?;
            return Err(RateError::Narrow(m));
        }
        r => r?,
    };
    set_centre(dev, cmd.center_hz, ctx.ppm).map_err(io)?;
    open(ctx, rx).map_err(io)?;
    Ok((got, Tuned::Reopened))
}

/// Set the rate a stream ran at (`rate.asked`) again, and check the device
/// gives what it gave then (`rate.actual`).
fn set_rate_again(dev: &dyn SoapyDevice, rates: &RateModel, rate: Rate) -> Result<(), String> {
    let back = set_rate(dev, rates, rate.asked, 0).map_err(|e| match e {
        RateError::Io(m) | RateError::Narrow(m) => m,
    })?;
    if back.actual != rate.actual {
        return Err(format!(
            "soapy: restoring {} Hz gave {} Hz, not {} Hz",
            rate.asked, back.actual, rate.actual
        ));
    }
    Ok(())
}

/// How [`switch`] ended.
enum Switch {
    /// The device is on the new input, its stream as `Tuned` left it.
    To(Tuned),
    /// A step failed (the message) and the device is back on the old input.
    Back(Tuned, String),
    /// A step failed and so did the way back: the device is lost.
    Lost(String),
}

/// Put the device on `to` from `from` between reads, the stream at `center`
/// and `rate`. On the stream's channel the antenna is set on the running
/// stream; on another the stream is opened again there ([`reopen_on`]). A
/// step that fails takes the device back to `from` the same way.
fn switch(
    ctx: &Ctx,
    rx: &mut Box<dyn SoapyRx>,
    from: &Input,
    to: &Input,
    center: u64,
    rate: Rate,
) -> Switch {
    let gain = gain_setting(&ctx.status.lock().unwrap());
    let in_place = from.channel == to.channel;
    let on = |rx: &mut Box<dyn SoapyRx>, input: &Input| -> Result<Tuned, String> {
        if !in_place {
            return reopen_on(ctx, rx, input, center, rate, gain).map(|()| Tuned::Reopened);
        }
        let called = Instant::now();
        select_input(ctx.dev.as_ref(), input)?;
        let returned = Instant::now();
        let took = returned.duration_since(called);
        Ok(Tuned::InPlace { took, returned })
    };
    match on(rx, to) {
        Ok(tuned) => Switch::To(tuned),
        Err(e) => match on(rx, from) {
            Ok(tuned) => Switch::Back(tuned, e),
            Err(back) => Switch::Lost(format!(
                "{e}; back to ch {} {}: {back}",
                from.channel, from.antenna
            )),
        },
    }
}

/// Close the stream and open a new one on `input` ([`open`]), with the rate
/// and centre in force set there, and the gain setting in force (`gain`, as
/// [`apply_gain`] takes it): a gain the channel refuses leaves its own, read
/// after the switch ([`on_input`]), and is no failure.
fn reopen_on(
    ctx: &Ctx,
    rx: &mut Box<dyn SoapyRx>,
    input: &Input,
    center: u64,
    rate: Rate,
    gain: Option<Option<f64>>,
) -> Result<(), String> {
    let dev = ctx.dev.as_ref();
    *rx = Box::new(Closed);
    select_input(dev, input)?;
    set_rate_again(dev, &ctx.rates, rate)?;
    set_centre(dev, center, ctx.ppm)?;
    if let Some(g) = gain {
        let _ = apply_gain(dev, &ctx.status, g);
    }
    open(ctx, rx)
}

/// The read length while a tune settles at `rate_hz`: a millisecond of
/// samples, at least [`MIN_SETTLE_CHUNK`], so the reader sees when the
/// driver's backlog has drained.
fn settle_chunk(rate_hz: u64) -> usize {
    MIN_SETTLE_CHUNK.max(usize::try_from(rate_hz / 1000).unwrap_or(usize::MAX))
}

/// Samples in `d` at `rate_hz`.
fn samples_in(d: Duration, rate_hz: u64) -> u64 {
    let n = (d.as_nanos() * u128::from(rate_hz)).div_ceil(1_000_000_000);
    u64::try_from(n).unwrap_or(u64::MAX)
}

/// Whether a read of `n` samples that took `wall` had to wait for them: its
/// wall time at least half the time they span at `rate_hz`.
fn waited(n: usize, wall: Duration, rate_hz: u64) -> bool {
    wall * 2 >= Duration::from_secs_f64(n as f64 / rate_hz as f64)
}

/// The reads a tune discards, so the first block at its centre holds only
/// samples taken after it settled (see the module's notes).
enum Window {
    /// After a `set_frequency` in place: reads are dropped until one that
    /// started at least `settle` after `returned` had to wait for its samples
    /// or brought the samples dropped to `cap`.
    InPlace {
        returned: Instant,
        settle: Duration,
        cap: u64,
        dropped: u64,
    },
    /// After the stream (re)opened: `left` samples more.
    Opened { left: u64 },
}

impl Window {
    /// The window after `tuned` at `rate_hz` with `settle`; `None` when
    /// nothing is to be dropped (a reopen with no settle). `behind` is how far
    /// the reads were behind the wall clock when the call was made: a tune in
    /// place drops that backlog too (a reopened stream has none).
    fn after(tuned: Tuned, settle: Duration, rate_hz: u64, behind: Duration) -> Option<Self> {
        match tuned {
            Tuned::InPlace { took, returned } => Some(Window::InPlace {
                returned,
                settle,
                cap: samples_in(behind + took + settle, rate_hz) + settle_chunk(rate_hz) as u64,
                dropped: 0,
            }),
            Tuned::Reopened => {
                let left = samples_in(settle, rate_hz);
                (left > 0).then_some(Window::Opened { left })
            }
        }
    }

    /// How many samples the next read asks for.
    fn read_len(&self, rate_hz: u64) -> usize {
        let chunk = settle_chunk(rate_hz);
        match self {
            Window::InPlace { .. } => chunk,
            Window::Opened { left } => chunk.min(usize::try_from(*left).unwrap_or(usize::MAX)),
        }
    }

    /// Drop a read of `n` samples that started at `started` and took `wall`;
    /// whether the window has ended with it.
    fn drop_read(&mut self, n: usize, started: Instant, wall: Duration, rate_hz: u64) -> bool {
        match self {
            Window::InPlace {
                returned,
                settle,
                cap,
                dropped,
            } => {
                *dropped += n as u64;
                let waited = waited(n, wall, rate_hz);
                let settled = started.saturating_duration_since(*returned) >= *settle;
                // The cap alone never ends the window: a read that started
                // inside the settle can only be followed by samples taken in it.
                settled && (waited || *dropped >= *cap)
            }
            Window::Opened { left } => {
                *left = left.saturating_sub(n as u64);
                *left == 0
            }
        }
    }
}

/// The reader thread. Exits on stop, on no receivers on either side (the
/// port's and the raw path's), or with a fault (set before the stream is
/// deactivated). While the raw path has a receiver it reads `CS16` samples
/// as they are and sends them, converted for the port only while it has
/// receivers; the tune's window, the clock and the guards come before that
/// split, so both sides get the same samples. A fatal read, a device call failing in a
/// retune, [`QUIET_READS`] timeouts or [`MAX_OVERFLOW_RUN`] overflows mean the
/// device is lost: the fault and `lost` are set and the stream is abandoned,
/// with no further native call on it. Every other exit deactivates. A block
/// that would end more than [`MAX_AHEAD_NS`] after now is not sent: the
/// stream is reopened and reads are discarded until the wall clock passes the
/// last block sent (`catch_up`), then the clock anchors there. After the
/// stream opens and after each retune or switch of input ([`switch`]), the
/// tune's [`Window`] is dropped first.
fn run(ctx: Ctx, mut rx: Box<dyn SoapyRx>, mut center: u64, mut picked: u64, mut rate: Rate) {
    // A reopen continues after the previous stream's last block.
    let last_end = ctx.status.lock().unwrap().last_end;
    let mut clock = Clock {
        anchor: now_ns().max(last_end),
        count: 0,
        rate: rate.actual,
    };
    let mut buf = vec![Complex::new(0.0f32, 0.0); block_len(rate.actual)];
    // The raw path's reads, as long as `buf` once it is used.
    let mut buf16: Vec<Complex<i16>> = Vec::new();
    let mut quiet = 0u32;
    let mut overflow_run = 0u32;
    // Whether the device is lost, so the exit abandons the stream.
    let mut lost = false;
    // After a restart: the end of the last block sent, which the wall clock
    // must pass before a block is sent again.
    let mut catch_up: Option<u64> = None;
    // When a read last left the driver with no backlog, and the samples read
    // since (see `behind` below).
    let mut drained_at = (Instant::now(), 0u64);
    // The stream was just opened at its centre: its settle is dropped first.
    let mut window = Window::after(Tuned::Reopened, ctx.settle, rate.actual, Duration::ZERO);
    loop {
        let listened = ctx.tx.receiver_count() > 0 || ctx.raw.receiver_count() > 0;
        if ctx.stop.load(Ordering::Relaxed) || !listened {
            break;
        }
        if let Ok(cmd) = ctx.cmds.try_recv() {
            // How far the reads are behind as the command comes: the driver's
            // backlog, which a tune's window drops as well. It is the time
            // since a read last drained the driver less the time the samples
            // read since then span.
            let (at, read) = drained_at;
            let read = Duration::from_secs_f64(read as f64 / clock.rate as f64);
            let behind = at.elapsed().saturating_sub(read);
            let cmd = match cmd {
                Cmd::Retune(cmd) => cmd,
                // A closed ack: the caller timed out and reported the change
                // as failed, so it is not applied.
                Cmd::Gain { ack, .. } if ack.is_closed() => continue,
                Cmd::Gain { db, ack } => {
                    let _ = ack.send(apply_gain(ctx.dev.as_ref(), &ctx.status, db));
                    continue;
                }
                Cmd::Input { ack, .. } if ack.is_closed() => continue,
                Cmd::Input { input, ack } => {
                    let from = ctx.status.lock().unwrap().input.clone();
                    let Some(from) = from.map(|i| i.current) else {
                        let _ = ack.send(Err("source has one input".into()));
                        continue;
                    };
                    let (tuned, on, done) = match switch(&ctx, &mut rx, &from, &input, center, rate)
                    {
                        Switch::To(tuned) => (tuned, input, Ok(())),
                        Switch::Back(tuned, m) => (tuned, from, Err(m)),
                        Switch::Lost(m) => {
                            ctx.lose(m.clone());
                            lost = true;
                            let _ = ack.send(Err(m));
                            break;
                        }
                    };
                    let info = on_input(ctx.dev.as_ref(), &ctx.status, on);
                    {
                        let mut st = ctx.status.lock().unwrap();
                        st.window.clear();
                        if matches!(tuned, Tuned::Reopened) {
                            st.restarts += 1;
                        }
                    }
                    if matches!(tuned, Tuned::Reopened) {
                        drained_at = (Instant::now(), 0);
                    }
                    clock.reanchor(clock.rate);
                    window = Window::after(tuned, ctx.settle, clock.rate, behind);
                    let _ = ack.send(done.map(|()| info));
                    continue;
                }
            };
            match apply(&ctx, &mut rx, &cmd, picked, rate) {
                Ok((got, tuned)) => {
                    let actual = got.actual;
                    center = cmd.center_hz;
                    picked = cmd.rate_hz;
                    rate = got;
                    clock.reanchor(actual);
                    if matches!(tuned, Tuned::Reopened) {
                        // A new stream, perhaps at another rate: no backlog.
                        drained_at = (Instant::now(), 0);
                    }
                    window = Window::after(tuned, ctx.settle, actual, behind);
                    buf.resize(block_len(actual), Complex::new(0.0, 0.0));
                    {
                        let mut st = ctx.status.lock().unwrap();
                        st.window.clear();
                        st.band = Some((cmd.center_hz, cmd.rate_hz));
                        st.current = Some(Tuning {
                            center_hz: Hz(cmd.center_hz),
                            bandwidth_hz: Hz(actual),
                        });
                    }
                    let _ = cmd.ack.send(Ok(()));
                }
                Err(RateError::Narrow(m)) => {
                    // The old capture runs on, on a stream opened again after
                    // the rate was restored; it restarts after the gap.
                    clock.reanchor(clock.rate);
                    window = Window::after(Tuned::Reopened, ctx.settle, clock.rate, Duration::ZERO);
                    let _ = cmd.ack.send(Err(RateError::Narrow(m)));
                }
                Err(RateError::Io(m)) => {
                    ctx.lose(m.clone());
                    lost = true;
                    let _ = cmd.ack.send(Err(RateError::Io(m)));
                    break;
                }
            }
            continue;
        }
        let len = window
            .as_ref()
            .map_or(buf.len(), |w| w.read_len(clock.rate));
        let raw = ctx.raw_read();
        if raw {
            buf16.resize(buf.len(), Complex::new(0, 0));
        }
        let started = Instant::now();
        let got = match raw {
            true => rx.read_sc16(&mut buf16[..len], READ_TIMEOUT_US),
            false => rx.read(&mut buf[..len], READ_TIMEOUT_US),
        };
        let wall = started.elapsed();
        // A read that had to wait for its samples found fewer in the driver
        // than it asked for when it started, so the driver is drained from
        // its start, and none of its samples count: a thread woken late
        // leaves a backlog behind them, and this overstates it by one read at
        // most. A read that got none leaves none; after an overflow none is
        // assumed, as the clock anchors again there.
        match got {
            Ok(n) if n > 0 && waited(n, wall, clock.rate) => drained_at = (started, 0),
            Ok(n) if n > 0 => drained_at.1 += n as u64,
            Ok(_) | Err(ReadError::Timeout | ReadError::Overflow) => {
                drained_at = (Instant::now(), 0);
            }
            Err(ReadError::Fatal(_)) => {}
        }
        match got {
            Ok(n) if n > 0 => {
                quiet = 0;
                overflow_run = 0;
                if let Some(w) = &mut window {
                    // Received, so counted as delivered, but never sent.
                    ctx.status.lock().unwrap().delivered += n as u64;
                    if w.drop_read(n, started, wall, clock.rate) {
                        window = None;
                        clock.reanchor(clock.rate);
                    }
                    continue;
                }
                if let Some(t) = catch_up {
                    let now = now_ns();
                    if now < t {
                        continue;
                    }
                    clock.anchor = now.max(t);
                    clock.count = 0;
                    catch_up = None;
                }
                let end = clock.at(clock.count + n as u64);
                let now = now_ns();
                if end > now + MAX_AHEAD_NS {
                    let lead_ms = (end - now) / 1_000_000;
                    let (restarts, last_end) = {
                        let mut st = ctx.status.lock().unwrap();
                        st.restarts += 1;
                        let at = Instant::now();
                        st.restart_times.push_back(at);
                        while st
                            .restart_times
                            .front()
                            .is_some_and(|t| at.duration_since(*t) > RESTART_WINDOW)
                        {
                            st.restart_times.pop_front();
                        }
                        (st.restart_times.len(), st.last_end)
                    };
                    if restarts > MAX_RESTARTS as usize {
                        ctx.fault(format!(
                            "soapy: samples arrive faster than {} Hz ({restarts} stream restarts in {RESTART_WINDOW:?})",
                            clock.rate
                        ));
                        break;
                    }
                    eprintln!(
                        "zeta: soapy {}: samples ran {lead_ms} ms ahead of the clock; stream restarted",
                        ctx.id
                    );
                    if let Err(m) = reopen(&ctx, &mut rx) {
                        ctx.lose(m);
                        lost = true;
                        break;
                    }
                    catch_up = Some(last_end);
                    continue;
                }
                let t0 = clock.at(clock.count);
                clock.count += n as u64;
                {
                    let mut st = ctx.status.lock().unwrap();
                    let now = Instant::now();
                    st.last_end = end;
                    st.window.push_back((now, n as u64));
                    st.delivered += n as u64;
                    while st
                        .window
                        .front()
                        .is_some_and(|(t, _)| now.duration_since(*t) > RATE_WINDOW)
                    {
                        st.window.pop_front();
                    }
                }
                let at = (Timestamp(t0), Hz(clock.rate), Hz(center));
                // A side without receivers is checked at the loop's top.
                if raw {
                    ctx.send_raw(at, &buf16[..n], &mut buf[..n]);
                } else {
                    let _ = ctx.tx.send(IqBlock {
                        t0: at.0,
                        sample_rate_hz: at.1,
                        center_hz: at.2,
                        samples: buf[..n].into(),
                    });
                }
            }
            // A zero-length read counts as a timeout: no samples arrived.
            Ok(_) | Err(ReadError::Timeout) => {
                quiet += 1;
                ctx.status.lock().unwrap().timeouts += 1;
                if quiet >= QUIET_READS {
                    ctx.lose("no samples for 1000 ms (device unplugged?)".into());
                    lost = true;
                    break;
                }
            }
            Err(ReadError::Overflow) => {
                {
                    // Inside a tune's window the reader was blocked in its own
                    // call: a tune gap, among samples dropped anyway.
                    let mut st = ctx.status.lock().unwrap();
                    match window {
                        Some(_) => st.tune_gaps += 1,
                        None => st.overflows += 1,
                    }
                }
                overflow_run += 1;
                if overflow_run >= MAX_OVERFLOW_RUN {
                    ctx.lose(format!(
                        "overflow storm: {MAX_OVERFLOW_RUN} overflows with no samples"
                    ));
                    lost = true;
                    break;
                }
                clock.reanchor(clock.rate);
            }
            Err(ReadError::Fatal(m)) => {
                ctx.lose(format!("read failed: {m}"));
                lost = true;
                break;
            }
        }
    }
    if lost {
        rx.abandon();
    } else {
        let _ = rx.deactivate();
    }
}
