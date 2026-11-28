//! The node's measured view of its host (spec 5.7): for now its video section, what the
//! decoder's picture pipelines were found to do on this host's devices (spec 5.5). The
//! trial that fills it lives with the decoder (`zeta-ext`'s `av_trial`); this module holds
//! the record, the operator's policy over the devices, and [`HostProbe`], through which the
//! node asks for it. A record names devices by path and driver as the system gives them;
//! it holds nothing about the network or the station.

use std::collections::BTreeMap;

use async_trait::async_trait;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// What the operator says about the video devices (`serve --av-reserve`, `--av-busy-ok`,
/// `--av-prefer`, `--av-no-trial`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AvPolicy {
    /// Devices the node never opens: a render node's path (`/dev/dri/renderD128`), a PCI
    /// address (`0000:09:00.0`) or a driver name (`nvidia`).
    pub reserve: Vec<String>,
    /// Rows on a device with less than a tenth of its memory free stay in the order.
    pub busy_ok: bool,
    /// Rows put first in the order, in this order.
    pub prefer: Vec<String>,
    /// No trial runs (for tests and constrained hosts): the order is `prefer`, then
    /// `jpeg`, every row in it untried.
    pub no_trial: bool,
}

impl AvPolicy {
    /// Whether the device at `path` (with its PCI address and driver, where known) is
    /// reserved: some `reserve` entry equals its path, its PCI address or its driver.
    pub fn reserves(&self, path: &str, pci: Option<&str>, driver: &str) -> bool {
        self.reserve
            .iter()
            .any(|r| r == path || Some(r.as_str()) == pci || r == driver)
    }
}

/// [`DeviceRecord::state`] of a device the node may use and has room on.
pub const FREE: &str = "free";
/// [`DeviceRecord::state`] of a device with less than a tenth of its memory free.
pub const BUSY: &str = "busy";
/// [`DeviceRecord::state`] of a device `--av-reserve` names.
pub const RESERVED: &str = "reserved by the operator";

/// One video device of the host.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DeviceRecord {
    /// Its render node, `/dev/dri/renderD129`.
    pub device: String,
    /// Its kernel driver, `amdgpu`, `i915`, `nvidia`.
    pub driver: String,
    /// [`FREE`], [`BUSY`], [`RESERVED`], or why the node may not open it, in words.
    pub state: String,
}

/// What a row did on one generated source.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SourceRecord {
    /// Media seconds over wall seconds.
    pub speed: f64,
    /// The program's user and system time over media seconds: of a core, per service.
    pub cpu: f64,
}

/// What a row did on one device (or on the CPU, `device` none).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PipelineRecord {
    pub row: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
    /// It ran at more than 1.5 times real time on the larger source of some codec, and
    /// its output was what the row says.
    pub ok: bool,
    /// Why it did not, in words; with `ok`, what failed of its other sources.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// `jpeg`, or `fmp4 <codec>`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    /// By source: `h264` and `mpeg2video` are the 1920 by 1080 sources, the ones that
    /// decide; `h264 720x576` and `mpeg2video 720x576` the smaller ones.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub sources: BTreeMap<String, SourceRecord>,
    /// The row's own `proven`.
    pub proven: bool,
    /// Services running on it now.
    pub running: u32,
    /// How many ran when one more would not start or fell behind; until the next trial.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full_at: Option<u32>,
}

/// The video section of the host record.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AvRecord {
    /// The program and its version, `ffmpeg 6.1.1`; empty when none is installed.
    pub program: String,
    /// When the trials finished (RFC 3339); `None` while they run, and when they never
    /// do (`--av-no-trial`).
    #[serde(default)]
    pub probed: Option<String>,
    pub devices: Vec<DeviceRecord>,
    pub pipelines: Vec<PipelineRecord>,
    /// The rows a service is placed on, best first.
    pub order: Vec<String>,
    /// What the operator should know of the policy against the devices found: an
    /// `--av-reserve` entry that matches none of them, with the devices found.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

/// The host's view, as the node asks for it.
#[async_trait]
pub trait HostProbe: Send + Sync {
    /// The video section: as it stands, or with `again` after the trials have run again
    /// (when they run at all).
    async fn av(&self, again: bool) -> AvRecord;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reserve_names_a_path_an_address_or_a_driver() {
        let policy = |r: &str| AvPolicy {
            reserve: vec![r.into()],
            ..AvPolicy::default()
        };
        let at = ("/dev/dri/renderD128", Some("0000:09:00.0"), "nvidia");
        for r in ["/dev/dri/renderD128", "0000:09:00.0", "nvidia"] {
            assert!(policy(r).reserves(at.0, at.1, at.2), "{r}");
        }
        for r in ["/dev/dri/renderD129", "0000:06:00.0", "amdgpu", "nvid", ""] {
            assert!(!policy(r).reserves(at.0, at.1, at.2), "{r}");
        }
        assert!(!policy("0000:09:00.0").reserves(at.0, None, at.2));
    }

    #[test]
    fn a_record_leaves_out_what_it_has_not() {
        let record = PipelineRecord {
            row: "qsv".into(),
            device: None,
            ok: false,
            reason: Some("no device of class drm_render".into()),
            output: None,
            sources: BTreeMap::new(),
            proven: false,
            running: 0,
            full_at: None,
        };
        let json = serde_json::to_value(&record).unwrap();
        assert_eq!(
            json,
            serde_json::json!({"row": "qsv", "ok": false,
                "reason": "no device of class drm_render", "proven": false, "running": 0})
        );
        let back: PipelineRecord = serde_json::from_value(json).unwrap();
        assert_eq!(back, record);
    }
}
