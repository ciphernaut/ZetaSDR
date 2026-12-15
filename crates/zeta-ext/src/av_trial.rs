//! The trial (spec 5.5): which of the decoder's picture pipelines run on this host, on
//! which of its devices, and at what cost; the order a new service is placed by; and the
//! count of services each row and device holds (spec 5.6).
//!
//! **Devices** are the host's DRM render nodes (`/dev/dri/renderD*`), each with the driver
//! its sysfs `uevent` names: class `nvidia` for the `nvidia` driver, `drm_render` for any
//! other. Nothing is keyed on a make or a model. A device `--av-reserve` names (its path,
//! PCI address or driver) is **never opened**: not by the node, not by a trial run, not by
//! a tool that reads its memory. Of the others, the node opens the node file as the
//! program will (a refusal is recorded in words, with the device's group), then reads the
//! memory its driver reports (sysfs `mem_info_vram_*`, or `nvidia-smi` for an NVIDIA
//! device, but not while any NVIDIA device is reserved: it attaches every card): under a
//! tenth free is `busy`. A named row is refused when no device of its class is one the node
//! may use.
//!
//! **A trial** of a row on a device (or on the CPU): its `needs` against the program's
//! listings; one picture through the row's arguments (it opens); then each generated
//! source the row's `input` claims, through the row's real arguments at the default
//! picture (640 wide, full rate) with the thumbnail output to a loopback sink (it runs),
//! the output read as fragments and checked (it plays: an init naming the row's codec, a
//! key picture among the first [`KEY_WITHIN`]). Every run has [`RUN_DEADLINE`]; past it
//! the program's process group is killed. The sources are made once by the program
//! itself, interlaced, 25 a second: [`LEAD_IN_S`] to warm the encoder, then
//! [`MEASURED_S`] measured from the first fragment past the lead-in to the last, as media
//! seconds over wall seconds (`speed`) and the program's user and system time over media
//! seconds (`cpu`, of a core). Trials run one at a time, under `nice`, in the background.
//!
//! **The order**: `--av-prefer` first, then by `cpu` on the larger `h264` source; a row
//! only on `busy` devices is left out unless `--av-busy-ok`. The record is cached in the
//! state directory's [`CACHE_FILE`], used while the program's stamp, the rows, the devices,
//! the policy and the node's account (its user and groups) are the same; a record holding a
//! failure that may clear (a listing, a deadline, a source not made, a device refused) is
//! not kept.

use std::collections::{BTreeMap, VecDeque};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock, Weak};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::sync::watch;
use zeta_core::modes::ModesHandle;
use zeta_core::modes::av_file::{AvFile, AvOutput, AvRow, DEFAULT_ROW, DeviceClass};
use zeta_core::modes::handlers::ProgramStamp;

pub use zeta_core::host::{
    AvPolicy, AvRecord, BUSY, DeviceRecord, FREE, HostProbe, PipelineRecord, RESERVED, SourceRecord,
};

use crate::av_probe::{self, Listings};
use crate::av_rows::{PictureRate, Step, picture_args, thumb_args};
use crate::fmp4::{self, Segment};
use crate::proc::{self, lock};

/// How long one run of the program may take before its process group is killed.
pub const RUN_DEADLINE: Duration = Duration::from_secs(20);
/// How long making one source may take.
const MAKE_DEADLINE: Duration = Duration::from_secs(60);
/// A row passes when it runs faster than this many times real time on a larger source.
pub const PASS_SPEED: f64 = 1.5;
/// How much cheaper, for the service's codec, the trial must have measured a row than the one
/// a picture leaves for it to count as cheaper: a quarter. The CPU rows' figures lie within a
/// few per cent of each other and change places from one trial to the next, so a smaller
/// difference is no reason to move.
pub const CHEAPER_BY: f64 = 0.25;
/// A row's device is full at the services on it when one of them falls behind within this
/// long after another started there.
pub const FILLED_WITHIN: Duration = Duration::from_secs(10);
/// A device with less than this share of its memory free is `busy`.
pub const BUSY_FREE: f64 = 0.1;
/// Seconds of picture before the measured ones, so the encoder is warm.
pub const LEAD_IN_S: f64 = 0.5;
/// Seconds of picture measured.
pub const MEASURED_S: f64 = 3.0;
/// A key picture must come among a row's first this many pictures.
pub const KEY_WITHIN: usize = 26;
/// The trial's record in the state directory.
pub const CACHE_FILE: &str = "av-trial.json";
/// The generated sources' directory in the state directory.
pub const SOURCES_DIR: &str = "av-trial";
/// The `nice` increment the trial's programs run at.
const NICE: &str = "10";
/// `/proc/<pid>/stat`'s clock ticks a second (`USER_HZ`, 100 on Linux whatever the kernel's
/// own rate).
const USER_HZ: f64 = 100.0;
/// The source codecs, and the sizes each is made at (the first the larger, which decides).
const CODECS: [&str; 2] = ["h264", "mpeg2video"];
const SIZES: [(u32, u32); 2] = [(1920, 1080), (720, 576)];
/// The picture the trial runs a row at: the default.
const STEP: Step = Step {
    width: 640,
    rate: PictureRate::Full,
};
/// Stderr lines kept of a run, for its reason.
const TAIL: usize = 4;

/// A video device as the host lists it, read without opening it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Device {
    /// Its render node, `/dev/dri/renderD129`.
    pub path: String,
    /// Its kernel driver; empty when the system does not say.
    pub driver: String,
    /// Its PCI address, `0000:06:00.0`, when it is on PCI.
    pub pci: Option<String>,
    /// The group its node belongs to, for the words of a refusal.
    pub group: Option<String>,
}

impl Device {
    /// `nvidia` for the `nvidia` driver, a DRM render node for any other.
    pub fn class(&self) -> DeviceClass {
        if self.driver == "nvidia" {
            DeviceClass::Nvidia
        } else {
            DeviceClass::DrmRender
        }
    }
}

/// Where the trial finds the host's devices. The node's is [`HostDevices`]; a test names
/// its own.
pub trait DeviceSource: Send + Sync {
    /// The devices, read from the file system without opening any.
    fn devices(&self) -> Vec<Device>;
    /// Its memory in use and in all, in bytes, where its driver says. Never asked of a
    /// reserved device.
    fn memory(&self, device: &Device) -> Option<(u64, u64)>;
    /// Open its node for reading and writing, as the program will, and close it again.
    /// Never asked of a reserved device.
    fn open(&self, device: &Device) -> io::Result<()>;
    /// Says a line to the operator: on the node's stderr, unless a test keeps it.
    fn say(&self, line: &str) {
        eprintln!("{line}");
    }
    /// Whether the node's account is in `device`'s group while this process is not: it
    /// joined after the process started. Asked of a device it may not open.
    fn joined_after_start(&self, _device: &Device) -> bool {
        false
    }
}

/// The host's render nodes: `/dev/dri/renderD*`, each with its driver and PCI address
/// from `/sys/class/drm/<node>/device/uevent`.
pub struct HostDevices;

impl HostDevices {
    fn sys(device: &Device) -> Option<PathBuf> {
        let name = Path::new(&device.path).file_name()?;
        Some(Path::new("/sys/class/drm").join(name).join("device"))
    }
}

impl DeviceSource for HostDevices {
    fn devices(&self) -> Vec<Device> {
        let Ok(dir) = std::fs::read_dir("/dev/dri") else {
            return Vec::new();
        };
        let mut nodes: Vec<(u32, String)> = dir
            .filter_map(|e| {
                let name = e.ok()?.file_name().into_string().ok()?;
                let n = name.strip_prefix("renderD")?.parse().ok()?;
                Some((n, name))
            })
            .collect();
        nodes.sort();
        nodes
            .into_iter()
            .map(|(_, name)| {
                let path = format!("/dev/dri/{name}");
                let uevent =
                    std::fs::read_to_string(format!("/sys/class/drm/{name}/device/uevent"))
                        .unwrap_or_default();
                let field = |key: &str| {
                    uevent
                        .lines()
                        .find_map(|l| l.strip_prefix(key)?.strip_prefix('='))
                        .map(str::to_owned)
                };
                Device {
                    driver: field("DRIVER").unwrap_or_default(),
                    pci: field("PCI_SLOT_NAME"),
                    group: group_of(Path::new(&path)),
                    path,
                }
            })
            .collect()
    }

    fn memory(&self, device: &Device) -> Option<(u64, u64)> {
        let sys = Self::sys(device)?;
        let read = |f: &str| -> Option<u64> {
            std::fs::read_to_string(sys.join(f))
                .ok()?
                .trim()
                .parse()
                .ok()
        };
        if let (Some(used), Some(total)) = (read("mem_info_vram_used"), read("mem_info_vram_total"))
        {
            return Some((used, total));
        }
        if device.driver == "nvidia" {
            return nvidia_memory(device.pci.as_deref()?);
        }
        None
    }

    fn open(&self, device: &Device) -> io::Result<()> {
        std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&device.path)
            .map(drop)
    }

    /// By the process's own groups against the account's in `/etc/passwd` and
    /// `/etc/group` ([`joined_after_start`]).
    fn joined_after_start(&self, device: &Device) -> bool {
        let Some(group) = device.group.as_deref() else {
            return false;
        };
        let account = Account::now();
        let mut gids = account.groups.clone();
        gids.extend(account.gid);
        let read = |path: &str| std::fs::read_to_string(path).unwrap_or_default();
        account.uid.is_some_and(|uid| {
            joined_after_start(group, uid, &gids, &read("/etc/passwd"), &read("/etc/group"))
        })
    }
}

/// The name of the group `path` belongs to, from `/etc/group`.
fn group_of(path: &Path) -> Option<String> {
    use std::os::unix::fs::MetadataExt;
    let gid = std::fs::metadata(path).ok()?.gid().to_string();
    std::fs::read_to_string("/etc/group")
        .ok()?
        .lines()
        .find_map(|l| {
            let mut f = l.split(':');
            let name = f.next()?;
            (f.nth(1)? == gid).then(|| name.to_owned())
        })
}

