//! Scriptable in-memory device for tests (feature `test-mock`).
//!
//! Reads follow a script ([`MockDevice::with_reads`], [`MockDevice::push_reads`]);
//! an empty script reads as timeouts, or with [`MockDevice::with_paced_reads`]
//! as a real-time stream at the rate set, which [`MockDevice::pace_at`] can make
//! short or overflowing at a given rate (for the rate probe), and
//! [`MockDevice::with_tune_garbage`] can make each tune leave a backlog and
//! unsettled samples behind, as a real radio's does. A device can name link
//! formats under SoapyUHD's `WIRE` stream argument
//! ([`MockDevice::with_wire_formats`]), and a stream opened with one can
//! overflow at a rate the others keep up with ([`MockDevice::overflow_at_wire`]).
//!
//! The device's native format is `CS8` unless [`MockDevice::with_native`]
//! says otherwise. A stream opened in `CS16` gives 16-bit samples, as a
//! driver's does: [`SoapyRx::read_sc16`] the samples themselves, `read` them
//! converted by [`cs16_to_cf32`]. Its scripted samples are then `v - jv` for
//! the running count `v` modulo 32768, and the tune garbage's marks
//! [`STALE_SC16`] and [`UNSETTLED_SC16`] with the index modulo 32768.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use num_complex::Complex;

use crate::convert::cs16_to_cf32;
use crate::device::{RangeHz, ReadError, SoapyDevice, SoapyRx, WireFormat};

/// With [`MockDevice::with_tune_garbage`]: the `re` of a paced sample taken
/// before the last `set_frequency` returned (the old band and the tune's
/// zeros, still in the driver's buffer).
pub const STALE: f32 = -1.0;
/// With [`MockDevice::with_tune_garbage`]: the `re` of a paced sample taken
/// after the last `set_frequency` returned but within its settle.
pub const UNSETTLED: f32 = -2.0;
/// [`STALE`] on a stream opened in `CS16` (read with
/// [`SoapyRx::read_sc16`]); it reads as -1.0 converted.
pub const STALE_SC16: i16 = i16::MIN;
/// [`UNSETTLED`] on a stream opened in `CS16`; it reads as -0.5 converted.
pub const UNSETTLED_SC16: i16 = -16_384;

