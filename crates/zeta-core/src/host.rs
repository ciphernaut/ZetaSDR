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
#[serde(deny_unknown_fields)]
#[schemars(deny_unknown_fields)]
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
#[serde(deny_unknown_fields)]
#[schemars(deny_unknown_fields)]
pub struct SourceRecord {
    /// Media seconds over wall seconds.
    pub speed: f64,
    /// The program's user and system time over media seconds: of a core, per service.
    pub cpu: f64,
}

/// What a row did on one device (or on the CPU, `device` none).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(deny_unknown_fields)]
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
#[serde(deny_unknown_fields)]
#[schemars(deny_unknown_fields)]
pub struct AvRecord {
    /// The program and its version, `ffmpeg 6.1.1`; empty when none is installed.
    pub program: String,
    /// When the trials finished (RFC 3339); `None` while they run, and when they never
    /// do (`--av-no-trial`).
    // Required in the schema and always written; a record that leaves it out still reads
    // (as `None`: serde's way with a missing `Option`).
    #[schemars(required, schema_with = "crate::types::nullable::<String>")]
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

    /// The node has read its rows again (a modes reload): a probe whose record depends on
    /// them measures again when they changed. It returns at once.
    fn rows_reloaded(&self) {}
}

/// What `host` answers (spec 5.7): the node's measured view of its host.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(deny_unknown_fields)]
pub struct HostRecord {
    pub cpu: CpuRecord,
    /// The picture pipelines the trials found; `null` on a node that has no trials (a
    /// one-shot command with no record cached).
    #[schemars(required)]
    pub av: Option<AvRecord>,
}

/// The processor, from `/proc/cpuinfo`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(deny_unknown_fields)]
pub struct CpuRecord {
    /// Its model name as the system gives it; empty when it gives none.
    pub model: String,
    /// Physical cores, over every package.
    pub cores: u32,
    /// Hardware threads (logical processors).
    pub threads: u32,
    /// Of [`CPU_FEATURES`], those it has, in that order.
    pub features: Vec<String>,
}

/// The processor features the host record names, when present: those a picture
/// pipeline's encoders and filters take faster paths on.
pub const CPU_FEATURES: [&str; 6] = ["sse4_2", "avx", "avx2", "fma", "avx512f", "neon"];

impl CpuRecord {
    /// This host's processor: `/proc/cpuinfo`, else the threads the process may use.
    pub fn now() -> CpuRecord {
        let mut cpu = std::fs::read_to_string("/proc/cpuinfo")
            .map(|text| CpuRecord::from_cpuinfo(&text))
            .unwrap_or_default();
        if cpu.threads == 0 {
            let n = std::thread::available_parallelism().map_or(1, |n| n.get() as u32);
            cpu.threads = n;
            cpu.cores = n;
        }
        cpu
    }

    /// The record `/proc/cpuinfo`'s `text` gives: one block per logical processor; cores
    /// counted by distinct `physical id` and `core id` (every thread a core where those are
    /// not given); features from `flags` (x86) or `Features` (ARM, whose `asimd` is
    /// `neon`).
    pub fn from_cpuinfo(text: &str) -> CpuRecord {
        let mut model = String::new();
        let mut threads = 0u32;
        let mut cores = std::collections::BTreeSet::new();
        let mut unplaced = 0u32;
        let mut flags = std::collections::BTreeSet::new();
        for block in text.split("\n\n") {
            let field = |key: &str| {
                block.lines().find_map(|l| {
                    let (k, v) = l.split_once(':')?;
                    (k.trim() == key).then(|| v.trim().to_owned())
                })
            };
            if field("processor").is_none() {
                // An ARM file's trailing block (`Hardware`, `Revision`) names the board.
                if model.is_empty()
                    && let Some(m) = field("Hardware").or_else(|| field("Model"))
                {
                    model = m;
                }
                continue;
            }
            threads += 1;
            if model.is_empty()
                && let Some(m) = field("model name").or_else(|| field("Model"))
            {
                model = m;
            }
            match (field("physical id"), field("core id")) {
                (Some(p), Some(c)) => {
                    cores.insert((p, c));
                }
                _ => unplaced += 1,
            }
            for f in field("flags")
                .or_else(|| field("Features"))
                .unwrap_or_default()
                .split_whitespace()
            {
                flags.insert(if f == "asimd" { "neon" } else { f }.to_owned());
            }
        }
        CpuRecord {
            model,
            cores: cores.len() as u32 + unplaced,
            threads,
            features: CPU_FEATURES
                .iter()
                .filter(|f| flags.contains(**f))
                .map(|f| f.to_string())
                .collect(),
        }
    }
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

    #[test]
    fn an_x86_cpuinfo_gives_cores_threads_and_the_named_features() {
        let block = |n: u32, core: u32| {
            format!(
                "processor\t: {n}\nvendor_id\t: Example\nmodel name\t: Example CPU 6-Core\n\
                 physical id\t: 0\ncore id\t\t: {core}\n\
                 flags\t\t: fpu sse4_1 sse4_2 avx fma avx2 sha_ni\n"
            )
        };
        // Two threads on each of two cores.
        let text = [block(0, 0), block(1, 1), block(2, 0), block(3, 1)].join("\n");
        let cpu = CpuRecord::from_cpuinfo(&text);
        assert_eq!(
            cpu,
            CpuRecord {
                model: "Example CPU 6-Core".into(),
                cores: 2,
                threads: 4,
                features: vec!["sse4_2".into(), "avx".into(), "avx2".into(), "fma".into()],
            }
        );
    }

    #[test]
    fn an_arm_cpuinfo_counts_every_thread_a_core_and_names_neon() {
        let text = "processor\t: 0\nBogoMIPS\t: 108.00\nFeatures\t: fp asimd evtstrm crc32\n\n\
                    processor\t: 1\nBogoMIPS\t: 108.00\nFeatures\t: fp asimd evtstrm crc32\n\n\
                    Hardware\t: Example board\nRevision\t: 0001\n";
        let cpu = CpuRecord::from_cpuinfo(text);
        assert_eq!(
            cpu,
            CpuRecord {
                model: "Example board".into(),
                cores: 2,
                threads: 2,
                features: vec!["neon".into()],
            }
        );
        assert_eq!(CpuRecord::from_cpuinfo(""), CpuRecord::default());
    }
}