/// `nvidia-smi`'s memory in use and in all for the card at `pci`, when the program is
/// there and answers within 2 s.
fn nvidia_memory(pci: &str) -> Option<(u64, u64)> {
    let smi = proc::find_program(&["nvidia-smi".into()], None, std::env::var_os("PATH"))?;
    let mut child = std::process::Command::new(smi)
        .args([
            "--query-gpu=memory.used,memory.total",
            "--format=csv,noheader,nounits",
            "-i",
            pci,
        ])
        .env_clear()
        .envs(proc::cleared_env(&[]))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()?;
    let until = Instant::now() + Duration::from_secs(2);
    while child.try_wait().ok()?.is_none() {
        if Instant::now() > until {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let mut text = String::new();
    std::io::Read::read_to_string(&mut child.stdout.take()?, &mut text).ok()?;
    let mut mib = text.trim().split(',').map(|s| s.trim().parse::<u64>().ok());
    Some((mib.next()?? << 20, mib.next()?? << 20))
}

/// Where a service's picture runs: a row, and the device it opens (`None` on the CPU).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    pub row: String,
    pub device: Option<String>,
}

impl Choice {
    /// The floor: `jpeg` on the CPU.
    pub fn jpeg() -> Self {
        Choice {
            row: DEFAULT_ROW.into(),
            device: None,
        }
    }
    fn key(&self) -> Key {
        (self.row.clone(), self.device.clone())
    }
}

type Key = (String, Option<String>);

/// The services on a row and device now, and the count it was found full at.
#[derive(Default)]
struct Load {
    running: u32,
    full_at: Option<u32>,
    /// When services started here, within [`FILLED_WITHIN`] (the older are let go).
    starts: VecDeque<Instant>,
}

/// Words of a program whose device was lost or reset under it, as the AMD card's driver
/// says them (`The CS has cancelled because the context is lost`, `VRAM is lost due to GPU
/// reset`) and as other drivers and encoders do (`device lost`, `Failed to end picture
/// encode`, a ring's `timeout`), matched without case. Kept short: a program that dies in
/// other words is retried on the same device. `handlers/README.md` names them beside the
/// families of arguments that use a device.
pub const LOST_WORDS: [&str; 4] = [
    "context is lost",
    "vram is lost",
    "device lost",
    "failed to end picture encode",
];

/// Whether one line of a program's last words says its device was lost ([`LOST_WORDS`], or
/// the word `ring` followed by `timeout` on the line). Give it the lines one by one: joined
/// lines would match `ring` and `timeout` across them.
pub fn device_lost(line: &str) -> bool {
    let line = line.to_ascii_lowercase();
    if LOST_WORDS.iter().any(|w| line.contains(w)) {
        return true;
    }
    let word = |c: Option<char>| c.is_some_and(|c| c.is_ascii_alphanumeric());
    line.match_indices("ring").any(|(at, _)| {
        let end = at + "ring".len();
        !word(line[..at].chars().next_back())
            && !word(line[end..].chars().next())
            && line[end..].contains("timeout")
    })
}

type Loads = Arc<Mutex<BTreeMap<Key, Load>>>;

/// A service on a row and device: counted in `running` until dropped.
pub struct Running {
    loads: Loads,
    key: Key,
    at: Instant,
}

impl Running {
    /// When the service was counted.
    pub fn at(&self) -> Instant {
        self.at
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if let Some(load) = lock(&self.loads).get_mut(&self.key) {
            load.running = load.running.saturating_sub(1);
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// Never run here, and no record cached.
    Untried,
    Running,
    Done,
    /// `--av-no-trial`.
    Off,
}

struct State {
    phase: Phase,
    /// A finished trial's (or the cache's) record is held: a re-run keeps placing by it.
    measured: bool,
    record: AvRecord,
    /// The devices as last listed (at start, then by each trial).
    devices: Vec<Device>,
    /// This node runs its trials ([`AvTrials::start`], or a re-run asked for): a reload
    /// that changes the rows is then tried. A one-shot command's never are.
    started: bool,
    /// The rows ([`rows_print`]) the record held was measured on: the cache's, or the
    /// last run's.
    tried: Option<String>,
    /// The rows the run going on now tries.
    trying: Option<String>,
}

/// What a cached record depends on.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct CacheKey {
    program: Option<(PathBuf, u64, Option<u128>)>,
    rows: String,
    devices: Vec<Device>,
    policy: AvPolicy,
    /// Who the node runs as: a device refused today may open once the account joins its
    /// group.
    account: Account,
}

/// The node process's effective user and groups, from `/proc/self/status`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Account {
    uid: Option<u32>,
    gid: Option<u32>,
    groups: Vec<u32>,
}

impl Account {
    fn now() -> Account {
        let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
        let field = |key: &str| {
            status
                .lines()
                .find_map(|l| l.strip_prefix(key))
                .map(|rest| {
                    rest.split_whitespace()
                        .filter_map(|n| n.parse().ok())
                        .collect::<Vec<u32>>()
                })
                .unwrap_or_default()
        };
        let mut groups = field("Groups:");
        groups.sort_unstable();
        Account {
            // Real, effective, saved, file system: the effective one opens files.
            uid: field("Uid:").get(1).copied(),
            gid: field("Gid:").get(1).copied(),
            groups,
        }
    }
}

/// What a trial run gave: the record, the devices it listed, and whether the record may be
/// cached (none of its failures could clear by themselves or by the operator's hand: a
/// listing that failed, a run killed at its deadline, a source not made in time, a device
/// the account may not open).
struct Tried {
    record: AvRecord,
    devices: Vec<Device>,
    keep: bool,
}

/// Ends a trial run that did not end itself (its task panicked, or was dropped): the
/// trials are done, every row failed in words, so nothing waits on them for ever.
struct Unfinished(Option<Arc<AvTrials>>);

impl Unfinished {
    /// The run ended as it should: nothing to do.
    fn done(mut self) {
        self.0 = None;
    }
}

impl Drop for Unfinished {
    fn drop(&mut self) {
        if let Some(me) = self.0.take() {
            let devices = lock(&me.state).devices.clone();
            let record = me.failed_all(
                "the trial stopped before it finished (its task ended)",
                &devices,
            );
            me.conclude(record, devices);
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Cache {
    key: CacheKey,
    record: AvRecord,
}

/// Where the trials read the rows they try and judge.
enum RowsFrom {
    File(Arc<AvFile>),
    /// The registry's at each use (the embedded rows while it holds none): the stage's
    /// own, so a reload's rows are the ones tried and judged.
    Modes(ModesHandle),
}

impl RowsFrom {
    fn now(&self) -> Arc<AvFile> {
        match self {
            RowsFrom::File(av) => av.clone(),
            RowsFrom::Modes(modes) => Arc::new(modes.get().map_or_else(
                || zeta_core::modes::av_file::builtin().clone(),
                |m| m.av().clone(),
            )),
        }
    }
}

/// The trials of one node, their record, and the services placed by it.
pub struct AvTrials {
    me: Weak<AvTrials>,
    rows: RowsFrom,
    policy: AvPolicy,
    state_dir: Option<PathBuf>,
    devices: Arc<dyn DeviceSource>,
    state: Mutex<State>,
    loads: Loads,
    /// The devices lost under a service since the last trial, with the words that said so.
    lost: Mutex<BTreeMap<String, String>>,
    /// Counts finished trials.
    finished: watch::Sender<u64>,
    /// The sources' directory when there is no state directory, kept while the trials are.
    scratch: Mutex<Option<tempfile::TempDir>>,
}

impl AvTrials {
    /// The trials of `av`'s rows under `policy` on the host's devices ([`HostDevices`]),
    /// cached in `state_dir` (none: nothing cached, the sources in a temporary directory).
    /// A cached record that still holds is taken now; otherwise nothing runs until
    /// [`AvTrials::start`].
    pub fn new(av: Arc<AvFile>, policy: AvPolicy, state_dir: Option<PathBuf>) -> Arc<Self> {
        Self::with_devices(av, policy, state_dir, Arc::new(HostDevices))
    }

    /// [`AvTrials::new`] on the devices `devices` lists.
    pub fn with_devices(
        av: Arc<AvFile>,
        policy: AvPolicy,
        state_dir: Option<PathBuf>,
        devices: Arc<dyn DeviceSource>,
    ) -> Arc<Self> {
        Self::build(RowsFrom::File(av), policy, state_dir, devices)
    }

    /// The trials of the rows `modes` holds at each use (the stage's own registry, so a
    /// reload's rows are tried on request and judged at once), on `devices`.
    pub fn following(
        modes: ModesHandle,
        policy: AvPolicy,
        state_dir: Option<PathBuf>,
        devices: Arc<dyn DeviceSource>,
    ) -> Arc<Self> {
        Self::build(RowsFrom::Modes(modes), policy, state_dir, devices)
    }

    /// The rows the trials try and judge now.
    pub fn rows(&self) -> Arc<AvFile> {
        self.rows.now()
    }

    fn build(
        rows: RowsFrom,
        policy: AvPolicy,
        state_dir: Option<PathBuf>,
        devices: Arc<dyn DeviceSource>,
    ) -> Arc<Self> {
        let (finished, _) = watch::channel(0);
        Arc::new_cyclic(|me| {
            let trials = AvTrials {
                me: me.clone(),
                rows,
                policy,
                state_dir,
                devices,
                state: Mutex::new(State {
                    phase: Phase::Untried,
                    measured: false,
                    record: AvRecord::default(),
                    devices: Vec::new(),
                    started: false,
                    tried: None,
                    trying: None,
                }),
                loads: Loads::default(),
                lost: Mutex::default(),
                finished,
                scratch: Mutex::new(None),
            };
            let listed = trials.devices.devices();
            let state = if trials.policy.no_trial {
                for line in unmatched(&trials.policy, &listed) {
                    trials.devices.say(&format!("zeta: av: {line}"));
                }
                State {
                    phase: Phase::Off,
                    measured: false,
                    record: trials.untried(&listed, "not tried: the node runs with --av-no-trial"),
                    devices: listed.clone(),
                    started: false,
                    tried: None,
                    trying: None,
                }
            } else if let Some(record) = trials.cached(&listed) {
                // Said at every start, not only the one that tried.
                for line in &record.notes {
                    trials.devices.say(&format!("zeta: av: {line}"));
                }
                State {
                    phase: Phase::Done,
                    measured: true,
                    record,
                    devices: listed.clone(),
                    started: false,
                    // The cache holds only for the rows as they are now.
                    tried: Some(rows_print(&trials.rows())),
                    trying: None,
                }
            } else {
                State {
                    phase: Phase::Untried,
                    measured: false,
                    record: trials.untried(&listed, "not tried yet"),
                    devices: listed.clone(),
                    started: false,
                    tried: None,
                    trying: None,
                }
            };
            *lock(&trials.state) = state;
            trials
        })
    }

    /// Run the trials in the background, one at a time at low priority, unless a cached
    /// record holds, they are running, or the node runs with `--av-no-trial`. Returns at
    /// once. From now on a reload that changes the rows tries them again
    /// ([`HostProbe::rows_reloaded`]).
    pub fn start(self: &Arc<Self>) {
        let phase = {
            let mut s = lock(&self.state);
            s.started = true;
            s.phase
        };
        if phase == Phase::Untried {
            self.begin();
        }
    }

    /// Run the trials again when the rows they read are not those the record held was
    /// measured on: in the background, once for each change. Nothing on trials never
    /// started (a one-shot command's) or off (`--av-no-trial`); while a run goes on, its
    /// end looks again.
    fn follow(&self) {
        let now = rows_print(&self.rows());
        let stale = {
            let s = lock(&self.state);
            s.started && s.phase == Phase::Done && s.tried.as_deref() != Some(now.as_str())
        };
        if stale {
            self.begin();
        }
    }

    /// Start a run of the trials now unless one is running or they are off.
    fn begin(&self) {
        // The rows as they are now, tried and kept as one.
        let rows = self.rows();
        {
            let mut s = lock(&self.state);
            if matches!(s.phase, Phase::Running | Phase::Off) {
                return;
            }
            s.phase = Phase::Running;
            s.started = true;
            s.trying = Some(rows_print(&rows));
            s.record.probed = None;
        }
        let Some(me) = self.me.upgrade() else {
            return;
        };
        tokio::spawn(async move {
            let unfinished = Unfinished(Some(me.clone()));
            let tried = match me.sources_dir() {
                Ok(dir) => trial(&rows, &me.policy, me.devices.clone(), &dir).await,
                Err(e) => {
                    let devices = lock(&me.state).devices.clone();
                    Tried {
                        record: me.failed_all(
                            &format!("the trial has nowhere to keep its sources: {e}"),
                            &devices,
                        ),
                        devices,
                        keep: false,
                    }
                }
            };
            if tried.keep {
                me.write_cache(&tried.record, &tried.devices, &rows);
            } else {
                // A record that could clear is tried again at the next start.
                me.forget_cache();
            }
            me.conclude(tried.record, tried.devices);
            unfinished.done();
            // Rows reloaded while this ran are tried now.
            me.follow();
        });
    }

    /// The trials are done with `record`: it places services from now on, the counts found
    /// full are forgotten, and whoever waits is told.
    fn conclude(&self, record: AvRecord, devices: Vec<Device>) {
        {
            let mut s = lock(&self.state);
            s.record = record;
            s.devices = devices;
            s.phase = Phase::Done;
            s.measured = true;
            s.tried = s.trying.take();
        }
        // A count found full, and a device lost, hold until the next trial.
        for load in lock(&self.loads).values_mut() {
            load.full_at = None;
        }
        lock(&self.lost).clear();
        self.finished.send_modify(|n| *n += 1);
    }

    /// The record now: the trials' (or the cache's), with the services running on each row.
    pub fn record(&self) -> AvRecord {
        let mut record = lock(&self.state).record.clone();
        let loads = lock(&self.loads);
        let lost = lock(&self.lost);
        for p in &mut record.pipelines {
            if let Some(load) = loads.get(&(p.row.clone(), p.device.clone())) {
                p.running = load.running;
                p.full_at = load.full_at;
            }
            if let Some(why) = p.device.as_ref().and_then(|d| lost.get(d)) {
                p.ok = false;
                p.reason = Some(format!(
                    "its device was lost under a service ({why}); not placed on until the next \
                     trial"
                ));
            }
        }
        record
    }

    /// Where a service's picture runs.
    ///
    /// - `named` (its `picture.pipeline`) is held: that row, on the device its trial
    ///   passed on, else on the first of its class the node may use, whatever its trial
    ///   found or before it has run (a row that cannot run then fails with the program's
    ///   own error). A device row with no device the node may use is refused in words
    ///   (`Err`): every device of its class reserved by the operator, none at all, or (for a
    ///   row that cannot name its device, as `nvenc`) any device of its class reserved.
    /// - Else the first row in the order that passed for `source_codec`: on a device, its
    ///   larger source of that codec ran above [`PASS_SPEED`] there (a codec the trial did
    ///   not measure is never placed on a device); on the CPU the same, or for a codec not
    ///   tried the row's `ok`. With room on its device (fewer running than it was found
    ///   full at), and on a `busy` device only with `--av-busy-ok`. With `--av-no-trial`
    ///   the order is `--av-prefer`, then `jpeg`, untried.
    /// - `jpeg` on the CPU when nothing else is: while the first trials run, and as the
    ///   floor.
    /// - With `cheaper_than`, only a row measured at least [`CHEAPER_BY`] cheaper than that
    ///   one, and `Ok(None)` when none with room is: stay where you are.
    pub fn choose(
        &self,
        rows: &AvFile,
        source_codec: &str,
        named: Option<&str>,
        cheaper_than: Option<&str>,
    ) -> Result<Option<Choice>, String> {
        if let Some(name) = named {
            return self.held(rows, name, source_codec).map(Some);
        }
        Ok(match cheaper_than {
            Some(_) => self.place(rows, source_codec, cheaper_than, &[]),
            None => Some(
                self.place(rows, source_codec, None, &[])
                    .unwrap_or_else(Choice::jpeg),
            ),
        })
    }

    /// The next place for a picture that failed at `tried` (each a start that failed on
    /// its device): the first in the order, as [`AvTrials::choose`] places one on `rows`,
    /// that is none of them; `jpeg` as the floor.
    pub fn next_after(&self, rows: &AvFile, source_codec: &str, tried: &[Choice]) -> Choice {
        self.place(rows, source_codec, None, tried)
            .unwrap_or_else(Choice::jpeg)
    }

    /// The services running on `c` now.
    pub fn running_on(&self, c: &Choice) -> u32 {
        lock(&self.loads).get(&c.key()).map_or(0, |l| l.running)
    }

    /// Whether the node's policy lets `row` (as it is in the rows that will run) open
    /// `device`: a CPU row opens none; a device row only a device [`usable`] allows it.
    fn allowed(&self, devices: &[Device], row: &AvRow, codec: &str, device: Option<&str>) -> bool {
        if row.device == DeviceClass::None {
            return device.is_none();
        }
        usable(row, Some(codec), devices, &self.policy)
            .is_ok_and(|may| may.iter().any(|d| Some(d.path.as_str()) == device))
    }

    /// The first place in the order for `source_codec` (see [`AvTrials::choose`]), not in
    /// `except`; `None` when there is none, or nothing is measured yet. Each row is judged
    /// as it is in `rows` (the ones that will run): a row they lack, or whose device the
    /// policy does not allow it now, is passed over.
    fn place(
        &self,
        rows: &AvFile,
        source_codec: &str,
        cheaper_than: Option<&str>,
        except: &[Choice],
    ) -> Option<Choice> {
        let s = lock(&self.state);
        let tried = s.measured && s.phase != Phase::Off;
        if !(tried || s.phase == Phase::Off) {
            return None;
        }
        let loads = lock(&self.loads);
        let room = |p: &PipelineRecord| {
            loads
                .get(&(p.row.clone(), p.device.clone()))
                .and_then(|l| l.full_at.map(|f| l.running < f))
                .unwrap_or(true)
        };
        let lost_devices = lock(&self.lost);
        let lost = |p: &PipelineRecord| {
            p.device
                .as_ref()
                .is_some_and(|d| lost_devices.contains_key(d))
        };
        let busy = |device: &Option<String>| {
            s.record
                .devices
                .iter()
                .any(|d| Some(&d.device) == device.as_ref() && d.state == BUSY)
        };
        let leaving = cheaper_than.and_then(|c| cost_of(&s.record, c, source_codec));
        for name in &s.record.order {
            let Some(row) = rows.row(name) else {
                continue;
            };
            for p in s.record.pipelines.iter().filter(|p| &p.row == name) {
                let usable = if tried {
                    p.ok && fits(p, source_codec)
                } else {
                    true
                };
                let here = Choice {
                    row: p.row.clone(),
                    device: p.device.clone(),
                };
                if !usable
                    || !self.allowed(&s.devices, row, source_codec, p.device.as_deref())
                    || (busy(&p.device) && !self.policy.busy_ok)
                    || !room(p)
                    || lost(p)
                    || except.contains(&here)
                {
                    continue;
                }
                if cheaper_than.is_some() {
                    match (cost(p, source_codec), leaving) {
                        (Some(a), Some(b)) if a <= b * (1.0 - CHEAPER_BY) => {}
                        _ => continue,
                    }
                }
                return Some(here);
            }
        }
        None
    }

    /// The row `name` of `rows` (the ones the stage will run), as [`AvTrials::choose`] holds
    /// it: on the CPU; or on the device its trial passed on, else the first of its class the
    /// node may use. A device row with none it may use is refused in words; so is a name
    /// `rows` lacks.
    pub fn held(&self, rows: &AvFile, name: &str, source_codec: &str) -> Result<Choice, String> {
        let Some(row) = rows.row(name) else {
            return Err(format!(
                "unknown picture.pipeline {name:?}; known: {}",
                rows.row_names().join(", ")
            ));
        };
        if row.device == DeviceClass::None {
            return Ok(Choice {
                row: name.into(),
                device: None,
            });
        }
        let s = lock(&self.state);
        let may = usable(row, Some(source_codec), &s.devices, &self.policy)
            .map_err(|why| format!("picture.pipeline {name}: {why}"))?;
        let passed = s
            .record
            .pipelines
            .iter()
            .filter(|p| p.row == name && p.ok)
            .filter_map(|p| p.device.as_deref())
            .find(|d| may.iter().any(|m| m.path == *d));
        let device = passed
            .map(String::from)
            .or_else(|| may.first().map(|d| d.path.clone()));
        Ok(Choice {
            row: name.into(),
            device,
        })
    }

    /// Count a service on `c` until the guard is dropped.
    pub fn started(&self, c: &Choice) -> Running {
        let key = c.key();
        let at = Instant::now();
        {
            let mut loads = lock(&self.loads);
            let load = loads.entry(key.clone()).or_default();
            load.running += 1;
            while load
                .starts
                .front()
                .is_some_and(|s| at.duration_since(*s) > FILLED_WITHIN)
            {
                load.starts.pop_front();
            }
            load.starts.push_back(at);
        }
        Running {
            loads: self.loads.clone(),
            key,
            at,
        }
    }

    /// Whether a service other than the one counted from `mine` started on `device` (any
    /// row) within [`FILLED_WITHIN`] of now.
    pub fn another_started_on(&self, device: &str, mine: Instant) -> bool {
        let now = Instant::now();
        lock(&self.loads)
            .iter()
            .filter(|((_, d), _)| d.as_deref() == Some(device))
            .flat_map(|(_, l)| l.starts.iter())
            .any(|s| *s != mine && now.duration_since(*s) <= FILLED_WITHIN)
    }

    /// The first place in the order for `source_codec` the trial measured at least
    /// [`CHEAPER_BY`] cheaper than the row `than`, with room, on no lost or reserved device,
    /// and none of `except`; `None` when there is none (or nothing is measured yet).
    pub fn cheaper(
        &self,
        rows: &AvFile,
        source_codec: &str,
        than: &str,
        except: &[Choice],
    ) -> Option<Choice> {
        self.place(rows, source_codec, Some(than), except)
    }

    /// How many trials have finished here (a cached record counts as none): a service that
    /// saw it change may be placed better now.
    pub fn finished_count(&self) -> u64 {
        *self.finished.borrow()
    }

    /// `c` is full at the count running now: one more would not start, or made a service
    /// on it fall behind. Drop the guard of the service that found it first, so the count
    /// is of the others. Held until the next trial.
    pub fn filled(&self, c: &Choice) {
        let mut loads = lock(&self.loads);
        let load = loads.entry(c.key()).or_default();
        load.full_at = Some(load.running);
    }

    /// `c`'s device was lost under a service (its program's words, `why`, say so:
    /// [`device_lost`]): no row is placed on that device until the next trial, which tries
    /// them again, and the record shows every row on it not `ok`, with the words. A picture
    /// that names its row is still held to it ([`AvTrials::held`]). Nothing for a choice on
    /// the CPU.
    pub fn lost(&self, c: &Choice, why: &str) {
        if let Some(device) = &c.device {
            lock(&self.lost).insert(device.clone(), why.trim().to_string());
        }
    }

    /// Forgets every lost device, as a trial's end does.
    #[cfg(test)]
    pub(crate) fn forget_lost(&self) {
        lock(&self.lost).clear();
    }

    /// Why `device` is lost ([`AvTrials::lost`]), until the next trial; `None` when it is not.
    pub fn is_lost(&self, device: &str) -> Option<String> {
        lock(&self.lost).get(device).cloned()
    }

    /// The policy the trials run under.
    pub fn policy(&self) -> &AvPolicy {
        &self.policy
    }

    /// Where the generated sources are kept: the state directory's [`SOURCES_DIR`], else a
    /// temporary directory kept while these trials are.
    fn sources_dir(&self) -> io::Result<PathBuf> {
        if let Some(dir) = &self.state_dir {
            let dir = dir.join(SOURCES_DIR);
            std::fs::create_dir_all(&dir)?;
            return Ok(dir);
        }
        let mut scratch = lock(&self.scratch);
        if scratch.is_none() {
            *scratch = Some(tempfile::Builder::new().prefix("zeta-av-trial").tempdir()?);
        }
        Ok(scratch.as_ref().expect("made above").path().to_path_buf())
    }

    fn cache_key(&self, devices: &[Device], rows: &AvFile) -> CacheKey {
        let account = Account::now();
        let program = ProgramStamp::found(&rows.programs).map(|s| {
            let modified = s
                .modified
                .and_then(|m| m.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_nanos());
            (s.path, s.len, modified)
        });
        CacheKey {
            program,
            rows: rows_print(rows),
            devices: devices.to_vec(),
            policy: self.policy.clone(),
            account,
        }
    }

    /// The cached record, when what it depends on is as it is now.
    fn cached(&self, devices: &[Device]) -> Option<AvRecord> {
        let path = self.state_dir.as_ref()?.join(CACHE_FILE);
        let cache: Cache = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
        if cache.key != self.cache_key(devices, &self.rows()) {
            return None;
        }
        let mut record = cache.record;
        for p in &mut record.pipelines {
            p.running = 0;
            p.full_at = None;
        }
        Some(record)
    }

    /// Remove a cached record, so the next start tries again.
    fn forget_cache(&self) {
        if let Some(dir) = &self.state_dir {
            let _ = std::fs::remove_file(dir.join(CACHE_FILE));
        }
    }

    fn write_cache(&self, record: &AvRecord, devices: &[Device], rows: &AvFile) {
        let Some(dir) = &self.state_dir else {
            return;
        };
        let cache = Cache {
            key: self.cache_key(devices, rows),
            record: record.clone(),
        };
        let path = dir.join(CACHE_FILE);
        let part = dir.join(format!("{CACHE_FILE}.part"));
        let written = serde_json::to_vec_pretty(&cache)
            .map_err(io::Error::other)
            .and_then(|b| std::fs::write(&part, b))
            .and_then(|()| std::fs::rename(&part, &path));
        if let Err(e) = written {
            eprintln!("zeta: av trial: cannot write {}: {e}", path.display());
        }
    }

    /// The record before any trial: each row untried, for `why`; the devices by policy
    /// alone, never opened.
    fn untried(&self, devices: &[Device], why: &str) -> AvRecord {
        let rows = self.rows();
        let reserved = |d: &Device| self.policy.reserves(&d.path, d.pci.as_deref(), &d.driver);
        let records = devices
            .iter()
            .map(|d| DeviceRecord {
                device: d.path.clone(),
                driver: d.driver.clone(),
                state: if reserved(d) { RESERVED } else { "not tried" }.into(),
            })
            .collect();
        let mut pipelines = Vec::new();
        for row in &rows.pipelines {
            let blank = |device: Option<String>, reason: String| PipelineRecord {
                row: row.name.clone(),
                device,
                ok: false,
                reason: Some(reason),
                output: Some(output_text(&row.output)),
                sources: BTreeMap::new(),
                proven: row.proven,
                running: 0,
                full_at: None,
            };
            match usable(row, None, devices, &self.policy) {
                Ok(list) if list.is_empty() => pipelines.push(blank(None, why.into())),
                Ok(list) => pipelines.extend(
                    list.into_iter()
                        .map(|d| blank(Some(d.path.clone()), why.into())),
                ),
                Err(reason) => pipelines.push(blank(None, reason)),
            }
        }
        let mut order: Vec<String> = Vec::new();
        if self.policy.no_trial {
            for name in &self.policy.prefer {
                if rows.row(name).is_some() && !order.contains(name) {
                    order.push(name.clone());
                }
            }
        }
        if !order.iter().any(|r| r == DEFAULT_ROW) {
            order.push(DEFAULT_ROW.into());
        }
        AvRecord {
            program: String::new(),
            probed: None,
            devices: records,
            pipelines,
            order,
            notes: unmatched(&self.policy, devices),
        }
    }

    fn failed_all(&self, reason: &str, devices: &[Device]) -> AvRecord {
        let mut record = self.untried(devices, reason);
        // Every row failed for that reason, whatever else it would have said.
        for p in &mut record.pipelines {
            p.reason = Some(reason.into());
        }
        record.probed = Some(rfc3339(SystemTime::now()));
        record
    }
}

#[async_trait]
impl HostProbe for AvTrials {
    async fn av(&self, again: bool) -> AvRecord {
        if again && !self.policy.no_trial {
            let mut done = self.finished.subscribe();
            done.borrow_and_update();
            self.begin();
            let _ = done.changed().await;
        }
        self.record()
    }

    /// The rows changed: tried again in the background ([`AvTrials::follow`]), the record
    /// meanwhile `probed: null` and services placed by the last one measured.
    fn rows_reloaded(&self) {
        // A run is spawned on the node's runtime; a reload outside one starts none.
        if tokio::runtime::Handle::try_current().is_ok() {
            self.follow();
        }
    }
}

/// The trials a stage reaches when the node has set them (the registry is built before the
/// rows they try are loaded).
#[derive(Clone, Default)]
pub struct TrialsHandle(Arc<RwLock<Option<Arc<AvTrials>>>>);

impl TrialsHandle {
    /// The trials held now; `None` until set.
    pub fn get(&self) -> Option<Arc<AvTrials>> {
        self.0.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Hold `trials` from now on.
    pub fn set(&self, trials: Arc<AvTrials>) {
        *self.0.write().unwrap_or_else(|e| e.into_inner()) = Some(trials);
    }
}

/// A record passed for `codec`: its larger source of that codec ran above [`PASS_SPEED`].
/// A codec not tried takes the row's `ok` on the CPU only: on a device it is never placed
/// (a failure there would read as the device being full).
fn fits(p: &PipelineRecord, codec: &str) -> bool {
    match p.sources.get(codec) {
        Some(s) => s.speed > PASS_SPEED,
        None => p.device.is_none() && p.ok && !CODECS.contains(&codec),
    }
}

/// What a record cost for `codec`: its larger source of that codec, else of `h264`, else
/// the least of any.
fn cost(p: &PipelineRecord, codec: &str) -> Option<f64> {
    p.sources
        .get(codec)
        .or_else(|| p.sources.get(CODECS[0]))
        .map(|s| s.cpu)
        .or_else(|| p.sources.values().map(|s| s.cpu).reduce(f64::min))
}

/// The least a row's passing records cost for `codec`.
fn cost_of(record: &AvRecord, row: &str, codec: &str) -> Option<f64> {
    record
        .pipelines
        .iter()
        .filter(|p| p.row == row && p.ok)
        .filter_map(|p| cost(p, codec))
        .reduce(f64::min)
}

fn output_text(o: &AvOutput) -> String {
    match o {
        AvOutput::Jpeg => "jpeg".into(),
        AvOutput::Fmp4 { codec } => format!("fmp4 {codec}"),
    }
}

fn class_name(c: DeviceClass) -> &'static str {
    match c {
        DeviceClass::None => "none",
        DeviceClass::DrmRender => "drm_render",
        DeviceClass::Nvidia => "nvidia",
    }
}

/// Whether the arguments a row runs name its device (`$device`): for `codec`, its input
/// for that codec (else `"*"`, as [`picture_args`] takes it) with its `picture` and
/// `thumb`; for no codec (a trial of every source), every input it has.
fn names_device(row: &AvRow, codec: Option<&str>) -> bool {
    let has = |args: &Vec<String>| args.iter().any(|a| a.contains("$device"));
    if has(&row.picture) || has(&row.thumb) {
        return true;
    }
    match codec {
        Some(c) => row
            .input
            .get(c)
            .or_else(|| row.input.get("*"))
            .is_some_and(has),
        None => !row.input.is_empty() && row.input.values().all(has),
    }
}

/// The operator's reservations in words: each entry, with the devices it matches among
/// `devices` (or that it matches none).
fn reserved_text(policy: &AvPolicy, devices: &[Device]) -> String {
    policy
        .reserve
        .iter()
        .map(|r| {
            let matched: Vec<&str> = devices
                .iter()
                .filter(|d| {
                    AvPolicy {
                        reserve: vec![r.clone()],
                        ..AvPolicy::default()
                    }
                    .reserves(&d.path, d.pci.as_deref(), &d.driver)
                })
                .map(|d| d.path.as_str())
                .collect();
            match matched.as_slice() {
                [] => format!("{r} (matching no device found)"),
                [only] if only == r => r.clone(),
                _ => format!("{r} ({})", matched.join(", ")),
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// The operator's `--av-reserve` entries that match none of `devices`, in words with the
/// devices found: a reservation that holds nothing (a misspelt driver, say) is said.
fn unmatched(policy: &AvPolicy, devices: &[Device]) -> Vec<String> {
    let found = if devices.is_empty() {
        "none".to_string()
    } else {
        devices
            .iter()
            .map(|d| match &d.pci {
                Some(pci) => format!("{} ({}, {pci})", d.path, d.driver),
                None => format!("{} ({})", d.path, d.driver),
            })
            .collect::<Vec<_>>()
            .join(", ")
    };
    policy
        .reserve
        .iter()
        .filter(|r| {
            !devices.iter().any(|d| {
                AvPolicy {
                    reserve: vec![(*r).clone()],
                    ..AvPolicy::default()
                }
                .reserves(&d.path, d.pci.as_deref(), &d.driver)
            })
        })
        .map(|r| format!("--av-reserve {r} matches no device; found: {found}"))
        .collect()
}

/// The devices a row may be tried on or run on, for the source `codec` (`None`: every
/// source it claims): none for a CPU row; else those of its class that are not reserved, or
/// why there are none. A device row whose arguments cannot name its device (no `$device`
/// in the vector that would run) lets its program pick one, and a program's pick is not
/// bound by class (VAAPI with no device opens the first render node, whatever its driver),
/// nor by what the node has listed: so while the operator has reserved anything at all,
/// such a row is refused.
fn usable<'a>(
    row: &AvRow,
    codec: Option<&str>,
    devices: &'a [Device],
    policy: &AvPolicy,
) -> Result<Vec<&'a Device>, String> {
    if row.device == DeviceClass::None {
        return Ok(Vec::new());
    }
    let reserved = |d: &Device| policy.reserves(&d.path, d.pci.as_deref(), &d.driver);
    if !policy.reserve.is_empty() && !names_device(row, codec) {
        return Err(format!(
            "row {} cannot name its device (no $device in the arguments it runs), and the \
             operator has reserved {}",
            row.name,
            reserved_text(policy, devices)
        ));
    }
    let class = class_name(row.device);
    let of_class: Vec<&Device> = devices.iter().filter(|d| d.class() == row.device).collect();
    if of_class.is_empty() {
        return Err(format!("no device of class {class}"));
    }
    let held: Vec<&str> = of_class
        .iter()
        .filter(|d| reserved(d))
        .map(|d| d.path.as_str())
        .collect();
    let free: Vec<&Device> = of_class.into_iter().filter(|d| !reserved(d)).collect();
    if free.is_empty() {
        return Err(format!(
            "no device of class {class} the node may open (reserved by the operator: {})",
            held.join(", ")
        ));
    }
    Ok(free)
}

/// The last check before a program of a device row starts (a trial's or a service's),
/// whatever the row says: while the operator has reserved anything, its arguments must name
/// the device it was placed on, and no other path under `/dev/` ([`device_paths`]) but
/// those that open no device ([`harmless`]). Else it is refused in words.
///
/// Paths are compared whole and as written: `/dev/dri/renderD12` does not name
/// `/dev/dri/renderD128`, and another spelling under `/dev/` of the placed device
/// (`/dev//dri/...`) is another device. What it does not see is said at [`device_paths`].
pub fn device_guard(
    row: &AvRow,
    args: &[String],
    device: Option<&str>,
    policy: &AvPolicy,
) -> Result<(), String> {
    if row.device == DeviceClass::None || policy.reserve.is_empty() {
        return Ok(());
    }
    let held = policy.reserve.join(", ");
    let Some(device) = device else {
        return Err(format!(
            "row {} runs on a device and was placed on none, while the operator has reserved \
             {held}: not started",
            row.name
        ));
    };
    let mut named = false;
    for arg in args {
        for path in device_paths(arg) {
            if path == device {
                named = true;
            } else if !harmless(path) {
                return Err(format!(
                    "row {}'s arguments name another device ({path}, in {arg}) beside \
                     {device}, while the operator has reserved {held}: not started",
                    row.name
                ));
            }
        }
    }
    if !named {
        return Err(format!(
            "row {}'s arguments do not name {device}, the device it was placed on, so its \
             program would pick one itself, while the operator has reserved {held}: not \
             started",
            row.name
        ));
    }
    Ok(())
}

/// The characters that end a path inside an argument: the program's own separators
/// (`vaapi=va:/dev/dri/renderD129,driver=x`, a filter's `a=b:c`, a URL's `file:`), quotes,
/// and brackets (and white space). Every other character is taken as part of the path, so
/// a path this cannot read whole is a longer one, never the placed device.
const PATH_ENDS: &[char] = &[
    ',', ':', '=', ';', '@', '|', '\'', '"', '(', ')', '[', ']', '{', '}', '<', '>',
];

/// Every path under `/dev/` that `arg` names: from each `/dev/` in it to the next of
/// [`PATH_ENDS`] or white space, unless a name character (an ASCII letter or digit, `_` or
/// `-`) comes just before it, when `dev` is the end of a longer directory name
/// (`/home/dev/x`). So `//dev/...`, `/./dev/...`, `/../dev/...` and `x+/dev/...` are device
/// paths too.
///
/// Not seen: a relative path, and a link to a device from outside `/dev/`. That includes
/// `/proc/self/root/dev/...`, whose `/dev/` follows a name character. `handlers/README.md`
/// says so to the operator.
fn device_paths(arg: &str) -> impl Iterator<Item = &str> {
    arg.match_indices("/dev/").filter_map(move |(at, _)| {
        let named = arg[..at]
            .chars()
            .next_back()
            .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
        let rest = &arg[at..];
        let end = rest
            .find(|c: char| c.is_whitespace() || PATH_ENDS.contains(&c))
            .unwrap_or(rest.len());
        (!named).then_some(&rest[..end])
    })
}

/// A path under `/dev/` that opens no device: the null and zero devices, and the program's
/// own standard streams and open descriptors.
fn harmless(path: &str) -> bool {
    const PLAIN: [&str; 5] = [
        "/dev/null",
        "/dev/zero",
        "/dev/stdin",
        "/dev/stdout",
        "/dev/stderr",
    ];
    PLAIN.contains(&path)
        || path
            .strip_prefix("/dev/fd/")
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// What a record's rows are known by (in the cache's key, and to tell a reload that changed
/// them): [`fnv`] of their JSON.
fn rows_print(rows: &AvFile) -> String {
    fnv(serde_json::to_string(rows).unwrap_or_default().as_bytes())
}

/// 64-bit FNV-1a, in hex: a hash of the rows that is the same from one build to the next.
fn fnv(bytes: &[u8]) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{h:016x}")
}

/// `YYYY-MM-DDTHH:MM:SSZ`.
fn rfc3339(t: SystemTime) -> String {
    let ns = t
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() * 1_000_000_000);
    let full = zeta_core::capture::iso8601(zeta_core::types::Timestamp(ns));
    format!("{}Z", &full[..19])
}

/// A generated source: its codec, size and file.
struct Source {
    codec: &'static str,
    size: (u32, u32),
    path: PathBuf,
}

impl Source {
    /// Its key in a record: the codec for the larger size, `<codec> <w>x<h>` otherwise.
    fn key(&self) -> String {
        if self.size == SIZES[0] {
            self.codec.into()
        } else {
            format!("{} {}x{}", self.codec, self.size.0, self.size.1)
        }
    }
}

/// The program's arguments under `nice` when it is there (it then execs the program, so
/// the pid is the program's), else the program's own.
fn niced(program: &Path, args: Vec<String>) -> (PathBuf, Vec<String>) {
    match proc::find_program(&["nice".into()], None, std::env::var_os("PATH")) {
        Some(nice) => {
            let mut all = vec!["-n".into(), NICE.into(), program.display().to_string()];
            all.extend(args);
            (nice, all)
        }
        None => (program.to_path_buf(), args),
    }
}

/// One fragment as it came out of a run.
struct Seen {
    at: Instant,
    decode_ns: u64,
    duration_ns: u64,
    key: bool,
    ticks: Option<u64>,
}

/// What a run gave: its init's MIME (when it had an init), and its fragments.
struct Outcome {
    init: Option<Option<String>>,
    seen: Vec<Seen>,
}

/// The program's user and system time so far, in clock ticks, from `/proc/<pid>/stat`.
fn cpu_ticks(pid: u32) -> Option<u64> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let mut f = stat.get(stat.rfind(')')? + 1..)?.split_whitespace();
    // After the name: state is field 3, utime 14 and stime 15.
    let utime: u64 = f.nth(11)?.parse().ok()?;
    let stime: u64 = f.next()?.parse().ok()?;
    Some(utime + stime)
}

/// Run `program` with `args` under `nice`, its stdin fed from `input`, its stdout read as
/// fragmented MP4 (`parse`) or only drained, within `deadline`; its process group killed
/// at the end whatever happened. `Err` in words: past the deadline, or the program's own
/// failure (its last stderr lines).
async fn run(
    program: &Path,
    args: Vec<String>,
    input: &Path,
    deadline: Duration,
    parse: bool,
) -> Result<Outcome, String> {
    let (exe, args) = niced(program, args);
    let mut p = proc::spawn(
        &exe,
        &args,
        &[],
        proc::Pipes {
            stdin: true,
            stdout: true,
        },
        None,
    )
    .map_err(|e| format!("{}: {e}", program.display()))?;
    let pid = p.child.id();
    let mut stdin = p.child.stdin.take().expect("piped");
    let stdout = p.child.stdout.take().expect("piped");
    let stderr = p.child.stderr.take().expect("piped");
    let input = input.to_path_buf();
    // A program that stops reading early (one picture, or a failure) closes the pipe: not
    // an error of the trial's.
    let _writer = proc::AbortOnDrop(tokio::spawn(async move {
        if let Ok(Ok(data)) = tokio::task::spawn_blocking(move || std::fs::read(input)).await {
            let _ = stdin.write_all(&data).await;
        }
        let _ = stdin.shutdown().await;
    }));
    let tail = Arc::new(Mutex::new(VecDeque::new()));
    let kept = tail.clone();
    let errors = proc::AbortOnDrop(tokio::spawn(async move {
        let mut r = BufReader::new(stderr);
        let mut line = Vec::new();
        loop {
            let more = matches!(
                proc::read_line(&mut r, &mut line, proc::LINE_MAX).await,
                Ok(true)
            );
            let text = String::from_utf8_lossy(&line).trim().to_owned();
            if !text.is_empty() {
                let mut t = lock(&kept);
                if t.len() == TAIL {
                    t.pop_front();
                }
                t.push_back(text);
            }
            line.clear();
            if !more {
                break;
            }
        }
    }));
    let work = async {
        let mut out = Outcome {
            init: None,
            seen: Vec::new(),
        };
        let mut stdout = BufReader::new(stdout);
        if parse {
            let mut timescale = 0;
            loop {
                match fmp4::next_segment(&mut stdout, &mut timescale).await {
                    Ok(Some(Segment::Init(init))) => {
                        if out.init.is_none() {
                            out.init = Some(fmp4::mime(&init));
                        }
                    }
                    Ok(Some(Segment::Media(f))) => out.seen.push(Seen {
                        at: Instant::now(),
                        decode_ns: f.decode_ns,
                        duration_ns: f.duration_ns,
                        key: f.key,
                        ticks: pid.and_then(cpu_ticks),
                    }),
                    Ok(None) => break,
                    Err(e) => return Err(format!("its output is not fragmented MP4: {e}")),
                }
            }
        } else {
            let mut sink = Vec::new();
            let _ = stdout.read_to_end(&mut sink).await;
        }
        let status = p.child.wait().await.map_err(|e| e.to_string())?;
        Ok((status, out))
    };
    let result = tokio::time::timeout(deadline, work).await;
    proc::reap(&mut p, "av trial").await;
    // Its stderr ends with it.
    let mut errors = errors;
    let _ = tokio::time::timeout(Duration::from_secs(1), &mut errors.0).await;
    let tail = lock(&tail).iter().cloned().collect::<Vec<_>>().join("; ");
    match result {
        Err(_) => Err(format!(
            "the trial did not finish in {} s",
            deadline.as_secs()
        )),
        Ok(Err(e)) => Err(e),
        Ok(Ok((status, out))) if status.success() => Ok(out),
        Ok(Ok((status, _))) => Err(format!(
            "it failed ({}): {}",
            proc::status_text(status),
            if tail.is_empty() {
                "no output on stderr"
            } else {
                &tail
            }
        )),
    }
}

/// Make the sources the trials run on, each once: interlaced, 25 a second, [`LEAD_IN_S`]
/// plus [`MEASURED_S`] long, in `dir`; a source already there is reused. Each source that
/// cannot be made is left out, with why.
async fn sources(
    program: &Path,
    listings: &Listings,
    dir: &Path,
) -> (Vec<Source>, Vec<String>, bool) {
    let mut made = Vec::new();
    let mut missing = Vec::new();
    let mut cannot = 0;
    let length = LEAD_IN_S + MEASURED_S;
    for size in SIZES {
        for codec in CODECS {
            let path = dir.join(format!("{codec}-{}x{}.ts", size.0, size.1));
            if std::fs::metadata(&path).is_ok_and(|m| m.len() > 0) {
                made.push(Source { codec, size, path });
                continue;
            }
            let (encoder, bitrate, extra): (&str, &str, &[&str]) = match (codec, size.1) {
                ("h264", 1080) => ("libx264", "8M", &["-preset", "ultrafast"]),
                ("h264", _) => ("libx264", "3M", &["-preset", "ultrafast"]),
                (_, 1080) => ("mpeg2video", "12M", &[]),
                _ => ("mpeg2video", "5M", &[]),
            };
            if !listings.encoders.contains(encoder)
                || !listings.demuxers.contains("lavfi")
                || !listings.filters.contains("testsrc2")
            {
                cannot += 1;
                missing.push(format!(
                    "{codec} {}x{}: this program cannot make it (it needs {encoder}, lavfi and testsrc2)",
                    size.0, size.1
                ));
                continue;
            }
            let part = dir.join(format!("{codec}-{}x{}.part.ts", size.0, size.1));
            let mut args: Vec<String> = [
                "-nostdin",
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
            ]
            .iter()
            .map(|s| s.to_string())
            .collect();
            args.push(format!(
                "testsrc2=size={}x{}:rate=25:duration={length}",
                size.0, size.1
            ));
            if size.1 == 576 {
                // A broadcast's 576 lines are 16:9 on anamorphic pixels.
                args.extend(["-aspect".into(), "16:9".into()]);
            }
            for a in ["-pix_fmt", "yuv420p", "-c:v", encoder] {
                args.push(a.into());
            }
            args.extend(extra.iter().map(|s| s.to_string()));
            for a in [
                "-flags",
                "+ilme+ildct",
                "-top",
                "1",
                "-g",
                "25",
                "-b:v",
                bitrate,
                "-f",
                "mpegts",
                "-y",
            ] {
                args.push(a.into());
            }
            args.push(part.display().to_string());
            let (exe, args) = niced(program, args);
            let mut p = match proc::spawn(
                &exe,
                &args,
                &[],
                proc::Pipes {
                    stdin: false,
                    stdout: false,
                },
                None,
            ) {
                Ok(p) => p,
                Err(e) => {
                    missing.push(format!("{codec} {}x{}: {e}", size.0, size.1));
                    continue;
                }
            };
            let mut err = p.child.stderr.take().expect("piped");
            let made_it = tokio::time::timeout(MAKE_DEADLINE, async {
                let mut text = String::new();
                let _ = (&mut err).take(16 * 1024).read_to_string(&mut text).await;
                (p.child.wait().await, text)
            })
            .await;
            proc::reap(&mut p, "av trial").await;
            match made_it {
                Ok((Ok(status), _)) if status.success() => match std::fs::rename(&part, &path) {
                    Ok(()) => made.push(Source { codec, size, path }),
                    Err(e) => missing.push(format!("{codec} {}x{}: {e}", size.0, size.1)),
                },
                Ok((_, text)) => missing.push(format!(
                    "{codec} {}x{}: {}",
                    size.0,
                    size.1,
                    text.trim().lines().last().unwrap_or("it failed")
                )),
                Err(_) => missing.push(format!(
                    "{codec} {}x{}: not made in {} s",
                    size.0,
                    size.1,
                    MAKE_DEADLINE.as_secs()
                )),
            }
        }
    }
    // A source this program cannot make stays so; any other could be made next time.
    let transient = missing.len() > cannot;
    (made, missing, transient)
}

/// The row's needs the program does not list, in words; `None` when it lists them all.
fn unlisted(row: &AvRow, listings: &Listings) -> Option<String> {
    let mut lacks = Vec::new();
    for (what, needed, listed) in [
        ("method", &row.needs.hwaccels, &listings.hwaccels),
        ("encoder", &row.needs.encoders, &listings.encoders),
        ("filter", &row.needs.filters, &listings.filters),
    ] {
        lacks.extend(
            needed
                .iter()
                .filter(|n| !listed.contains(*n))
                .map(|n| format!("{what} {n}")),
        );
    }
    (!lacks.is_empty()).then(|| format!("this program lacks {}", lacks.join(", ")))
}

/// The words for a device the node's account may not open: with its group, and when the
/// account is in that group but this process is not
/// ([`DeviceSource::joined_after_start`]), that it must be started again.
fn refused(device: &Device, devices: &dyn DeviceSource) -> String {
    refusal_words(device, devices.joined_after_start(device))
}

/// [`refused`]'s words, `joined` saying the account joined the device's group after this
/// process started.
fn refusal_words(device: &Device, joined: bool) -> String {
    let group = device
        .group
        .as_ref()
        .map(|g| format!("; the device belongs to group {g}"))
        .unwrap_or_default();
    let joined = if joined {
        "; the account is in that group but this process was started before it joined; \
         restart the node's service manager or log in again"
    } else {
        ""
    };
    format!(
        "the node's account may not open {} (permission denied{group}{joined})",
        device.path
    )
}

/// Whether the account `uid` is in the group named `group` by the system's databases
/// (`passwd` and `groups`, the text of `/etc/passwd` and `/etc/group`: listed as a member,
/// or the group is the account's own) while `gids`, the process's own groups, lack it: the
/// account joined the group after the process, or the session or service manager it was
/// started from, began. An account or group the databases do not name is not claimed.
pub fn joined_after_start(group: &str, uid: u32, gids: &[u32], passwd: &str, groups: &str) -> bool {
    fn fields(line: &str) -> Vec<&str> {
        line.split(':').map(str::trim).collect()
    }
    let Some((user, own)) = passwd.lines().map(fields).find_map(|f| {
        (f.len() > 3 && f[2].parse() == Ok(uid))
            .then(|| (f[0].to_owned(), f[3].parse::<u32>().ok()))
    }) else {
        return false;
    };
    let Some((gid, members)) = groups.lines().map(fields).find_map(|f| {
        (f.len() > 3 && f[0] == group).then(|| (f[2].parse::<u32>().ok(), f[3].to_owned()))
    }) else {
        return false;
    };
    let Some(gid) = gid else {
        return false;
    };
    let member = members.split(',').any(|m| m.trim() == user) || own == Some(gid);
    member && !gids.contains(&gid)
}

/// What one run on `source` measured, or why it did not pass: the output is checked to be
/// what the row says ([`plays`]), then measured over the fragments past the lead-in.
fn measured(row: &AvRow, out: &Outcome) -> Result<SourceRecord, String> {
    plays(row, out)?;
    let first = out.seen.first().map(|s| s.decode_ns).unwrap_or_default();
    let lead = (LEAD_IN_S * 1e9) as u64;
    let Some(start) = out.seen.iter().position(|s| s.decode_ns >= first + lead) else {
        return Err(format!(
            "it gave only {} pictures, not past the lead-in",
            out.seen.len()
        ));
    };
    let (a, b) = (&out.seen[start], out.seen.last().expect("one at least"));
    let media = (b.decode_ns + b.duration_ns).saturating_sub(a.decode_ns) as f64 / 1e9;
    if media < MEASURED_S / 2.0 {
        return Err(format!(
            "it gave only {media:.1} s of picture of {MEASURED_S} measured"
        ));
    }
    let wall = b.at.duration_since(a.at).as_secs_f64().max(1e-3);
    let cpu = match (a.ticks, b.ticks) {
        (Some(x), Some(y)) => y.saturating_sub(x) as f64 / USER_HZ / media,
        _ => return Err("its CPU time could not be read".into()),
    };
    Ok(SourceRecord {
        speed: round(media / wall, 1),
        cpu: round(cpu, 3),
    })
}

fn round(x: f64, places: i32) -> f64 {
    let f = 10f64.powi(places);
    (x * f).round() / f
}

/// The output is what the row says: an init first, naming the row's codec for a
/// compressed row, and a key picture among the first [`KEY_WITHIN`].
fn plays(row: &AvRow, out: &Outcome) -> Result<(), String> {
    let Some(mime) = &out.init else {
        return Err("its output has no init segment".into());
    };
    if let AvOutput::Fmp4 { codec } = &row.output {
        let tags: &[&str] = match codec.as_str() {
            "h264" => &["avc1.", "avc3."],
            "vp9" => &["vp09."],
            _ => &[""],
        };
        match mime {
            Some(m) if tags.iter().any(|t| m.contains(&format!("codecs=\"{t}"))) => {}
            Some(m) => return Err(format!("its output is {m}, not the row's {codec}")),
            None => {
                return Err(format!(
                    "its output names no codec a browser plays, not the row's {codec}"
                ));
            }
        }
    }
    if !out.seen.iter().take(KEY_WITHIN).any(|s| s.key) {
        return Err(format!(
            "no key picture among its first {KEY_WITHIN} pictures"
        ));
    }
    Ok(())
}

/// The arguments of the one-picture run that shows a row opens: its own, with
/// `-frames:v 1` before its output, and no thumbnails.
fn one_picture(mut args: Vec<String>) -> Vec<String> {
    let at = args.len().saturating_sub(1);
    args.splice(at..at, ["-frames:v".to_string(), "1".to_string()]);
    args
}

/// A row tried on `device` (`None` on the CPU): it opens, then each source it claims
/// runs and plays. A run past its deadline ends the row's runs (another source would only
/// take as long), as does one that does not open.
async fn try_row(
    program: &Path,
    av: &AvFile,
    row: &AvRow,
    device: Option<&Device>,
    sources: &[Source],
    policy: &AvPolicy,
    devices: &dyn DeviceSource,
) -> PipelineRecord {
    let mut record = PipelineRecord {
        row: row.name.clone(),
        device: device.map(|d| d.path.clone()),
        ok: false,
        reason: None,
        output: Some(output_text(&row.output)),
        sources: BTreeMap::new(),
        proven: row.proven,
        running: 0,
        full_at: None,
    };
    let claims = |codec: &str| row.input.contains_key(codec) || row.input.contains_key("*");
    let mine: Vec<&Source> = sources.iter().filter(|s| claims(s.codec)).collect();
    // Opens: one picture of the smaller source it claims.
    let Some(small) = mine
        .iter()
        .rev()
        .find(|s| s.size != SIZES[0])
        .or(mine.last())
    else {
        record.reason = Some("no test picture of a codec it claims could be made".into());
        return record;
    };
    let path = device.map(|d| d.path.as_str());
    let args = match picture_args(row, small.codec, path, &STEP) {
        Ok(a) => a,
        Err(e) => {
            record.reason = Some(e);
            return record;
        }
    };
    let args = one_picture(args);
    if let Err(e) = device_guard(row, &args, path, policy) {
        record.reason = Some(e);
        return record;
    }
    if let Err(e) = run(program, args, &small.path, RUN_DEADLINE, false).await {
        record.reason = Some(match device {
            Some(d) if e.to_lowercase().contains("permission denied") => refused(d, devices),
            Some(d) => format!("it would not open on {}: {e}", d.path),
            None => format!("it would not run: {e}"),
        });
        return record;
    }
    // Runs and plays, on each source it claims.
    let mut failures = Vec::new();
    for source in mine {
        let sink = match TcpListener::bind("127.0.0.1:0").await {
            Ok(l) => l,
            Err(e) => {
                failures.push(format!("{}: {e}", source.key()));
                continue;
            }
        };
        let address = sink.local_addr().map(|a| a.to_string()).unwrap_or_default();
        let _sink = proc::AbortOnDrop(tokio::spawn(async move {
            while let Ok((mut s, _)) = sink.accept().await {
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 16 * 1024];
                    while matches!(s.read(&mut buf).await, Ok(n) if n > 0) {}
                });
            }
        }));
        let mut args = match picture_args(row, source.codec, path, &STEP) {
            Ok(a) => a,
            Err(e) => {
                failures.push(format!("{}: {e}", source.key()));
                continue;
            }
        };
        args.extend(thumb_args(av, row, &address));
        if let Err(e) = device_guard(row, &args, path, policy) {
            failures.push(format!("{}: {e}", source.key()));
            continue;
        }
        let result = match run(program, args, &source.path, RUN_DEADLINE, true).await {
            Ok(out) => measured(row, &out),
            Err(e) => Err(e),
        };
        match result {
            Ok(m) => {
                record.sources.insert(source.key(), m);
            }
            Err(e) => {
                let hung = e.contains("did not finish");
                failures.push(format!("{}: {e}", source.key()));
                // A row that hangs once is not given another 20 s on each source.
                if hung {
                    break;
                }
            }
        }
    }
    record.ok = CODECS
        .iter()
        .filter_map(|c| record.sources.get(*c))
        .any(|s| s.speed > PASS_SPEED);
    if !record.ok {
        let slow: Vec<String> = CODECS
            .iter()
            .filter_map(|c| record.sources.get(*c).map(|s| (c, s)))
            .map(|(c, s)| {
                format!(
                    "{c}: only {} times real time at 1920x1080 ({PASS_SPEED} needed)",
                    s.speed
                )
            })
            .collect();
        failures.splice(0..0, slow);
    }
    if !failures.is_empty() {
        record.reason = Some(failures.join("; "));
    }
    record
}

/// The order: the policy's `prefer` (rows with a passing record), then the rest by `cpu`
/// on the larger `h264` source, least first. A record on a busy device is left out, or
/// with `busy_ok` placed after every record on a free device; `jpeg` is always there, last
/// when it did not pass.
fn order_of(
    pipelines: &[PipelineRecord],
    devices: &[DeviceRecord],
    policy: &AvPolicy,
) -> Vec<String> {
    let busy = |p: &PipelineRecord| {
        devices
            .iter()
            .any(|d| Some(&d.device) == p.device.as_ref() && d.state == BUSY)
    };
    let passing: Vec<&PipelineRecord> = pipelines
        .iter()
        .filter(|p| p.ok && (policy.busy_ok || !busy(p)))
        .collect();
    let by_cost = |list: &mut Vec<&PipelineRecord>| {
        list.sort_by(|a, b| {
            let (x, y) = (cost(a, CODECS[0]), cost(b, CODECS[0]));
            x.unwrap_or(f64::MAX).total_cmp(&y.unwrap_or(f64::MAX))
        });
    };
    let mut rest: Vec<&PipelineRecord> = passing.iter().copied().filter(|p| !busy(p)).collect();
    by_cost(&mut rest);
    let mut busy_ones: Vec<&PipelineRecord> = passing.iter().copied().filter(|p| busy(p)).collect();
    by_cost(&mut busy_ones);
    let at = rest
        .iter()
        .rposition(|p| p.device.is_some())
        .map_or(0, |i| i + 1);
    rest.splice(at..at, busy_ones);
    let mut order: Vec<String> = Vec::new();
    let mut add = |name: &str| {
        if !order.iter().any(|r| r == name) {
            order.push(name.into());
        }
    };
    for name in &policy.prefer {
        if passing.iter().any(|p| &p.row == name) {
            add(name);
        }
    }
    for p in rest {
        add(&p.row);
    }
    add(DEFAULT_ROW);
    order
}

/// Every row tried on every device it may use, one run at a time: the record.
async fn trial(
    av: &AvFile,
    policy: &AvPolicy,
    devices: Arc<dyn DeviceSource>,
    dir: &Path,
) -> Tried {
    let began = Instant::now();
    let program_name = av
        .programs
        .first()
        .cloned()
        .unwrap_or_else(|| "ffmpeg".into());
    // The devices: listed, then each the node may use opened and its memory read. A
    // reserved one is neither. An NVIDIA card's memory is not read while any NVIDIA card
    // is reserved: `nvidia-smi`, even asked of one card, attaches every one.
    let listed = {
        let devices = devices.clone();
        let policy = policy.clone();
        tokio::task::spawn_blocking(move || {
            let all = devices.devices();
            let held = |d: &Device| policy.reserves(&d.path, d.pci.as_deref(), &d.driver);
            let nvidia_held = all
                .iter()
                .any(|d| d.class() == DeviceClass::Nvidia && held(d));
            all.into_iter()
                .map(|d| {
                    let state = if held(&d) {
                        RESERVED.to_string()
                    } else {
                        let memory = || match d.class() {
                            DeviceClass::Nvidia if nvidia_held => None,
                            _ => devices.memory(&d),
                        };
                        match devices.open(&d) {
                            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                                refused(&d, &*devices)
                            }
                            Err(e) => format!("the node's account may not open {} ({e})", d.path),
                            Ok(()) => match memory() {
                                Some((used, total))
                                    if total > 0
                                        && (total.saturating_sub(used) as f64)
                                            < BUSY_FREE * total as f64 =>
                                {
                                    BUSY.into()
                                }
                                _ => FREE.into(),
                            },
                        }
                    };
                    (d, state)
                })
                .collect::<Vec<_>>()
        })
        .await
        .unwrap_or_default()
    };
    let device_records: Vec<DeviceRecord> = listed
        .iter()
        .map(|(d, state)| DeviceRecord {
            device: d.path.clone(),
            driver: d.driver.clone(),
            state: state.clone(),
        })
        .collect();
    let all: Vec<Device> = listed.iter().map(|(d, _)| d.clone()).collect();
    let state_of = |d: &Device| {
        listed
            .iter()
            .find(|(x, _)| x.path == d.path)
            .map(|(_, s)| s.as_str())
            .unwrap_or_default()
    };
    let blank = |row: &AvRow, device: Option<&Device>, reason: String| PipelineRecord {
        row: row.name.clone(),
        device: device.map(|d| d.path.clone()),
        ok: false,
        reason: Some(reason),
        output: Some(output_text(&row.output)),
        sources: BTreeMap::new(),
        proven: row.proven,
        running: 0,
        full_at: None,
    };
    let found = proc::find_handler(&av.programs);
    let listings = match &found {
        // A listing has 2 s; on a busy host it may miss that once and answer the next time.
        Some(path) => match av_probe::listings(path).await {
            Ok(l) => Ok(l),
            Err(_) => {
                tokio::time::sleep(Duration::from_secs(1)).await;
                av_probe::listings(path).await
            }
        },
        None => Err(format!("{program_name} is not installed")),
    };
    let mut pipelines = Vec::new();
    let program_text;
    let mut sources_s = 0.0;
    let mut keep = true;
    match (found, listings) {
        (Some(program), Ok(listings)) => {
            program_text = listings.version.clone();
            let making = Instant::now();
            let (made, missing, transient) = sources(&program, &listings, dir).await;
            keep &= !transient;
            sources_s = making.elapsed().as_secs_f64();
            for line in &missing {
                eprintln!("zeta: av trial: source {line}");
            }
            for row in &av.pipelines {
                let devices_of_row = match usable(row, None, &all, policy) {
                    Ok(list) => list,
                    Err(reason) => {
                        pipelines.push(blank(row, None, reason));
                        continue;
                    }
                };
                if let Some(reason) = unlisted(row, &listings) {
                    if devices_of_row.is_empty() {
                        pipelines.push(blank(row, None, reason));
                    } else {
                        pipelines.extend(
                            devices_of_row
                                .iter()
                                .map(|d| blank(row, Some(d), reason.clone())),
                        );
                    }
                    continue;
                }
                if devices_of_row.is_empty() {
                    pipelines
                        .push(try_row(&program, av, row, None, &made, policy, &*devices).await);
                    continue;
                }
                for d in devices_of_row {
                    let state = state_of(d);
                    if state == FREE || state == BUSY {
                        pipelines.push(
                            try_row(&program, av, row, Some(d), &made, policy, &*devices).await,
                        );
                    } else {
                        pipelines.push(blank(row, Some(d), state.to_string()));
                    }
                }
            }
        }
        (_, listings) => {
            let reason = listings.err().unwrap_or_default();
            program_text = String::new();
            // A listing that failed (or timed out on a busy host) may answer next time.
            keep = false;
            pipelines.extend(av.pipelines.iter().map(|r| blank(r, None, reason.clone())));
        }
    }
    let order = order_of(&pipelines, &device_records, policy);
    let notes = unmatched(policy, &all);
    for line in &notes {
        devices.say(&format!("zeta: av trial: {line}"));
    }
    eprintln!(
        "zeta: av trial: {} pipelines on {} devices in {:.1} s ({:.1} s making or finding the sources); order {}",
        pipelines.len(),
        device_records.len(),
        began.elapsed().as_secs_f64(),
        sources_s,
        order.join(", ")
    );
    // A run killed at its deadline, or a device the account may not open (the operator
    // may add it to the device's group), may clear: such a record is not kept.
    keep &= device_records
        .iter()
        .all(|d| [FREE, BUSY, RESERVED].contains(&d.state.as_str()));
    keep &= pipelines.iter().all(|p| {
        p.reason
            .as_deref()
            .is_none_or(|r| !r.contains("did not finish") && !r.contains("may not open"))
    });
    Tried {
        record: AvRecord {
            program: program_text,
            probed: Some(rfc3339(SystemTime::now())),
            devices: device_records,
            pipelines,
            order,
            notes,
        },
        devices: all,
        keep,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(row: &str, device: Option<&str>, h264: Option<(f64, f64)>) -> PipelineRecord {
        let mut sources = BTreeMap::new();
        if let Some((speed, cpu)) = h264 {
            sources.insert("h264".to_string(), SourceRecord { speed, cpu });
        }
        PipelineRecord {
            row: row.into(),
            device: device.map(String::from),
            ok: h264.is_some_and(|(s, _)| s > PASS_SPEED),
            reason: None,
            output: None,
            sources,
            proven: true,
            running: 0,
            full_at: None,
        }
    }

    #[test]
    fn a_busy_device_ranks_after_the_free_ones_when_allowed() {
        let devices = vec![
            DeviceRecord {
                device: "/dev/dri/renderD200".into(),
                driver: "amdgpu".into(),
                state: BUSY.into(),
            },
            DeviceRecord {
                device: "/dev/dri/renderD201".into(),
                driver: "i915".into(),
                state: FREE.into(),
            },
        ];
        let pipelines = vec![
            record("vaapi", Some("/dev/dri/renderD200"), Some((16.0, 0.01))),
            record("qsv", Some("/dev/dri/renderD201"), Some((8.0, 0.2))),
            record("x264", None, Some((4.0, 0.3))),
            record("jpeg", None, Some((4.0, 0.25))),
        ];
        let mut policy = AvPolicy::default();
        assert_eq!(
            order_of(&pipelines, &devices, &policy),
            ["qsv", "jpeg", "x264"]
        );
        policy.busy_ok = true;
        assert_eq!(
            order_of(&pipelines, &devices, &policy),
            ["qsv", "vaapi", "jpeg", "x264"]
        );
    }

    struct NoDevices;

    impl DeviceSource for NoDevices {
        fn devices(&self) -> Vec<Device> {
            Vec::new()
        }
        fn memory(&self, _: &Device) -> Option<(u64, u64)> {
            None
        }
        fn open(&self, _: &Device) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_trial_whose_task_panics_is_done_in_words() {
        let t = AvTrials::with_devices(
            Arc::new(zeta_core::modes::av_file::builtin().clone()),
            AvPolicy::default(),
            None,
            Arc::new(NoDevices),
        );
        lock(&t.state).phase = Phase::Running;
        let mut done = t.finished.subscribe();
        let guard = Unfinished(Some(t.clone()));
        // The guard is dropped as a panic unwinds through the trial's task.
        let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            let _guard = guard;
            panic!("a trial that fails half way");
        }));
        assert!(unwound.is_err());
        assert!(done.has_changed().unwrap());
        assert_eq!(*done.borrow_and_update(), 1);
        let r = t.record();
        assert!(r.probed.is_some());
        assert!(!r.pipelines.is_empty());
        for p in &r.pipelines {
            let reason = p.reason.as_deref().unwrap();
            assert!(reason.contains("stopped before it finished"), "{reason}");
        }
        assert!(lock(&t.state).phase == Phase::Done);
        // A run that ends itself leaves nothing to do.
        lock(&t.state).phase = Phase::Running;
        Unfinished(Some(t.clone())).done();
        assert!(lock(&t.state).phase == Phase::Running);
    }

    #[test]
    fn the_last_check_wants_the_placed_device_and_no_other() {
        let av = zeta_core::modes::av_file::builtin();
        let (vaapi, jpeg) = (av.row("vaapi").unwrap(), av.row("jpeg").unwrap());
        let held = AvPolicy {
            reserve: vec!["nvidia".into()],
            ..AvPolicy::default()
        };
        let args = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let amd = "/dev/dri/renderD129";
        let good = args(&["-hwaccel_device", amd, "-c:v", "h264_vaapi", "pipe:1"]);
        assert_eq!(device_guard(vaapi, &good, Some(amd), &held), Ok(()));
        // Placed on no device.
        let e = device_guard(vaapi, &good, None, &held).unwrap_err();
        assert!(e.contains("placed on none") && e.contains("nvidia"), "{e}");
        // Its arguments do not name the device: its program would pick one.
        let bare = args(&["-hwaccel", "vaapi", "-c:v", "h264_vaapi", "pipe:1"]);
        let e = device_guard(vaapi, &bare, Some(amd), &held).unwrap_err();
        assert!(e.contains("do not name /dev/dri/renderD129"), "{e}");
        // They name another device beside it.
        let two = args(&[
            "-hwaccel_device",
            amd,
            "-init_hw_device",
            "vaapi=x:/dev/dri/renderD128",
        ]);
        let e = device_guard(vaapi, &two, Some(amd), &held).unwrap_err();
        assert!(
            e.contains("another device") && e.contains("renderD128"),
            "{e}"
        );
        // A device whose path the placed one starts, or that starts the placed one's: not
        // named, and another device.
        let longer = args(&["-hwaccel_device", "/dev/dri/renderD1290", "pipe:1"]);
        let e = device_guard(vaapi, &longer, Some(amd), &held).unwrap_err();
        assert!(e.contains("another device (/dev/dri/renderD1290"), "{e}");
        let short = "/dev/dri/renderD12";
        let e = device_guard(vaapi, &good, Some(short), &held).unwrap_err();
        assert!(
            e.contains("another device (/dev/dri/renderD129,")
                && e.contains("beside /dev/dri/renderD12,"),
            "{e}"
        );
        // Not even beside the placed one, which would have hidden it in a substring.
        let both = args(&["-hwaccel_device", short, "-vaapi_device", amd]);
        let e = device_guard(vaapi, &both, Some(short), &held).unwrap_err();
        assert!(e.contains("another device (/dev/dri/renderD129,"), "{e}");
        // The device inside a longer argument is named.
        let embedded = args(&["-init_hw_device", "vaapi=va:/dev/dri/renderD129", "pipe:1"]);
        assert_eq!(device_guard(vaapi, &embedded, Some(amd), &held), Ok(()));
        let with_options = args(&["-init_hw_device", "vaapi=va:/dev/dri/renderD129,driver=x"]);
        assert_eq!(device_guard(vaapi, &with_options, Some(amd), &held), Ok(()));
        // A second device after a comma, or after a space, is another device.
        for second in [
            "vaapi=va:/dev/dri/renderD129,vaapi=vb:/dev/dri/renderD128",
            "vaapi=va:/dev/dri/renderD129 /dev/dri/renderD128",
            "/dev/dri/renderD129:/dev/dri/card0",
        ] {
            let e = device_guard(vaapi, &args(&["-x", second]), Some(amd), &held).unwrap_err();
            assert!(e.contains("another device (/dev/dri/"), "{second}: {e}");
            assert!(e.contains("renderD128") || e.contains("card0"), "{e}");
        }
        // Another spelling of a node is not the placed device.
        for spelt in [
            "/dev//dri/renderD129",
            "/dev/dri/../dri/renderD129",
            "/dev/dri/renderD129/",
            "/dev/fd/../dri/renderD128",
            "/dev/fd/",
            "/dev/nullx",
            "/dev/video0",
            "/dev/nvidia0",
        ] {
            let e = device_guard(vaapi, &args(&[amd, "-i", spelt]), Some(amd), &held).unwrap_err();
            assert!(e.contains(&format!("another device ({spelt},")), "{e}");
        }
        // The paths that open no device may be named beside it, alone or inside an argument.
        for plain in [
            "/dev/null",
            "/dev/zero",
            "/dev/stdin",
            "/dev/stdout",
            "/dev/stderr",
            "/dev/fd/0",
            "/dev/fd/17",
            "file:/dev/null",
            "movie=/dev/stdin:f=mpegts",
        ] {
            let with = args(&["-hwaccel_device", amd, "-y", plain]);
            assert_eq!(
                device_guard(vaapi, &with, Some(amd), &held),
                Ok(()),
                "{plain}"
            );
            // But they do not name the placed device.
            let e = device_guard(vaapi, &args(&["-y", plain]), Some(amd), &held).unwrap_err();
            assert!(
                e.contains("do not name /dev/dri/renderD129"),
                "{plain}: {e}"
            );
        }
        // A `/dev/` that no name character comes before is a device path, wherever it is
        // in the argument.
        for before in [
            "/", "/.", "/..", "x+", "!", "#", "&", "?", "%", "~", "x ", "a=b:c.",
        ] {
            let spelt = format!("{before}/dev/dri/renderD128");
            let with = args(&["-hwaccel_device", amd, "-i", &spelt]);
            let e = device_guard(vaapi, &with, Some(amd), &held).unwrap_err();
            assert!(
                e.contains("another device (/dev/dri/renderD128,"),
                "{spelt}: {e}"
            );
        }
        // After a name character, `dev` ends a longer directory name: no device node.
        for plain in [
            "/home/dev/x",
            "/home/dev/av-trial/h264.ts",
            "/var/lib/dev/zeta/av-trial/x.ts",
            "/srv/my-dev/x",
            "/srv/my_dev/x",
        ] {
            let with = args(&["-hwaccel_device", amd, "-i", plain]);
            assert_eq!(
                device_guard(vaapi, &with, Some(amd), &held),
                Ok(()),
                "{plain}"
            );
        }
        // NOT covered, and passed: a link to a device from outside `/dev/`. Its `/dev/`
        // follows a name character, and no argument text could tell it from a directory.
        // The README says so to the operator; this case is here so that nobody takes it
        // for refused.
        let link = args(&[
            "-hwaccel_device",
            amd,
            "-i",
            "/proc/self/root/dev/dri/renderD128",
        ]);
        assert_eq!(device_guard(vaapi, &link, Some(amd), &held), Ok(()));
        // The arguments the built-in vaapi row really runs for a service (decoded on the
        // CPU, the card opened by name for the filters and the encoder): the placed device is
        // their only `/dev/` text.
        let real = "-nostdin -hide_banner -loglevel warning -threads 1 \
            -init_hw_device vaapi=va:/dev/dri/renderD129 -filter_hw_device va -copyts -f mpegts \
            -analyzeduration 200000 -i pipe:0 -map 0:v:0 \
            -vf format=nv12,hwupload,deinterlace_vaapi,scale_vaapi=w=640:h=trunc(ow/dar/2)*2,setsar=1 \
            -fps_mode vfr -c:v h264_vaapi -bf 0 -g 25 -b:v 800000 -avoid_negative_ts disabled \
            -use_editlist 0 -f mp4 -movflags frag_every_frame+empty_moov+default_base_moof+frag_discont \
            pipe:1 -map 0:v:0 -vf fps=2,scale=120:-2,setsar=1 -c:v mjpeg -threads 1 -q:v 7 \
            -f mpjpeg tcp://127.0.0.1:41597";
        let real: Vec<String> = real.split_whitespace().map(String::from).collect();
        // It is the vector the stage runs.
        let built = {
            let av = zeta_core::modes::av_file::builtin();
            let row = av.row("vaapi").unwrap();
            let step = Step {
                width: 640,
                rate: zeta_core::ops::PictureRate::Full,
            };
            let mut args = crate::av_rows::picture_args(row, "h264", Some(amd), &step).unwrap();
            args.extend(crate::av_rows::thumb_args(av, row, "127.0.0.1:41597"));
            args
        };
        assert_eq!(built, real);
        assert_eq!(
            real.iter()
                .flat_map(|a| device_paths(a))
                .collect::<Vec<_>>(),
            [amd]
        );
        assert_eq!(device_guard(vaapi, &real, Some(amd), &held), Ok(()));
        let e = device_guard(vaapi, &real, Some("/dev/dri/renderD128"), &held).unwrap_err();
        assert!(e.contains("another device (/dev/dri/renderD129,"), "{e}");
        // Nothing reserved, or a CPU row: nothing to check.
        assert_eq!(
            device_guard(vaapi, &bare, None, &AvPolicy::default()),
            Ok(())
        );
        assert_eq!(device_guard(jpeg, &bare, None, &held), Ok(()));
    }

    const PASSWD: &str = "root:x:0:0:root:/root:/bin/sh\nsvc:x:1001:1001::/home/svc:/bin/sh\n";
    const GROUPS: &str = "root:x:0:\nvideo:x:44:\nrender:x:110:other,svc\nsvc:x:1001:\n";

    #[test]
    fn an_account_that_joined_a_group_after_the_process_started_is_told_apart() {
        let joined = |group: &str, uid: u32, gids: &[u32]| {
            joined_after_start(group, uid, gids, PASSWD, GROUPS)
        };
        // A member in the group database whose process lacks the group.
        assert!(joined("render", 1001, &[1001]));
        // The process has it: nothing to say.
        assert!(!joined("render", 1001, &[1001, 110]));
        // Not a member: the account must be added, not the process restarted.
        assert!(!joined("video", 1001, &[1001]));
        assert!(!joined("render", 0, &[0]));
        // The account's own group counts as one it is in.
        assert!(joined("svc", 1001, &[]));
        // Unknown to the databases: nothing is claimed.
        assert!(!joined("render", 4242, &[4242]));
        assert!(!joined("nogroup", 1001, &[1001]));
        assert!(!joined_after_start("render", 1001, &[1001], "", ""));
    }

    #[test]
    fn a_refusal_says_the_process_predates_the_group_when_it_does() {
        let device = Device {
            path: "/dev/dri/renderD129".into(),
            driver: "amdgpu".into(),
            pci: None,
            group: Some("render".into()),
        };
        assert_eq!(
            refusal_words(&device, false),
            "the node's account may not open /dev/dri/renderD129 (permission denied; the \
             device belongs to group render)"
        );
        assert_eq!(
            refusal_words(&device, true),
            "the node's account may not open /dev/dri/renderD129 (permission denied; the \
             device belongs to group render; the account is in that group but this process \
             was started before it joined; restart the node's service manager or log in again)"
        );
    }

    #[test]
    fn the_account_is_read_from_the_process() {
        let a = Account::now();
        assert!(a.uid.is_some() && a.gid.is_some(), "{a:?}");
        assert!(a.groups.windows(2).all(|w| w[0] <= w[1]));
    }

    #[test]
    fn the_one_picture_run_stops_before_its_output() {
        let args = one_picture(vec!["-c:v".into(), "mjpeg".into(), "pipe:1".into()]);
        assert_eq!(args, ["-c:v", "mjpeg", "-frames:v", "1", "pipe:1"]);
    }

    #[test]
    fn the_time_is_written_to_the_second() {
        let t = UNIX_EPOCH + Duration::from_millis(1_764_300_600_500);
        assert_eq!(rfc3339(t), "2025-11-28T03:30:00Z");
    }

    #[test]
    fn the_cpu_time_is_read_past_the_name() {
        let me = std::process::id();
        assert!(cpu_ticks(me).is_some());
    }
}