/// What each tune leaves behind ([`MockDevice::with_tune_garbage`]).
struct TuneGarbage {
    backlog: usize,
    settle: Duration,
    /// When the last `set_frequency` returned.
    returned: Mutex<Option<Instant>>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum MockRead {
    Samples(usize),
    /// `n` samples after blocking for `ms` (a read that holds the reader).
    Slow(usize, u64),
    Timeout,
    Overflow,
    Fatal(String),
    /// The device vanishes (an unplug): from this read on every read is
    /// `Fatal(msg)` (the rest of the script is not consumed), and every later
    /// device or stream call is recorded by [`MockDevice::calls_after_gone`]
    /// and fails with `device gone`.
    Gone(String),
}

/// The unplug state shared by a device and its streams: the message once
/// gone, and the calls made after.
#[derive(Default)]
struct Gone {
    msg: Mutex<Option<String>>,
    after: Mutex<Vec<String>>,
}

impl Gone {
    /// Record `op` and fail when the device is gone.
    fn touch(&self, op: &str) -> Result<(), String> {
        if self.msg.lock().unwrap().is_some() {
            self.after.lock().unwrap().push(op.into());
            return Err("device gone".into());
        }
        Ok(())
    }
}

pub struct MockDevice {
    driver: String,
    freq: Vec<RangeHz>,
    rates: Vec<RangeHz>,
    native: Option<WireFormat>,
    formats: Vec<WireFormat>,
    channels: usize,
    reads: Arc<Mutex<VecDeque<MockRead>>>,
    calls: Arc<Mutex<Vec<String>>>,
    /// `(call, thread name)` of each control call, in order.
    threads: Mutex<Vec<(String, String)>>,
    /// Control calls in progress, and how often one started while another ran.
    in_flight: AtomicUsize,
    overlaps: AtomicUsize,
    rate: Arc<Mutex<f64>>,
    /// With paced reads: `(rate, delivered, overflow_every)` per rate set by
    /// [`MockDevice::pace_at`].
    paced: Option<Arc<Vec<Pace>>>,
    fails: Arc<Mutex<Vec<(String, String)>>>,
    delays: Mutex<Vec<(String, u64)>>,
    /// `(floor, ceiling)`: the reported rate range's maximum follows the last
    /// set rate within these bounds, as a UHD device's follows its master clock.
    follow: Option<(f64, f64)>,
    /// With `follow`: refuse a rate above the ceiling instead of clamping it.
    refuse_above: bool,
    /// A UHD master clock: rates are the clock over an integer.
    decimation: Option<f64>,
    /// `(fraction, reads)`: the next `reads` answers of `sample_rate` come
    /// back `fraction` short of the rate set.
    shortfall: Mutex<(f64, usize)>,
    range_reads: Mutex<usize>,
    /// Whether the device has automatic gain (default true).
    gain_mode_available: bool,
    /// Per channel, `(db, automatic)`: the gain set and whether automatic gain
    /// is on.
    gain: Mutex<Vec<(f64, bool)>>,
    /// `(channel, min, max)`: a channel's own gain range in dB, in place of
    /// [`GAIN_RANGE_DB`].
    gain_ranges: Vec<(usize, f64, f64)>,
    /// The antenna ports each channel lists.
    antennas: Vec<Vec<String>>,
    /// The channel addressed and its antenna.
    selected: Mutex<(usize, String)>,
    /// Streams open (opened and not yet dropped).
    open_streams: Arc<AtomicUsize>,
    gone: Arc<Gone>,
    hardware: String,
    garbage: Option<Arc<TuneGarbage>>,
    /// The options of the `WIRE` stream argument.
    wires: Vec<String>,
    /// `WIRE` values a stream will not open with.
    refused_wires: Vec<String>,
    /// The serial the hardware information names (default none).
    serial: Option<String>,
}

/// The stream argument a device names its link formats under (SoapyUHD's).
const WIRE: &str = "WIRE";

/// A channel's gain range in dB unless [`MockDevice::with_gain_range_on`]
/// gives it another.
const GAIN_RANGE_DB: (f64, f64) = (0.0, 76.0);

impl MockDevice {
    pub fn hackrf_like() -> Self {
        Self {
            driver: "hackrf".into(),
            freq: vec![RangeHz {
                min_hz: 1e6,
                max_hz: 6e9,
                step_hz: 0.0,
            }],
            rates: vec![RangeHz {
                min_hz: 1e6,
                max_hz: 20e6,
                step_hz: 0.0,
            }],
            native: Some(WireFormat::Cs8),
            formats: vec![WireFormat::Cs8, WireFormat::Cs16, WireFormat::Cf32],
            channels: 1,
            reads: Arc::default(),
            calls: Arc::default(),
            threads: Mutex::default(),
            in_flight: AtomicUsize::new(0),
            overlaps: AtomicUsize::new(0),
            rate: Arc::new(Mutex::new(0.0)),
            paced: None,
            fails: Arc::default(),
            delays: Mutex::default(),
            follow: None,
            refuse_above: false,
            decimation: None,
            shortfall: Mutex::new((0.0, 0)),
            range_reads: Mutex::new(0),
            gain_mode_available: true,
            gain: Mutex::new(vec![(0.0, false)]),
            gain_ranges: Vec::new(),
            antennas: vec![vec!["TX/RX".into()]],
            selected: Mutex::new((0, "TX/RX".into())),
            open_streams: Arc::default(),
            gone: Arc::default(),
            hardware: String::new(),
            garbage: None,
            wires: Vec::new(),
            refused_wires: Vec::new(),
            serial: None,
        }
    }

    /// The serial number the device's hardware information names (default
    /// none), as a driver names a USB radio's.
    pub fn with_serial(mut self, s: &str) -> Self {
        self.serial = Some(s.into());
        self
    }

    /// The link formats the device names as the options of its `WIRE`
    /// stream argument (default none), as SoapyUHD names a B210's.
    pub fn with_wire_formats(mut self, wires: &[&str]) -> Self {
        self.wires = wires.iter().map(|w| w.to_string()).collect();
        self
    }

    /// Every `open_rx` with `WIRE=<wire>` fails (it is still recorded), as a
    /// driver that refuses a link format it was asked for.
    pub fn refusing_wire(mut self, wire: &str) -> Self {
        self.refused_wires.push(wire.into());
        self
    }

    /// With paced reads, a stream opened with `WIRE=<wire>` cannot keep up
    /// at `rate_hz`: every tenth read overflows (and so the stream delivers
    /// short), while a stream opened with another wire format, or none,
    /// streams cleanly there.
    pub fn overflow_at_wire(mut self, wire: &str, rate_hz: f64) -> Self {
        let paces = self.paced.get_or_insert_with(Arc::default);
        Arc::make_mut(paces).push(Pace {
            rate_hz,
            delivered: 1.0,
            overflow_every: 10,
            overflow_reads: Vec::new(),
            short_reads: Vec::new(),
            wire: Some(wire.into()),
        });
        self
    }

    /// The device's native format (default `CS8`), which it supports too.
    pub fn with_native(mut self, f: WireFormat) -> Self {
        self.native = Some(f);
        if !self.formats.contains(&f) {
            self.formats.push(f);
        }
        self
    }

    /// The hardware key the device reports (default empty).
    pub fn with_hardware(mut self, key: &str) -> Self {
        self.hardware = key.into();
        self
    }

