//! The seam between the port and a SoapySDR device (real or mock).

use num_complex::Complex;

/// A frequency or rate range in Hz as reported by a driver.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RangeHz {
    pub min_hz: f64,
    pub max_hz: f64,
    pub step_hz: f64,
}

/// A wire sample format the runtime can convert to cf32.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WireFormat {
    Cs8,
    Cs16,
    Cf32,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ReadError {
    #[error("read timed out")]
    Timeout,
    #[error("overflow")]
    Overflow,
    #[error("fatal: {0}")]
    Fatal(String),
}

pub trait SoapyDevice: Send + Sync {
    fn driver_key(&self) -> String;
    /// The driver's name for the hardware (SoapyUHD: the motherboard, `B210`);
    /// empty when it gives none.
    fn hardware_key(&self) -> String;
    /// The device's serial number, from the driver's hardware information
    /// (key `serial`); `None` when it gives none.
    fn serial(&self) -> Option<String> {
        None
    }
    fn frequency_ranges(&self) -> Result<Vec<RangeHz>, String>;
    fn sample_rate_ranges(&self) -> Result<Vec<RangeHz>, String>;
    /// Native format, and supported formats intersected with {CS8, CS16, CF32}.
    fn formats(&self) -> Result<(Option<WireFormat>, Vec<WireFormat>), String>;
    fn rx_channels(&self) -> Result<usize, String>;
    /// The antenna ports receive channel `channel` lists, in the driver's order
    /// and under its names; empty when it lists none.
    fn rx_antennas(&self, _channel: usize) -> Result<Vec<String>, String> {
        Ok(Vec::new())
    }
    /// The channel every per-channel call addresses, and its antenna.
    fn input(&self) -> Result<(usize, String), String> {
        Ok((0, String::new()))
    }
    /// Address `channel` from now on and set its antenna. With another channel than the
    /// current one: only while no stream is open, and every other setting (sample rate,
    /// frequency, gain) may be back at the driver's default afterwards, because a device
    /// may be opened again for it; the caller sets them again.
    fn select_input(&self, _channel: usize, _antenna: &str) -> Result<(), String> {
        Err("device has one input".into())
    }
    fn set_frequency(&self, hz: f64) -> Result<(), String>;
    fn set_sample_rate(&self, hz: f64) -> Result<(), String>;
    fn sample_rate(&self) -> Result<f64, String>;
    /// The values the receive stream's argument `key` may take, as the driver
    /// names them (SoapyUHD's `WIRE`: the link formats, `sc16`, `sc12`,
    /// `sc8`); empty when the driver has no such argument.
    fn stream_arg_options(&self, key: &str) -> Result<Vec<String>, String>;
    /// Set up a receive stream in `format` with the stream arguments `args`
    /// (none for the driver's defaults).
    fn open_rx(
        &self,
        format: WireFormat,
        args: &[(String, String)],
    ) -> Result<Box<dyn SoapyRx>, String>;
    /// The overall receive gain's range in dB, `(min, max)`.
    fn gain_range(&self) -> Result<(f64, f64), String>;
    /// The overall receive gain in dB.
    fn gain(&self) -> Result<f64, String>;
    /// Set the overall receive gain in dB.
    fn set_gain(&self, db: f64) -> Result<(), String>;
    /// Whether the driver has automatic gain.
    fn has_gain_mode(&self) -> Result<bool, String>;
    /// Whether automatic gain is on.
    fn gain_mode(&self) -> Result<bool, String>;
    /// Turn automatic gain on or off.
    fn set_gain_mode(&self, automatic: bool) -> Result<(), String>;
}

pub trait SoapyRx: Send {
    fn activate(&mut self) -> Result<(), String>;
    fn deactivate(&mut self) -> Result<(), String>;
    /// End a stream of a device that is gone (unplugged): make no further
    /// native call on it, neither deactivate nor close. The handle may be
    /// leaked; one per unplug is the accepted cost.
    fn abandon(self: Box<Self>);
    /// Implementations convert to cf32 inside `read`.
    fn read(&mut self, out: &mut [Complex<f32>], timeout_us: i64) -> Result<usize, ReadError>;
    /// Read a stream opened in [`WireFormat::Cs16`] as the device gives it,
    /// unconverted (the worker's `sc16` ring); the same samples `read` would
    /// have converted. A stream of another format has none: `Fatal`.
    fn read_sc16(
        &mut self,
        _out: &mut [Complex<i16>],
        _timeout_us: i64,
    ) -> Result<usize, ReadError> {
        Err(ReadError::Fatal("this stream gives no CS16 samples".into()))
    }
}
