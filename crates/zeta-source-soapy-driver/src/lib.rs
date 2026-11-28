//! The real SoapySDR device behind `zeta-source-soapy`'s device seam.
//!
//! This crate links libSoapySDR and is excluded from the workspace; the port
//! logic (reader thread, timestamps, faults) lives in `zeta-source-soapy` and
//! is tested there against its mock. One receive channel is used at a time:
//! channel 0 until `channel=N` or `source_set_input` selects another. The
//! receive gain is the driver's default unless the args carry `gain=DB` (see
//! [`zeta_source_soapy::split_zeta_args`]) or `source_set_gain` sets it.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use num_complex::Complex;
use soapysdr::{Args, Device, Direction, ErrorCode, Format, RxStream, StreamSample};
use zeta_core::port::{Input, Port, PortError};
use zeta_core::types::SourceId;
use zeta_source_soapy::SoapySource;
use zeta_source_soapy::convert::{cs8_to_cf32, cs16_to_cf32};
use zeta_source_soapy::device::{RangeHz, ReadError, SoapyDevice, SoapyRx, WireFormat};

/// How long a channel change keeps trying to open the device again, and how often.
const REOPEN_FOR: Duration = Duration::from_secs(3);
const REOPEN_STEP: Duration = Duration::from_millis(250);

/// An opened SoapySDR device.
pub struct Driver {
    /// The device; `None` only while a channel change has closed it and not yet
    /// opened it again, or after that reopen failed.
    dev: RwLock<Option<Device>>,
    /// The device arguments it was found with: for a `serial=` the driver's
    /// hardware information lacks, and to open it again.
    args: String,
    /// The receive channel every per-channel call addresses
    /// ([`SoapyDevice::select_input`]).
    ch: AtomicUsize,
}

impl Driver {
    /// `soapysdr::Device::new(args)`, e.g. `"driver=hackrf"`, on receive channel 0.
    pub fn new(args: &str) -> Result<Self, String> {
        Device::new(args)
            .map(|dev| Self {
                dev: RwLock::new(Some(dev)),
                args: args.to_string(),
                ch: AtomicUsize::new(0),
            })
            .map_err(|e| format!("soapy open {args:?}: {e}"))
    }

    fn ch(&self) -> usize {
        self.ch.load(Ordering::SeqCst)
    }

    /// One call on the open device. The handle is borrowed, never cloned, so
    /// [`Driver::reopen`] can be sure it dropped the last one.
    fn with<T>(&self, f: impl FnOnce(&Device) -> Result<T, soapysdr::Error>) -> Result<T, String> {
        match self.dev.read().unwrap().as_ref() {
            Some(dev) => f(dev).map_err(s),
            None => Err("the device is closed".into()),
        }
    }

    /// Close the device and open it again from its arguments, with every setting
    /// back at the driver's default. Called for a change of channel, with no
    /// stream open: a driver may tie its channels together (SoapyUHD derives a
    /// B210's one master clock from every channel whose sample rate was ever
    /// set, so a rate left on the channel no longer listened to pins the rates
    /// the other can have), and on a fresh device only the channel in use is
    /// ever configured.
    ///
    /// The old handle is dropped before the new one is asked for: SoapySDR
    /// hands out one shared instance per argument string while a handle lives.
    /// A device that is not back at once (a USB device takes a moment to be
    /// released) is asked for again until [`REOPEN_FOR`] has passed.
    fn reopen(&self) -> Result<(), String> {
        let mut dev = self.dev.write().unwrap();
        *dev = None;
        let deadline = Instant::now() + REOPEN_FOR;
        loop {
            match Device::new(self.args.as_str()) {
                Ok(d) => {
                    *dev = Some(d);
                    return Ok(());
                }
                Err(e) if Instant::now() >= deadline => {
                    return Err(format!("soapy reopen {:?}: {e}", self.args));
                }
                Err(_) => std::thread::sleep(REOPEN_STEP),
            }
        }
    }
}