    /// With paced reads, each tune leaves garbage behind as a real radio's
    /// does: `set_frequency` takes `backlog` samples' time at the rate set,
    /// so the next `backlog` samples (those taken while it ran) come back at
    /// once with `re == STALE`, and the paced samples due within `settle` of
    /// its return carry `re == UNSETTLED`. A paced sample's `im` is then its
    /// index in its stream (from 0 when the pace restarts), its `re` 0 once
    /// settled. A delayed call ([`MockDevice::delay_next`]) leaves its delay's
    /// samples stale as well.
    pub fn with_tune_garbage(mut self, backlog: usize, settle: Duration) -> Self {
        self.garbage = Some(Arc::new(TuneGarbage {
            backlog,
            settle,
            returned: Mutex::new(None),
        }));
        self
    }

    /// Whether the device has automatic gain (`has_gain_mode`); the default is
    /// true. The gain range is 0 to 76 dB unless
    /// [`MockDevice::with_gain_range_on`] gives a channel another.
    pub fn with_gain_mode(mut self, available: bool) -> Self {
        self.gain_mode_available = available;
        self
    }

    /// Channel `channel`'s own gain range, `min` to `max` dB: `set_gain`
    /// outside it fails, as a driver refuses a gain its stage cannot give.
    pub fn with_gain_range_on(mut self, channel: usize, min: f64, max: f64) -> Self {
        self.gain_ranges.push((channel, min, max));
        self
    }

    /// The receive channels and the antenna ports each lists (default one
    /// channel with `TX/RX`, as a HackRF's). The device starts on channel 0's
    /// last port, as UHD starts a B2xx on `RX2`. Each channel keeps its own
    /// gain, from 0 dB.
    pub fn with_inputs(mut self, per_channel: Vec<Vec<&str>>) -> Self {
        self.antennas = per_channel
            .iter()
            .map(|a| a.iter().map(|s| s.to_string()).collect())
            .collect();
        self.channels = self.antennas.len();
        let first = self.antennas.first().and_then(|a| a.last());
        *self.selected.get_mut().unwrap() = (0, first.cloned().unwrap_or_default());
        self.gain
            .get_mut()
            .unwrap()
            .resize(self.channels.max(1), (0.0, false));
        self
    }

    /// Once the read script is empty, a read is not a timeout but blocks until
    /// its buffer's samples are due at the rate set, then returns them (the
    /// buffer left as it was), so the stream delivers in real time. The pace
    /// restarts with each stream and each rate change. See
    /// [`MockDevice::pace_at`].
    pub fn with_paced_reads(mut self) -> Self {
        self.paced.get_or_insert_with(Arc::default);
        self
    }

    /// With paced reads, while the rate set is `rate_hz`: a read returns
    /// `delivered` of its samples (a device that falls short of its rate), and
    /// every `overflow_every`-th read overflows instead (0: none).
    pub fn pace_at(mut self, rate_hz: f64, delivered: f64, overflow_every: u32) -> Self {
        let paces = self.paced.get_or_insert_with(Arc::default);
        Arc::make_mut(paces).push(Pace {
            rate_hz,
            delivered,
            overflow_every,
            overflow_reads: Vec::new(),
            short_reads: Vec::new(),
            wire: None,
        });
        self
    }

    /// With paced reads, while the rate set is `rate_hz`: the reads numbered
    /// in `reads` (from 1, counted from when the pace last restarted) overflow
    /// at once and the rest deliver in full, so a test places single overflows
    /// in time (a read is a hundredth of a second of samples for rates above
    /// 1.6 MHz). Such an overflow is an event between full reads: it costs no
    /// samples, so the delivered rate stays whole and only the overflow count
    /// says anything.
    pub fn overflow_reads_at(mut self, rate_hz: f64, reads: &[u64]) -> Self {
        let paces = self.paced.get_or_insert_with(Arc::default);
        Arc::make_mut(paces).push(Pace {
            rate_hz,
            delivered: 1.0,
            overflow_every: 0,
            overflow_reads: reads.to_vec(),
            short_reads: Vec::new(),
            wire: None,
        });
        self
    }

    /// With paced reads, while the rate set is `rate_hz`: the reads numbered
    /// in `reads` (as for [`MockDevice::overflow_reads_at`]) return only
    /// `delivered` of their samples and the rest deliver in full, so a test
    /// places a stretch of lost samples in time. The reads in `overflows`
    /// overflow as for [`MockDevice::overflow_reads_at`], so a stumble can
    /// both drop samples and overflow.
    pub fn short_reads_at(
        mut self,
        rate_hz: f64,
        reads: &[u64],
        delivered: f64,
        overflows: &[u64],
    ) -> Self {
        let paces = self.paced.get_or_insert_with(Arc::default);
        Arc::make_mut(paces).push(Pace {
            rate_hz,
            delivered,
            overflow_every: 0,
            overflow_reads: overflows.to_vec(),
            short_reads: reads.to_vec(),
            wire: None,
        });
        self
    }

    /// Report a single continuous rate range whose maximum is the last set
    /// rate clamped to `floor..=ceiling` (`floor` before any rate is set).
    pub fn with_rate_follow(mut self, floor: f64, ceiling: f64) -> Self {
        self.follow = Some((floor, ceiling));
        self
    }

    /// With [`MockDevice::with_rate_follow`]: `set_sample_rate` above the
    /// ceiling fails and leaves the rate unchanged (as UHD refuses a rate its
    /// clock cannot reach) instead of being clamped.
    pub fn refusing_above_ceiling(mut self) -> Self {
        self.refuse_above = true;
        self
    }

    /// A UHD device at master clock `mcr_hz`: `set_sample_rate(r)` sets
    /// `mcr / round(mcr / r)` (at least one), as UHD divides its clock by an
    /// integer, and the range reads `[mcr / 512, mcr]`, continuous.
    pub fn with_uhd_decimation(mut self, mcr_hz: f64) -> Self {
        self.decimation = Some(mcr_hz);
        self
    }

    /// Every read of `sample_rate` answers `fraction` short of the rate set,
    /// as a device that rounds down.
    pub fn with_rate_shortfall(self, fraction: f64) -> Self {
        *self.shortfall.lock().unwrap() = (fraction, usize::MAX);
        self
    }

    /// The next `reads` answers of `sample_rate` come back `fraction` short,
    /// on a device already shared.
    pub fn shortfall_next(&self, fraction: f64, reads: usize) {
        *self.shortfall.lock().unwrap() = (fraction, reads);
    }

    /// Calls of `sample_rate_ranges` so far.
    pub fn range_reads(&self) -> usize {
        *self.range_reads.lock().unwrap()
    }

    pub fn with_driver(mut self, d: &str) -> Self {
        self.driver = d.into();
        self
    }

    pub fn with_rates(mut self, r: Vec<RangeHz>) -> Self {
        self.rates = r;
        self
    }

    pub fn with_reads(self, r: Vec<MockRead>) -> Self {
        *self.reads.lock().unwrap() = r.into();
        self
    }

    /// Append steps to the read script (shared with any open stream).
    pub fn push_reads(&self, r: Vec<MockRead>) {
        self.reads.lock().unwrap().extend(r);
    }

    /// Make the named call (`set_frequency`, `set_sample_rate`, `open_rx`,
    /// `activate`, `set_gain`, `set_gain_mode`, `select_input`) fail once with
    /// `msg`; calls are still recorded.
    pub fn fail_on(self, op: &str, msg: &str) -> Self {
        self.fails.lock().unwrap().push((op.into(), msg.into()));
        self
    }

    /// As [`MockDevice::fail_on`], on a device already shared.
    pub fn fail_next(&self, op: &str, msg: &str) {
        self.fails.lock().unwrap().push((op.into(), msg.into()));
    }

    /// Make the next named control call (`set_frequency`, `set_sample_rate`)
    /// block for `ms` before it completes.
    pub fn delay_next(&self, op: &str, ms: u64) {
        self.delays.lock().unwrap().push((op.into(), ms));
    }

    pub fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }

    /// The device and stream calls made after a [`MockRead::Gone`] read; empty
    /// when nothing touched the vanished device (`abandon` and drops excluded).
    pub fn calls_after_gone(&self) -> Vec<String> {
        self.gone.after.lock().unwrap().clone()
    }

    /// `(call, thread name)` of each control call (`set_frequency`,
    /// `set_sample_rate`, `set_gain`, `set_gain_mode`, `select_input`), in order.
    pub fn call_threads(&self) -> Vec<(String, String)> {
        self.threads.lock().unwrap().clone()
    }

    /// How many control calls started while another was still running.
    pub fn overlaps(&self) -> usize {
        self.overlaps.load(Ordering::SeqCst)
    }

    fn rec(&self, s: String) {
        self.calls.lock().unwrap().push(s);
    }

    /// Record a control call and run `f` as its body, counting overlaps.
    fn control<T>(&self, s: String, f: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
        self.gone.touch(&s)?;
        let name = std::thread::current().name().unwrap_or("?").to_string();
        self.threads.lock().unwrap().push((s.clone(), name));
        self.rec(s);
        if self.in_flight.fetch_add(1, Ordering::SeqCst) > 0 {
            self.overlaps.fetch_add(1, Ordering::SeqCst);
        }
        let r = f();
        self.in_flight.fetch_sub(1, Ordering::SeqCst);
        r
    }

    fn check(&self, op: &str) -> Result<(), String> {
        let ms = {
            let mut d = self.delays.lock().unwrap();
            d.iter().position(|(o, _)| o == op).map(|i| d.remove(i).1)
        };
        if let Some(ms) = ms {
            std::thread::sleep(std::time::Duration::from_millis(ms));
        }
        take_fail(&self.fails, op)
    }

    /// The channel addressed now.
    fn channel(&self) -> usize {
        self.selected.lock().unwrap().0
    }

    /// The gain range of the channel addressed.
    fn gain_range_now(&self) -> (f64, f64) {
        let ch = self.channel();
        self.gain_ranges
            .iter()
            .rfind(|(c, ..)| *c == ch)
            .map_or(GAIN_RANGE_DB, |&(_, min, max)| (min, max))
    }