/// Open the device matching `args` as a [`SoapySource`]. A `gain=DB` key is
/// zeta's own: it is removed before the driver sees the args, and once the source
/// is open it is applied as `source_set_gain` applies a gain
/// ([`SoapySource::set_gain_now`]: automatic gain off, the overall receive gain
/// set to it, a value outside the device's range refused). A `ppm=N` key is
/// zeta's too: [`SoapySource::with_ppm`], and so is `settle_ms=N`
/// ([`SoapySource::with_settle`], in place of the radio's default), and
/// `usable=F` ([`SoapySource::with_usable`], the part of a capture a scan
/// advances by), and `channel=N` and `antenna=NAME` (the receive input, see
/// [`open_input`]; set before the gain, which is per channel). So are
/// `max_rate_hz=N` and `bits=N`, removed here and read by the worker (the rate
/// cap it reports, the link depth it runs at).
pub fn open(id: SourceId, args: &str) -> Result<SoapySource, PortError> {
    let (args, zeta) = zeta_source_soapy::split_zeta_args(args).map_err(PortError::Io)?;
    let d = Arc::new(Driver::new(&args).map_err(PortError::Io)?);
    let mut src = SoapySource::with_device_args(id.clone(), d.clone(), &args)?;
    if let Some(ppm) = zeta.ppm {
        src = src.with_ppm(ppm);
    }
    if let Some(ms) = zeta.settle_ms {
        src = src.with_settle(std::time::Duration::from_secs_f64(ms / 1000.0));
    }
    if let Some(usable) = zeta.usable {
        src = src.with_usable(usable);
    }
    if zeta.channel.is_some() || zeta.antenna.is_some() {
        let asked: Vec<String> = [
            zeta.channel.map(|c| format!("channel={c}")),
            zeta.antenna.as_ref().map(|a| format!("antenna={a}")),
        ]
        .into_iter()
        .flatten()
        .collect();
        let input = open_input(&src, &d, zeta.channel, zeta.antenna.as_deref())
            .map_err(|e| PortError::Io(format!("soapy {}: {}: {e}", id.0, asked.join(","))))?;
        eprintln!(
            "zeta: input for {}: ch {} {}",
            id.0, input.channel, input.antenna
        );
    }
    if let Some(db) = zeta.gain {
        let g = src
            .set_gain_now(Some(db))
            .map_err(|e| PortError::Io(format!("soapy {}: gain={db}: {}", id.0, text(e))))?;
        eprintln!(
            "zeta: gain for {}: {} dB (range {} to {} dB)",
            id.0,
            g.db.unwrap_or(db),
            g.min_db,
            g.max_db
        );
    }
    Ok(src)
}

/// Put `src`, which nothing streams from yet, on the input `channel=` and
/// `antenna=` ask for, as `source_set_input` would
/// ([`SoapySource::set_input_now`]): the channel defaults to 0, the antenna to
/// the one the device reports on that channel, and an input the device does not
/// list is refused naming the ones it has. A source that lists no inputs (one
/// input, or a device that cannot say which is in use) has the request checked
/// against the antenna ports the channel lists: a listed one is selected, any
/// other refused naming them.
fn open_input(
    src: &SoapySource,
    d: &Driver,
    channel: Option<u16>,
    antenna: Option<&str>,
) -> Result<Input, String> {
    let channel = channel.unwrap_or(0);
    let antenna = match antenna {
        Some(a) => a.to_string(),
        // An antenna the device cannot report (on a channel it lacks) is left
        // empty, which the check below refuses, naming the inputs it has.
        None => d
            .with(|dev| dev.antenna(Direction::Rx, usize::from(channel)))
            .unwrap_or_default(),
    };
    let want = Input { channel, antenna };
    if src.input().is_none() {
        let ch = usize::from(want.channel);
        let listed = d.rx_antennas(ch)?;
        if listed.contains(&want.antenna) {
            d.select_input(ch, &want.antenna)?;
            return Ok(want);
        }
        if listed.is_empty() {
            return Err(format!(
                "input ch {} {}: ch {} lists no antenna port",
                want.channel, want.antenna, want.channel
            ));
        }
        let names: Vec<String> = listed
            .iter()
            .map(|a| format!("ch {} {a}", want.channel))
            .collect();
        return Err(format!(
            "input ch {} {}: not one of {}",
            want.channel,
            want.antenna,
            names.join(", ")
        ));
    }
    src.set_input_now(want).map(|i| i.current).map_err(text)
}

/// A port error's own text, without its kind.
fn text(e: PortError) -> String {
    match e {
        PortError::Unsupported(m) | PortError::Io(m) => m,
        e => e.to_string(),
    }
}

/// Devices matching `filter` (`""` for all): the `SoapySDRUtil --find`
/// equivalent.
pub fn find(filter: &str) -> Result<Vec<BTreeMap<String, String>>, String> {
    let found = soapysdr::enumerate(filter).map_err(|e| e.to_string())?;
    Ok(found
        .iter()
        .map(|a| {
            a.iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect()
        })
        .collect())
}

fn s(e: soapysdr::Error) -> String {
    e.to_string()
}

fn ranges(r: Vec<soapysdr::Range>) -> Vec<RangeHz> {
    r.into_iter()
        .map(|r| RangeHz {
            min_hz: r.minimum,
            max_hz: r.maximum,
            step_hz: r.step,
        })
        .collect()
}