    /// The gain state of the channel addressed.
    fn gain_now<T>(&self, f: impl FnOnce(&mut (f64, bool)) -> T) -> T {
        let ch = self.channel();
        f(&mut self.gain.lock().unwrap()[ch])
    }
}

impl SoapyDevice for MockDevice {
    fn driver_key(&self) -> String {
        self.driver.clone()
    }
    fn hardware_key(&self) -> String {
        self.hardware.clone()
    }
    fn serial(&self) -> Option<String> {
        self.serial.clone()
    }
    fn frequency_ranges(&self) -> Result<Vec<RangeHz>, String> {
        self.gone.touch("frequency_ranges")?;
        Ok(self.freq.clone())
    }
    fn sample_rate_ranges(&self) -> Result<Vec<RangeHz>, String> {
        self.gone.touch("sample_rate_ranges")?;
        *self.range_reads.lock().unwrap() += 1;
        if let Some(mcr) = self.decimation {
            return Ok(vec![RangeHz {
                min_hz: mcr / 512.0,
                max_hz: mcr,
                step_hz: 0.0,
            }]);
        }
        if let Some((floor, ceiling)) = self.follow {
            let max = self.rate.lock().unwrap().clamp(floor, ceiling);
            return Ok(vec![RangeHz {
                min_hz: self.rates.first().map_or(1e6, |r| r.min_hz),
                max_hz: max,
                step_hz: 0.0,
            }]);
        }
        Ok(self.rates.clone())
    }
    fn formats(&self) -> Result<(Option<WireFormat>, Vec<WireFormat>), String> {
        self.gone.touch("formats")?;
        Ok((self.native, self.formats.clone()))
    }
    fn rx_channels(&self) -> Result<usize, String> {
        self.gone.touch("rx_channels")?;
        Ok(self.channels)
    }
    fn rx_antennas(&self, channel: usize) -> Result<Vec<String>, String> {
        self.gone.touch("rx_antennas")?;
        Ok(self.antennas.get(channel).cloned().unwrap_or_default())
    }
    fn input(&self) -> Result<(usize, String), String> {
        self.gone.touch("input")?;
        Ok(self.selected.lock().unwrap().clone())
    }
    /// Recorded as `select_input(<channel>,<antenna>)`. Another channel while a
    /// stream is open is recorded as `select_input_while_open` and fails, as
    /// the seam forbids it.
    fn select_input(&self, channel: usize, antenna: &str) -> Result<(), String> {
        if channel != self.channel() && self.open_streams.load(Ordering::SeqCst) > 0 {
            self.rec("select_input_while_open".into());
            return Err(format!("channel {channel} asked while a stream is open"));
        }
        self.control(format!("select_input({channel},{antenna})"), || {
            self.check("select_input")?;
            let listed = self.antennas.get(channel);
            if !listed.is_some_and(|a| a.iter().any(|a| a == antenna)) {
                return Err(format!("channel {channel} has no antenna {antenna}"));
            }
            *self.selected.lock().unwrap() = (channel, antenna.into());
            Ok(())
        })
    }
    fn set_frequency(&self, hz: f64) -> Result<(), String> {
        self.control(format!("set_frequency({hz})"), || {
            self.check("set_frequency")?;
            if let Some(g) = &self.garbage {
                let rate = *self.rate.lock().unwrap();
                if rate > 0.0 {
                    std::thread::sleep(Duration::from_secs_f64(g.backlog as f64 / rate));
                }
                *g.returned.lock().unwrap() = Some(Instant::now());
            }
            Ok(())
        })
    }
    fn set_sample_rate(&self, hz: f64) -> Result<(), String> {
        self.control(format!("set_sample_rate({hz})"), || {
            self.check("set_sample_rate")?;
            if let Some((_, ceiling)) = self.follow
                && self.refuse_above
                && hz > ceiling
            {
                return Err(format!("rate {hz} above {ceiling}"));
            }
            *self.rate.lock().unwrap() = match self.decimation {
                Some(mcr) => mcr / (mcr / hz).round().max(1.0),
                None => hz,
            };
            Ok(())
        })
    }
    fn sample_rate(&self) -> Result<f64, String> {
        self.gone.touch("sample_rate")?;
        let rate = *self.rate.lock().unwrap();
        let mut short = self.shortfall.lock().unwrap();
        if short.1 == 0 {
            return Ok(rate);
        }
        if short.1 != usize::MAX {
            short.1 -= 1;
        }
        Ok(rate * (1.0 - short.0))
    }
    fn stream_arg_options(&self, key: &str) -> Result<Vec<String>, String> {
        self.gone.touch("stream_arg_options")?;
        Ok(match key {
            WIRE => self.wires.clone(),
            _ => Vec::new(),
        })
    }
    /// Recorded as `open_rx(<format>)`, or `open_rx(<format>, K=V, ...)` with
    /// stream arguments.
    fn open_rx(
        &self,
        format: WireFormat,
        args: &[(String, String)],
    ) -> Result<Box<dyn SoapyRx>, String> {
        self.gone.touch("open_rx")?;
        let kv: Vec<String> = args.iter().map(|(k, v)| format!(", {k}={v}")).collect();
        self.rec(format!("open_rx({format:?}{})", kv.concat()));
        self.check("open_rx")?;
        let wire = args.iter().find(|(k, _)| k == WIRE).map(|(_, v)| v.clone());
        if let Some(w) = wire.as_ref().filter(|w| self.refused_wires.contains(w)) {
            return Err(format!("{WIRE}={w}: format not supported"));
        }
        self.open_streams.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(MockRx {
            reads: self.reads.clone(),
            calls: self.calls.clone(),
            fails: self.fails.clone(),
            gone: self.gone.clone(),
            open_streams: self.open_streams.clone(),
            next: 0,
            format,
            scratch: Vec::new(),
            scratch16: Vec::new(),
            paced: self.paced.clone().map(|paces| Paced {
                rate: self.rate.clone(),
                paces,
                clock: None,
                garbage: self.garbage.clone(),
                wire,
            }),
        }))
    }
    fn gain_range(&self) -> Result<(f64, f64), String> {
        self.gone.touch("gain_range")?;
        Ok(self.gain_range_now())
    }
    fn gain(&self) -> Result<f64, String> {
        self.gone.touch("gain")?;
        Ok(self.gain_now(|g| g.0))
    }
    fn set_gain(&self, db: f64) -> Result<(), String> {
        self.control(format!("set_gain({db})"), || {
            self.check("set_gain")?;
            let (min, max) = self.gain_range_now();
            if !(min..=max).contains(&db) {
                return Err(format!("gain {db} outside {min}..={max} dB"));
            }
            self.gain_now(|g| g.0 = db);
            Ok(())
        })
    }
    fn has_gain_mode(&self) -> Result<bool, String> {
        self.gone.touch("has_gain_mode")?;
        Ok(self.gain_mode_available)
    }
    fn gain_mode(&self) -> Result<bool, String> {
        self.gone.touch("gain_mode")?;
        Ok(self.gain_now(|g| g.1))
    }
    fn set_gain_mode(&self, automatic: bool) -> Result<(), String> {
        self.control(format!("set_gain_mode({automatic})"), || {
            self.check("set_gain_mode")?;
            if !self.gain_mode_available {
                return Err("no automatic gain".into());
            }
            self.gain_now(|g| g.1 = automatic);
            Ok(())
        })
    }
}

fn take_fail(f: &Mutex<Vec<(String, String)>>, op: &str) -> Result<(), String> {
    let mut f = f.lock().unwrap();
    match f.iter().position(|(o, _)| o == op) {
        Some(i) => Err(f.remove(i).1),
        None => Ok(()),
    }
}

/// How a paced stream behaves at one rate ([`MockDevice::pace_at`]).
#[derive(Clone, Debug)]
struct Pace {
    rate_hz: f64,
    delivered: f64,
    overflow_every: u32,
    overflow_reads: Vec<u64>,
    /// When not empty, `delivered` applies to these reads only.
    short_reads: Vec<u64>,
    /// Only on a stream opened with this `WIRE` format (`None`: any).
    wire: Option<String>,
}

/// A stream's pacing: the device's rate, the per-rate behaviour, and
/// `(rate, start, samples due, reads)` since the pace last restarted.
struct Paced {
    rate: Arc<Mutex<f64>>,
    paces: Arc<Vec<Pace>>,
    clock: Option<(f64, Instant, u64, u64)>,
    garbage: Option<Arc<TuneGarbage>>,
    /// The `WIRE` format the stream was opened with.
    wire: Option<String>,
}

impl Paced {
    /// A read of `out.len()` samples at the rate set: block until they are
    /// due, then the samples it returns (written only with tune garbage), or
    /// an overflow. `None` before any rate is set.
    fn read(&mut self, out: &mut [Complex<f32>]) -> Option<Result<usize, ReadError>> {
        let rate = *self.rate.lock().unwrap();
        if rate <= 0.0 {
            return None;
        }
        let pace = self.paces.iter().find(|p| {
            (p.rate_hz - rate).abs() < 0.5
                && p.wire
                    .as_ref()
                    .is_none_or(|w| Some(w) == self.wire.as_ref())
        });
        let (delivered, every) = pace.map_or((1.0, 0), |p| (p.delivered, p.overflow_every));
        let clock = match &mut self.clock {
            Some(c) if c.0 == rate => c,
            c => c.insert((rate, Instant::now(), 0, 0)),
        };
        clock.3 += 1;
        if pace.is_some_and(|p| p.overflow_reads.contains(&clock.3)) {
            return Some(Err(ReadError::Overflow));
        }
        let first = clock.2;
        let start = clock.1;
        clock.2 += out.len() as u64;
        let due = start + Duration::from_secs_f64(clock.2 as f64 / rate);
        if let Some(wait) = due.checked_duration_since(Instant::now()) {
            std::thread::sleep(wait);
        }
        if every > 0 && clock.3.is_multiple_of(u64::from(every)) {
            return Some(Err(ReadError::Overflow));
        }
        let short =
            pace.is_some_and(|p| p.short_reads.is_empty() || p.short_reads.contains(&clock.3));
        let delivered = if short { delivered } else { 1.0 };
        let n = (out.len() as f64 * delivered).round() as usize;
        if let Some(g) = &self.garbage {
            g.mark(&mut out[..n], start, first, rate);
        }
        Some(Ok(n))
    }
}