fn wire(f: Format) -> Option<WireFormat> {
    match f {
        Format::CS8 => Some(WireFormat::Cs8),
        Format::CS16 => Some(WireFormat::Cs16),
        Format::CF32 => Some(WireFormat::Cf32),
        _ => None,
    }
}

impl SoapyDevice for Driver {
    fn driver_key(&self) -> String {
        self.with(|d| d.driver_key()).unwrap_or_default()
    }
    fn hardware_key(&self) -> String {
        self.with(|d| d.hardware_key()).unwrap_or_default()
    }
    /// The hardware information's `serial`, else its `mboard_serial` (SoapyUHD's
    /// name for a B210's), else the device arguments' `serial=`
    /// ([`zeta_source_soapy::attach::device_serial`]).
    fn serial(&self) -> Option<String> {
        let info: Vec<(String, String)> = self
            .with(|d| d.hardware_info())
            .map(|a| {
                a.iter()
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .collect()
            })
            .unwrap_or_default();
        zeta_source_soapy::attach::device_serial(&info, &self.args)
    }
    fn frequency_ranges(&self) -> Result<Vec<RangeHz>, String> {
        self.with(|d| d.frequency_range(Direction::Rx, self.ch()))
            .map(ranges)
    }
    fn sample_rate_ranges(&self) -> Result<Vec<RangeHz>, String> {
        self.with(|d| d.get_sample_rate_range(Direction::Rx, self.ch()))
            .map(ranges)
    }
    fn formats(&self) -> Result<(Option<WireFormat>, Vec<WireFormat>), String> {
        let native = self
            .with(|d| d.native_stream_format(Direction::Rx, self.ch()))
            .ok()
            .and_then(|(f, _fullscale)| wire(f));
        let supported = self
            .with(|d| d.stream_formats(Direction::Rx, self.ch()))?
            .into_iter()
            .filter_map(wire)
            .collect();
        Ok((native, supported))
    }
    fn rx_channels(&self) -> Result<usize, String> {
        self.with(|d| d.num_channels(Direction::Rx))
    }
    fn rx_antennas(&self, channel: usize) -> Result<Vec<String>, String> {
        self.with(|d| d.antennas(Direction::Rx, channel))
    }
    fn input(&self) -> Result<(usize, String), String> {
        let ch = self.ch();
        let antenna = self.with(|d| d.antenna(Direction::Rx, ch))?;
        Ok((ch, antenna))
    }
    /// Address `channel` from now on and set its antenna. Another channel than
    /// the one addressed is selected on a device opened again ([`Driver::reopen`]),
    /// so the caller sets the rate, the frequency and the gain afterwards, as it
    /// does after any channel change. An antenna the driver refuses leaves the
    /// channel addressed before, on the reopened device when it was another.
    fn select_input(&self, channel: usize, antenna: &str) -> Result<(), String> {
        let was = self.ch();
        if channel != was || self.dev.read().unwrap().is_none() {
            self.reopen()?;
        }
        self.ch.store(channel, Ordering::SeqCst);
        self.with(|d| d.set_antenna(Direction::Rx, channel, antenna))
            .inspect_err(|_| self.ch.store(was, Ordering::SeqCst))
    }
    fn set_frequency(&self, hz: f64) -> Result<(), String> {
        self.with(|d| d.set_frequency(Direction::Rx, self.ch(), hz, ()))
    }
    fn set_sample_rate(&self, hz: f64) -> Result<(), String> {
        self.with(|d| d.set_sample_rate(Direction::Rx, self.ch(), hz))
    }
    fn sample_rate(&self) -> Result<f64, String> {
        self.with(|d| d.sample_rate(Direction::Rx, self.ch()))
    }
    fn gain_range(&self) -> Result<(f64, f64), String> {
        self.with(|d| d.gain_range(Direction::Rx, self.ch()))
            .map(|r| (r.minimum, r.maximum))
    }
    fn gain(&self) -> Result<f64, String> {
        self.with(|d| d.gain(Direction::Rx, self.ch()))
    }
    fn set_gain(&self, db: f64) -> Result<(), String> {
        self.with(|d| d.set_gain(Direction::Rx, self.ch(), db))
    }
    fn has_gain_mode(&self) -> Result<bool, String> {
        self.with(|d| d.has_gain_mode(Direction::Rx, self.ch()))
    }
    fn gain_mode(&self) -> Result<bool, String> {
        self.with(|d| d.gain_mode(Direction::Rx, self.ch()))
    }
    fn set_gain_mode(&self, automatic: bool) -> Result<(), String> {
        self.with(|d| d.set_gain_mode(Direction::Rx, self.ch(), automatic))
    }
    /// The options of the receive stream's argument `key`
    /// (`getStreamArgsInfo`; SoapyUHD names the link formats under `WIRE`).
    fn stream_arg_options(&self, key: &str) -> Result<Vec<String>, String> {
        Ok(self
            .with(|d| d.stream_args_info(Direction::Rx, self.ch()))?
            .into_iter()
            .find(|a| a.key == key)
            .map(|a| a.options.into_iter().map(|(v, _name)| v).collect())
            .unwrap_or_default())
    }
    fn open_rx(
        &self,
        format: WireFormat,
        args: &[(String, String)],
    ) -> Result<Box<dyn SoapyRx>, String> {
        let mut a = Args::new();
        for (k, v) in args {
            a.set(k.as_str(), v.as_str());
        }
        let ch = self.ch();
        let guard = self.dev.read().unwrap();
        let Some(dev) = guard.as_ref() else {
            return Err("the device is closed".into());
        };
        Ok(match format {
            WireFormat::Cs8 => Box::new(Rx::<Complex<i8>>::new(dev, ch, a, cs8_to_cf32)?),
            WireFormat::Cs16 => Box::new(Rx16(Rx::<Complex<i16>>::new(dev, ch, a, cs16_to_cf32)?)),
            WireFormat::Cf32 => Box::new(Rx::<Complex<f32>>::new(dev, ch, a, |x, o| {
                o.copy_from_slice(x)
            })?),
        })
    }
}