impl TuneGarbage {
    /// Write the samples of a paced read whose first is sample `first` of a
    /// stream paced from `start` at `rate`: `re` says whether each was taken
    /// before the last tune returned, within its settle, or after; `im` is
    /// its index.
    fn mark(&self, out: &mut [Complex<f32>], start: Instant, first: u64, rate: f64) {
        let returned = *self.returned.lock().unwrap();
        // The return and the settle's end as seconds into the stream.
        let since_start = |t: Instant| match t.checked_duration_since(start) {
            Some(d) => d.as_secs_f64(),
            None => -start.duration_since(t).as_secs_f64(),
        };
        let (ret, settled) = returned.map_or((f64::NEG_INFINITY, f64::NEG_INFINITY), |r| {
            (since_start(r), since_start(r) + self.settle.as_secs_f64())
        });
        for (i, o) in out.iter_mut().enumerate() {
            let k = first + i as u64;
            let taken = k as f64 / rate;
            let re = if taken < ret {
                STALE
            } else if taken < settled {
                UNSETTLED
            } else {
                0.0
            };
            *o = Complex::new(re, k as f32);
        }
    }
}

struct MockRx {
    reads: Arc<Mutex<VecDeque<MockRead>>>,
    calls: Arc<Mutex<Vec<String>>>,
    fails: Arc<Mutex<Vec<(String, String)>>>,
    gone: Arc<Gone>,
    /// The device's count of open streams, which this one leaves when dropped.
    open_streams: Arc<AtomicUsize>,
    next: u64,
    /// The format the stream was opened in: a `CS16` stream gives 16-bit
    /// samples (see the module's notes).
    format: WireFormat,
    /// The samples of a `CS16` read before they are made 16-bit, and after.
    scratch: Vec<Complex<f32>>,
    scratch16: Vec<Complex<i16>>,
    paced: Option<Paced>,
}

/// A mock sample as a 16-bit stream gives it: the garbage marks become
/// [`STALE_SC16`] and [`UNSETTLED_SC16`], every other part its integer value
/// modulo 32768, sign kept (so `v - jv` stays `v - jv`).
fn to_sc16(s: Complex<f32>) -> Complex<i16> {
    let part = |x: f32| {
        let k = x as i64;
        (k.signum() * (k.abs() % 32_768)) as i16
    };
    let re = if s.re == STALE {
        STALE_SC16
    } else if s.re == UNSETTLED {
        UNSETTLED_SC16
    } else {
        part(s.re)
    };
    Complex::new(re, part(s.im))
}

impl MockRx {
    /// A `CS16` stream's read, its samples written to `out` as 16-bit: the
    /// mock's samples (see [`MockRx::read_cf32`]) through [`to_sc16`].
    fn read_cs16(&mut self, out: &mut [Complex<i16>], timeout_us: i64) -> Result<usize, ReadError> {
        let mut f = std::mem::take(&mut self.scratch);
        f.resize(out.len(), Complex::new(0.0, 0.0));
        let r = self.read_cf32(&mut f, timeout_us);
        if let Ok(n) = r {
            for (o, s) in out.iter_mut().zip(&f[..n]) {
                *o = to_sc16(*s);
            }
        }
        self.scratch = f;
        r
    }

    /// An empty script reads as `Timeout` forever (paced samples with
    /// [`MockDevice::with_paced_reads`]). A `Timeout` step blocks for
    /// `timeout_us`, as a real device does. A `Samples` (or `Slow`) step
    /// longer than `out` fills it and leaves the rest at the front of the
    /// script, as a device keeps what a short read had no room for.
    fn read_cf32(&mut self, out: &mut [Complex<f32>], timeout_us: i64) -> Result<usize, ReadError> {
        if let Some(m) = self.gone.msg.lock().unwrap().clone() {
            self.gone.after.lock().unwrap().push("read".into());
            return Err(ReadError::Fatal(m));
        }
        let step = self.reads.lock().unwrap().pop_front();
        let step = match (step, &mut self.paced) {
            (Some(step), _) => step,
            (None, Some(p)) => match p.read(out) {
                Some(r) => return r,
                None => MockRead::Timeout,
            },
            (None, None) => MockRead::Timeout,
        };
        match step {
            MockRead::Slow(n, ms) => {
                std::thread::sleep(std::time::Duration::from_millis(ms));
                self.reads.lock().unwrap().push_front(MockRead::Samples(n));
                self.read_cf32(out, timeout_us)
            }
            MockRead::Samples(n) => {
                if n > out.len() {
                    // The device keeps what the read had no room for.
                    let rest = MockRead::Samples(n - out.len());
                    self.reads.lock().unwrap().push_front(rest);
                }
                let n = n.min(out.len());
                for o in &mut out[..n] {
                    let v = self.next as f32;
                    *o = Complex::new(v, -v);
                    self.next += 1;
                }
                Ok(n)
            }
            MockRead::Timeout => {
                let us = u64::try_from(timeout_us).unwrap_or(0);
                std::thread::sleep(std::time::Duration::from_micros(us));
                Err(ReadError::Timeout)
            }
            MockRead::Overflow => Err(ReadError::Overflow),
            MockRead::Fatal(m) => Err(ReadError::Fatal(m)),
            MockRead::Gone(m) => {
                *self.gone.msg.lock().unwrap() = Some(m.clone());
                Err(ReadError::Fatal(m))
            }
        }
    }
}

impl Drop for MockRx {
    fn drop(&mut self) {
        self.calls.lock().unwrap().push("drop".into());
        self.open_streams.fetch_sub(1, Ordering::SeqCst);
        // Dropping a stream of a vanished device is a native call on it.
        let _ = self.gone.touch("drop");
    }
}

impl SoapyRx for MockRx {
    fn activate(&mut self) -> Result<(), String> {
        self.calls.lock().unwrap().push("activate".into());
        self.gone.touch("activate")?;
        take_fail(&self.fails, "activate")?;
        Ok(())
    }
    fn deactivate(&mut self) -> Result<(), String> {
        self.calls.lock().unwrap().push("deactivate".into());
        self.gone.touch("deactivate")?;
        Ok(())
    }
    fn abandon(self: Box<Self>) {
        self.calls.lock().unwrap().push("abandon".into());
        // As the driver: leak the stream, so its drop never runs.
        std::mem::forget(self);
    }
    /// The mock's samples ([`MockRx::read_cf32`]); on a `CS16` stream the
    /// 16-bit ones converted, as a driver converts.
    fn read(&mut self, out: &mut [Complex<f32>], timeout_us: i64) -> Result<usize, ReadError> {
        if self.format != WireFormat::Cs16 {
            return self.read_cf32(out, timeout_us);
        }
        let mut raw = std::mem::take(&mut self.scratch16);
        raw.resize(out.len(), Complex::new(0, 0));
        let r = self.read_cs16(&mut raw, timeout_us);
        if let Ok(n) = r {
            cs16_to_cf32(&raw[..n], &mut out[..n]);
        }
        self.scratch16 = raw;
        r
    }
    /// A `CS16` stream's samples as they are; another stream has none.
    fn read_sc16(&mut self, out: &mut [Complex<i16>], timeout_us: i64) -> Result<usize, ReadError> {
        if self.format != WireFormat::Cs16 {
            return Err(ReadError::Fatal(format!(
                "mock: read_sc16 on a {:?} stream",
                self.format
            )));
        }
        self.read_cs16(out, timeout_us)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scripted_reads_and_calls() {
        let d = MockDevice::hackrf_like().with_reads(vec![
            MockRead::Samples(3),
            MockRead::Overflow,
            MockRead::Fatal("x".into()),
        ]);
        d.set_frequency(1e8).unwrap();
        d.set_sample_rate(2e6).unwrap();
        let mut rx = d.open_rx(WireFormat::Cs8, &[]).unwrap();
        rx.activate().unwrap();
        let mut b = [Complex::new(0.0, 0.0); 8];
        assert_eq!(rx.read(&mut b, 1000), Ok(3));
        assert_eq!(b[2], Complex::new(2.0, -2.0));
        assert_eq!(rx.read(&mut b, 1000), Err(ReadError::Overflow));
        assert_eq!(rx.read(&mut b, 1000), Err(ReadError::Fatal("x".into())));
        assert_eq!(rx.read(&mut b, 1000), Err(ReadError::Timeout));
        rx.deactivate().unwrap();
        assert_eq!(
            d.calls(),
            [
                "set_frequency(100000000)",
                "set_sample_rate(2000000)",
                "open_rx(Cs8)",
                "activate",
                "deactivate"
            ]
        );
    }

    #[test]
    fn control_calls_can_fail() {
        let d = MockDevice::hackrf_like()
            .fail_on("set_frequency", "f")
            .fail_on("set_sample_rate", "r")
            .fail_on("open_rx", "o");
        assert_eq!(d.set_frequency(1e8), Err("f".into()));
        assert!(d.set_frequency(1e8).is_ok());
        assert_eq!(d.set_sample_rate(2e6), Err("r".into()));
        assert!(d.open_rx(WireFormat::Cs8, &[]).is_err());
        let d = MockDevice::hackrf_like().fail_on("activate", "a");
        let mut rx = d.open_rx(WireFormat::Cs8, &[]).unwrap();
        assert_eq!(rx.activate(), Err("a".into()));
        assert!(rx.activate().is_ok());
    }
}