/// A typed receive stream with a scratch buffer in its wire format.
struct Rx<E: StreamSample> {
    stream: RxStream<E>,
    scratch: Vec<E>,
    convert: fn(&[E], &mut [Complex<f32>]),
}

impl<E: StreamSample + Default + Copy + Send> Rx<E> {
    /// A receive stream on channel `ch`.
    fn new(
        dev: &Device,
        ch: usize,
        args: Args,
        convert: fn(&[E], &mut [Complex<f32>]),
    ) -> Result<Self, String> {
        Ok(Self {
            stream: dev.rx_stream_args::<E, _>(&[ch], args).map_err(s)?,
            scratch: Vec::new(),
            convert,
        })
    }
}

impl<E: StreamSample + Default + Copy + Send> SoapyRx for Rx<E> {
    fn activate(&mut self) -> Result<(), String> {
        if self.stream.active() {
            return Ok(());
        }
        self.stream.activate(None).map_err(s)
    }
    fn deactivate(&mut self) -> Result<(), String> {
        if !self.stream.active() {
            return Ok(());
        }
        self.stream.deactivate(None).map_err(s)
    }
    /// The device is gone: dropping the `RxStream` would call
    /// `deactivateStream` and `closeStream` on a dead handle, which segfaults
    /// in libusb. Leak it instead; one stream and device clone per unplug is
    /// the accepted cost.
    fn abandon(self: Box<Self>) {
        std::mem::forget(self.stream);
    }
    fn read(&mut self, out: &mut [Complex<f32>], timeout_us: i64) -> Result<usize, ReadError> {
        if self.scratch.len() < out.len() {
            self.scratch.resize(out.len(), E::default());
        }
        let buf = &mut self.scratch[..out.len()];
        let n = read_stream(&mut self.stream, buf, timeout_us)?;
        (self.convert)(&self.scratch[..n], &mut out[..n]);
        Ok(n)
    }
}

/// One read of `stream` into `buf`, its errors as the port names them.
fn read_stream<E: StreamSample>(
    stream: &mut RxStream<E>,
    buf: &mut [E],
    timeout_us: i64,
) -> Result<usize, ReadError> {
    stream
        .read(&mut [buf], timeout_us)
        .map_err(|e| match e.code {
            ErrorCode::Timeout => ReadError::Timeout,
            ErrorCode::Overflow => ReadError::Overflow,
            _ => ReadError::Fatal(e.to_string()),
        })
}

/// A `CS16` stream, which also reads unconverted ([`SoapyRx::read_sc16`]),
/// straight into the caller's buffer.
struct Rx16(Rx<Complex<i16>>);

impl SoapyRx for Rx16 {
    fn activate(&mut self) -> Result<(), String> {
        self.0.activate()
    }
    fn deactivate(&mut self) -> Result<(), String> {
        self.0.deactivate()
    }
    fn abandon(self: Box<Self>) {
        Box::new(self.0).abandon()
    }
    fn read(&mut self, out: &mut [Complex<f32>], timeout_us: i64) -> Result<usize, ReadError> {
        self.0.read(out, timeout_us)
    }
    fn read_sc16(&mut self, out: &mut [Complex<i16>], timeout_us: i64) -> Result<usize, ReadError> {
        read_stream(&mut self.0.stream, out, timeout_us)
    }
}
