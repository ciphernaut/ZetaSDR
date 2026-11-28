//! The decoder's file, `handlers/ffmpeg.json` (`"kind": "av"`): the program the
//! `av_decode` stage runs, its sound's and thumbnail's arguments, and its **picture
//! pipelines**, one row each (spec 5.4). A row says what it needs (a device class and the
//! program's hardware methods, encoders and filters), its output, and its arguments with
//! placeholders: `input` by source codec (`"*"` for any), placed before the transport's
//! `-i`, and `picture` after it.
//!
//! The file is embedded, and an operator's `av` file in `--handlers-dir` adds rows or
//! replaces the rows of the same name, and gives the program, `sound` and `thumb` where it
//! names them ([`AvFile::merge`]). The registry tells an `av` file from a handler file by
//! its `"kind": "av"`; one that does not parse is listed broken with its reason and changes
//! nothing.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::sync::LazyLock;

use serde::{Deserialize, Serialize};

/// The embedded file: `(file, contents)`.
pub const EMBEDDED: (&str, &str) = (
    "handlers/ffmpeg.json",
    include_str!("../../../../handlers/ffmpeg.json"),
);

/// The row a service's picture runs when it names none: on the CPU, so every host with the
/// program has it.
pub const DEFAULT_ROW: &str = "jpeg";

/// The placeholders of a row's `input` and `picture`.
pub const ROW_PLACEHOLDERS: [&str; 6] = [
    "device",
    "width",
    "select",
    "skip",
    "bitrate",
    "key_interval",
];
/// The placeholder of the file's `sound`: the loopback address its output is read from.
pub const SOUND_PLACEHOLDERS: [&str; 1] = ["sound_address"];
/// The placeholder of the file's `thumb`: the loopback address its output is read from.
pub const THUMB_PLACEHOLDERS: [&str; 1] = ["thumb_address"];
/// The placeholders that stand for none or several arguments: each is a whole argument.
const LIST_PLACEHOLDERS: [&str; 1] = ["skip"];
/// The placeholders that stand for text that may be empty: each is part of an argument,
/// never a whole one, which would be an empty argument.
const PART_PLACEHOLDERS: [&str; 1] = ["select"];

/// The `kind` of an `av` file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AvKind {
    Av,
}

/// An `av` file: the embedded one, an operator's, or the two merged.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AvFile {
    /// `^[a-z0-9][a-z0-9_-]*$`.
    pub id: String,
    pub name: String,
    pub kind: AvKind,
    /// Names tried on `PATH` in order (or an absolute path), the first found used; empty
    /// in an operator's file keeps the embedded file's.
    #[serde(default)]
    pub programs: Vec<String>,
    /// The sound program's arguments after its stream is chosen (`-map 0:i:<pid>`), ending
    /// in its output, which names `$sound_address`; empty keeps the embedded file's.
    #[serde(default)]
    pub sound: Vec<String>,
    /// The thumbnail output's arguments, naming `$thumb_address`; empty keeps the embedded
    /// file's.
    #[serde(default)]
    pub thumb: Vec<String>,
    pub pipelines: Vec<AvRow>,
}

/// One picture pipeline.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AvRow {
    /// `^[a-z0-9][a-z0-9_-]*$`, unique in its file.
    pub name: String,
    pub device: DeviceClass,
    #[serde(default)]
    pub needs: AvNeeds,
    pub output: AvOutput,
    /// Arguments before the transport's `-i`, by source codec (`h264`, `mpeg2video`), `"*"`
    /// for any other.
    pub input: BTreeMap<String, Vec<String>>,
    /// Arguments after the transport's `-i`: the stream, filters, encoder and output.
    pub picture: Vec<String>,
    /// The row's own thumbnail output, naming `$thumb_address`, in place of the file's
    /// `thumb`: for a row whose decoded pictures are not in the CPU's memory (a device's
    /// frames, which the file's CPU filters cannot take). Empty takes the file's.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub thumb: Vec<String>,
    /// `false` for a row written from the program's documentation, not yet run on a host.
    pub proven: bool,
    /// Why its arguments are as they are, for people.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
}

/// The device a row opens.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeviceClass {
    /// None: the CPU.
    None,
    /// A DRM render node (`/dev/dri/renderD*`).
    DrmRender,
    /// An NVIDIA device.
    Nvidia,
}

/// What of the program's own listings a row uses.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AvNeeds {
    #[serde(default)]
    pub hwaccels: Vec<String>,
    #[serde(default)]
    pub encoders: Vec<String>,
    #[serde(default)]
    pub filters: Vec<String>,
}

/// A row's output: `"jpeg"`, or `{"fmp4": "<codec>"}`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "OutputText", into = "OutputText")]
pub enum AvOutput {
    Jpeg,
    Fmp4 { codec: String },
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum OutputText {
    Jpeg,
    Fmp4(String),
}

impl From<OutputText> for AvOutput {
    fn from(o: OutputText) -> Self {
        match o {
            OutputText::Jpeg => AvOutput::Jpeg,
            OutputText::Fmp4(codec) => AvOutput::Fmp4 { codec },
        }
    }
}

impl From<AvOutput> for OutputText {
    fn from(o: AvOutput) -> Self {
        match o {
            AvOutput::Jpeg => OutputText::Jpeg,
            AvOutput::Fmp4 { codec } => OutputText::Fmp4(codec),
        }
    }
}

static BUILTIN: LazyLock<AvFile> =
    LazyLock::new(|| parse_av_file(EMBEDDED.1).expect("the embedded handlers/ffmpeg.json parses"));

/// The embedded file.
pub fn builtin() -> &'static AvFile {
    &BUILTIN
}

impl Default for AvFile {
    /// The embedded file.
    fn default() -> Self {
        builtin().clone()
    }
}

impl AvFile {
    /// The row named `name`.
    pub fn row(&self, name: &str) -> Option<&AvRow> {
        self.pipelines.iter().find(|r| r.name == name)
    }

    /// The rows' names, in order.
    pub fn row_names(&self) -> Vec<String> {
        self.pipelines.iter().map(|r| r.name.clone()).collect()
    }

    /// `other`'s rows over these: each replaces the row of its name, or is added after
    /// them. Its `programs`, `sound` and `thumb` replace these where it names them.
    pub fn merge(&mut self, other: AvFile) {
        for row in other.pipelines {
            match self.pipelines.iter_mut().find(|r| r.name == row.name) {
                Some(r) => *r = row,
                None => self.pipelines.push(row),
            }
        }
        for (mine, theirs) in [
            (&mut self.programs, other.programs),
            (&mut self.sound, other.sound),
            (&mut self.thumb, other.thumb),
        ] {
            if !theirs.is_empty() {
                *mine = theirs;
            }
        }
    }
}

/// Whether `text` is an `av` file: JSON whose `kind` is `av`.
pub fn is_av_file(text: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(text).is_ok_and(|v| v["kind"] == "av")
}

/// Parse and check an `av` file: an id and row names of `^[a-z0-9][a-z0-9_-]*$`, no
/// two rows of one name, a row serving some codec, only each place's own placeholders
/// ([`ROW_PLACEHOLDERS`], [`SOUND_PLACEHOLDERS`], [`THUMB_PLACEHOLDERS`]; a `$` name with
/// capitals or digits is one of none), `$skip` a whole argument and `$select` part of
/// one, `$device` only in a row that opens a device, the row named [`DEFAULT_ROW`] giving
/// `jpeg` (it is the floor every host has, so an operator's row of that name cannot take
/// it away), and `sound`, `thumb` and a row's `thumb`, when given, naming their address.
pub fn parse_av_file(text: &str) -> Result<AvFile, String> {
    let file: AvFile = serde_json::from_str(text).map_err(|e| e.to_string())?;
    if !is_id(&file.id) {
        return Err(format!("id: {:?} is not ^[a-z0-9][a-z0-9_-]*$", file.id));
    }
    for (at, args, allowed) in [
        ("sound", &file.sound, &SOUND_PLACEHOLDERS),
        ("thumb", &file.thumb, &THUMB_PLACEHOLDERS),
    ] {
        check_address(at, args, allowed)?;
        // They run under no device class: no reservation could judge them.
        if let Some(found) = hardware_arg(args) {
            return Err(format!(
                "{at}: its arguments use a device ({found}); the file's {at} runs on the CPU"
            ));
        }
    }
    let mut names = BTreeSet::new();
    for row in &file.pipelines {
        let at = format!("row {}", row.name);
        if !is_id(&row.name) {
            return Err(format!("{at}: the name is not ^[a-z0-9][a-z0-9_-]*$"));
        }
        if !names.insert(&row.name) {
            return Err(format!("{at}: a second row of that name"));
        }
        if row.input.is_empty() {
            return Err(format!("{at}: input: no codec, not even \"*\""));
        }
        for (codec, args) in &row.input {
            check_args(&format!("{at}: input {codec}"), args, &ROW_PLACEHOLDERS)?;
        }
        check_args(&format!("{at}: picture"), &row.picture, &ROW_PLACEHOLDERS)?;
        check_address(&format!("{at}: thumb"), &row.thumb, &THUMB_PLACEHOLDERS)?;
        let uses_device = row
            .input
            .values()
            .chain([&row.picture])
            .flatten()
            .any(|a| scan(a).iter().any(|(_, n)| *n == "device"));
        if row.device == DeviceClass::None && uses_device {
            return Err(format!("{at}: $device in a row of device none"));
        }
        if row.device == DeviceClass::None {
            let mut vectors = row.input.values().chain([&row.picture, &row.thumb]);
            if let Some(found) = vectors.find_map(|args| hardware_arg(args)) {
                return Err(format!(
                    "{at}: device none, but its arguments use a device ({found}): declare its \
                     device class (drm_render or nvidia), so the operator's reservations apply"
                ));
            }
        }
        if row.name == DEFAULT_ROW && row.output != AvOutput::Jpeg {
            return Err(format!(
                "{at}: the {DEFAULT_ROW} row gives jpeg, the pictures every host can make; \
                 name a row of another output otherwise"
            ));
        }
        if let AvOutput::Fmp4 { codec } = &row.output
            && codec.is_empty()
        {
            return Err(format!("{at}: output: fmp4 names no codec"));
        }
    }
    Ok(file)
}

/// Argument text that uses a video device ([`hardware_arg`]), as families: the program's
/// device options, the name parts of its device codecs, and the name parts of its device
/// filters. A place that declares no device class may hold none of it, because nothing
/// could then hold its program to the operator's reservations. Argument text, not a table
/// of makes or models: a row that opens a device by arguments not listed here is the
/// operator's own doing. `handlers/README.md` names the same families.
pub const HARDWARE_ARGS: [&str; 28] = [
    // Options. `-hwaccel` also covers `-hwaccel_device`, `-hwaccel_output_format` and
    // `-hwaccel_flags`; alone it lets the program pick a device (`-hwaccel none` is the
    // one harmless form, see `hardware_arg`).
    "-hwaccel",
    // Opens the device it names, or the default one of its kind.
    "-init_hw_device",
    // Chooses the device the filters run on.
    "-filter_hw_device",
    // Short forms of `-init_hw_device` for one kind of device.
    "-vaapi_device",
    "-qsv_device",
    // Codecs. VAAPI's encoders run on a render node.
    "_vaapi",
    // NVIDIA's encoders open a card themselves, with no device option.
    "_nvenc",
    // NVIDIA's decoders (`h264_cuvid`, `mpeg2_cuvid`, ...) open a card the same way.
    "_cuvid",
    // Intel's codecs and filters open a session on a device themselves.
    "_qsv",
    // AMD's encoders open their own device.
    "_amf",
    // The kernel's codec devices (`/dev/video*`), found and opened by the codec.
    "_v4l2m2m",
    // Codecs of other hosts' hardware, each opening its device unasked.
    "_omx",
    "_mmal",
    "_rkmpp",
    "_videotoolbox",
    "_mediacodec",
    "_mf",
    // Filters. `hwupload_cuda` opens an NVIDIA card itself; the other `_cuda` filters and
    // the `_npp` ones run on one.
    "_cuda",
    "_npp",
    // They run on a device's frames.
    "_vulkan",
    "_opencl",
    "_vdpau",
    // It opens a Vulkan device of its own when given none.
    "libplacebo",
    // They move frames to, between and from devices.
    "hwupload",
    "hwmap",
    "hwdownload",
    // They read a display from a card: its planes from a card node, or (on another host's
    // system) its desktop through the card.
    "kmsgrab",
    "ddagrab",
];

/// The first of `args` (one argument vector) holding [`HARDWARE_ARGS`] text, for a place
/// that declares no device (a row of device `none`, the file's `sound` and `thumb`).
/// `-hwaccel none` (and its per-stream forms, `-hwaccel:v none`) asks for no device and is
/// passed; `-hwaccel auto` opens whichever device the program finds, and is not.
fn hardware_arg(args: &[String]) -> Option<&String> {
    args.iter().enumerate().find_map(|(i, a)| {
        let off = (a == "-hwaccel" || a.starts_with("-hwaccel:"))
            && args.get(i + 1).is_some_and(|v| v == "none");
        (!off && HARDWARE_ARGS.iter().any(|h| a.contains(h))).then_some(a)
    })
}

/// `args` name only the placeholders of `allowed` ([`check_args`]) and, when given, the
/// first of them: the address their output is read from.
fn check_address(at: &str, args: &[String], allowed: &[&str]) -> Result<(), String> {
    check_args(at, args, allowed)?;
    if !args.is_empty() && !args.iter().any(|a| !scan(a).is_empty()) {
        return Err(format!(
            "{at}: no ${}, the address its output is read from",
            allowed[0]
        ));
    }
    Ok(())
}

fn is_id(s: &str) -> bool {
    let mut chars = s.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

/// The placeholders of `arg`: each `$name` (`name` of ASCII letters, digits and `_`) and
/// its byte range. Only lower-case names are placeholders a place takes, so `$Width` is
/// found here to be refused as unknown, never passed on as it is.
fn scan(arg: &str) -> Vec<(Range<usize>, &str)> {
    let bytes = arg.as_bytes();
    let mut found = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'$' {
            i += 1;
            continue;
        }
        let end = bytes[i + 1..]
            .iter()
            .position(|b| !(b.is_ascii_alphanumeric() || *b == b'_'))
            .map_or(bytes.len(), |n| i + 1 + n);
        if end > i + 1 {
            found.push((i..end, &arg[i + 1..end]));
        }
        i = end.max(i + 1);
    }
    found
}

/// `args` name only placeholders of `allowed`, and each list placeholder as a whole
/// argument; else `<at>: ...` naming the placeholder.
fn check_args(at: &str, args: &[String], allowed: &[&str]) -> Result<(), String> {
    for arg in args {
        for (range, name) in scan(arg) {
            if !allowed.contains(&name) {
                let known: Vec<_> = allowed.iter().map(|p| format!("${p}")).collect();
                return Err(format!(
                    "{at}: unknown placeholder ${name} (known here: {})",
                    known.join(", ")
                ));
            }
            if LIST_PLACEHOLDERS.contains(&name) && range.len() != arg.len() {
                return Err(format!(
                    "{at}: ${name} stands for none or two arguments, so it is a whole argument"
                ));
            }
            if PART_PLACEHOLDERS.contains(&name) && range.len() == arg.len() {
                return Err(format!(
                    "{at}: ${name} may stand for nothing, so it is part of an argument \
                     (a filter's), never one of its own"
                ));
            }
        }
    }
    Ok(())
}

/// What a placeholder stands for: text in its argument, or arguments of their own (a
/// whole argument's only).
pub enum Fill {
    Text(String),
    Args(Vec<String>),
}

/// `args` with each placeholder replaced by what `fill` gives for its name; `fill`'s error,
/// or one for arguments in place of part of an argument.
pub fn expand(
    args: &[String],
    mut fill: impl FnMut(&str) -> Result<Fill, String>,
) -> Result<Vec<String>, String> {
    let mut out = Vec::with_capacity(args.len());
    for arg in args {
        let found = scan(arg);
        if let [(range, name)] = found.as_slice()
            && range.len() == arg.len()
        {
            match fill(name)? {
                Fill::Text(t) => out.push(t),
                Fill::Args(a) => out.extend(a),
            }
            continue;
        }
        let mut text = String::new();
        let mut last = 0;
        for (range, name) in found {
            text.push_str(&arg[last..range.start]);
            match fill(name)? {
                Fill::Text(t) => text.push_str(&t),
                Fill::Args(_) => return Err(format!("${name} is a whole argument")),
            }
            last = range.end;
        }
        text.push_str(&arg[last..]);
        out.push(text);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modes::{ModeRegistry, ModeState};
    use crate::stage::StageRegistry;

    /// An operator's `av` file with `pipelines` as given.
    fn operator_file(pipelines: serde_json::Value) -> String {
        serde_json::json!({
            "id": "mine", "name": "Mine", "kind": "av", "pipelines": pipelines
        })
        .to_string()
    }

    fn row(name: &str, picture: &[&str]) -> serde_json::Value {
        serde_json::json!({
            "name": name, "device": "none", "output": {"fmp4": "h264"},
            "input": {"*": []}, "picture": picture, "proven": false
        })
    }

    fn load(files: &[(&str, &str)]) -> (tempfile::TempDir, ModeRegistry) {
        let d = tempfile::tempdir().unwrap();
        for (name, text) in files {
            std::fs::write(d.path().join(name), text).unwrap();
        }
        let reg = ModeRegistry::load_with(&StageRegistry::new(), None, Some(d.path()));
        (d, reg)
    }

    fn names(av: &AvFile) -> Vec<&str> {
        av.pipelines.iter().map(|r| r.name.as_str()).collect()
    }

    #[test]
    fn the_built_in_file_parses_and_has_the_jpeg_row() {
        let file = parse_av_file(EMBEDDED.1).unwrap();
        assert_eq!((file.id.as_str(), file.kind), ("ffmpeg", AvKind::Av));
        assert_eq!(file.programs, ["ffmpeg"]);
        assert_eq!(file.sound.last().unwrap(), "tcp://$sound_address");
        assert_eq!(file.thumb.last().unwrap(), "tcp://$thumb_address");
        let jpeg = file.row(DEFAULT_ROW).expect("the jpeg row");
        assert_eq!(
            (&jpeg.device, &jpeg.output, jpeg.proven),
            (&DeviceClass::None, &AvOutput::Jpeg, true)
        );
        assert_eq!(jpeg.input["*"], ["$skip"]);
        // The registry holds it, and lists the embedded file beside the handler files.
        let (_d, reg) = load(&[]);
        assert_eq!(reg.av(), &file);
        let listed = reg
            .handler_files()
            .iter()
            .find(|f| f.file == EMBEDDED.0)
            .expect("the embedded av file is listed");
        assert_eq!(
            (listed.id.as_str(), listed.state, &listed.reason),
            ("ffmpeg", ModeState::Ready, &None)
        );
        assert!(listed.handler.is_none());
        // A registry built by hand has the built-in rows too.
        assert_eq!(ModeRegistry::default().av(), &file);
    }

    #[test]
    fn an_operators_row_replaces_one_by_name_and_adds_another() {
        let mut jpeg = row("jpeg", &["-map", "0:v:0", "-c:v", "mjpeg", "pipe:1"]);
        jpeg["output"] = "jpeg".into();
        let mine = operator_file(serde_json::json!([
            jpeg,
            row(
                "h264_mine",
                &["-c:v", "libx264", "-b:v", "$bitrate", "pipe:1"]
            ),
        ]));
        let (_d, reg) = load(&[("mine.json", &mine)]);
        let av = reg.av();
        assert_eq!(
            names(av),
            ["jpeg", "x264", "vp9", "vaapi", "nvenc", "qsv", "h264_mine"]
        );
        assert_eq!(
            av.row("jpeg").unwrap().picture,
            ["-map", "0:v:0", "-c:v", "mjpeg", "pipe:1"]
        );
        // What the operator's file leaves out is the built-in file's.
        let builtin = parse_av_file(EMBEDDED.1).unwrap();
        assert_eq!(
            (&av.programs, &av.sound, &av.thumb),
            (&builtin.programs, &builtin.sound, &builtin.thumb)
        );
        let f = reg.handler_files().iter().find(|f| f.id == "mine").unwrap();
        assert_eq!((f.state, &f.reason), (ModeState::Ready, &None));
        // A handler file is not taken for an av file, nor an av file for one.
        let onair = reg
            .handler_files()
            .iter()
            .find(|f| f.id == "onair")
            .unwrap();
        assert_eq!(onair.state, ModeState::Ready, "{:?}", onair.reason);
        assert!(
            reg.startup_lines()
                .iter()
                .all(|l| !l.starts_with("zeta: handler mine")),
            "{:?}",
            reg.startup_lines()
        );
    }

    #[test]
    fn a_malformed_operators_file_leaves_the_built_in_rows() {
        let mut bad = row("x264", &["pipe:1"]);
        bad["output"] = "png".into();
        let (_d, reg) = load(&[
            ("bad.json", &operator_file(serde_json::json!([bad]))),
            ("worse.json", r#"{"kind": "av", "id": "worse""#),
        ]);
        assert_eq!(reg.av(), &parse_av_file(EMBEDDED.1).unwrap());
        let bad = reg.handler_files().iter().find(|f| f.id == "mine").unwrap();
        assert_eq!(bad.state, ModeState::Broken);
        assert!(bad.file.ends_with("bad.json"), "{}", bad.file);
        let reason = bad.reason.as_deref().unwrap();
        assert!(reason.contains("png"), "{reason}");
        assert!(
            reg.startup_lines()
                .iter()
                .any(|l| l.starts_with("zeta: handler mine (") && l.contains("png")),
            "{:?}",
            reg.startup_lines()
        );
        // JSON that does not parse is listed as a broken handler file by its name.
        let worse = reg
            .handler_files()
            .iter()
            .find(|f| f.id == "worse")
            .unwrap();
        assert_eq!(worse.state, ModeState::Broken);
    }

    #[test]
    fn an_unknown_placeholder_is_refused_by_name() {
        let text = operator_file(serde_json::json!([row(
            "x264",
            &["-c:v", "libx264", "-r", "$rate", "pipe:1"]
        )]));
        let e = parse_av_file(&text).unwrap_err();
        assert!(e.contains("x264") && e.contains("$rate"), "{e}");
        // The sound's arguments take only its address.
        let mut file: serde_json::Value = serde_json::from_str(EMBEDDED.1).unwrap();
        file["sound"] = serde_json::json!(["-ar", "$width", "tcp://$sound_address"]);
        let e = parse_av_file(&file.to_string()).unwrap_err();
        assert!(e.contains("sound") && e.contains("$width"), "{e}");
        // `$skip` is a whole argument, since it is none or two.
        let text = operator_file(serde_json::json!([row("x", &["-x$skip"])]));
        let e = parse_av_file(&text).unwrap_err();
        assert!(e.contains("row x") && e.contains("$skip"), "{e}");
    }

    #[test]
    fn a_select_alone_is_refused_since_it_may_be_empty() {
        let text = operator_file(serde_json::json!([row("x", &["-vf", "$select", "pipe:1"])]));
        let e = parse_av_file(&text).unwrap_err();
        assert!(e.contains("row x") && e.contains("$select"), "{e}");
        // As part of a filter it is taken.
        let text = operator_file(serde_json::json!([row(
            "x",
            &["-vf", "scale=$width:-2$select", "pipe:1"]
        )]));
        parse_av_file(&text).unwrap();
    }

    #[test]
    fn a_placeholder_with_capitals_or_digits_is_unknown() {
        for arg in ["scale=$Width:-2", "$WIDTH", "-g $key_interval2", "$1"] {
            let text = operator_file(serde_json::json!([row("x", &[arg, "pipe:1"])]));
            let e = parse_av_file(&text).unwrap_err();
            assert!(e.contains("unknown placeholder"), "{arg}: {e}");
        }
        // A `$` that starts no name is no placeholder.
        let text = operator_file(serde_json::json!([row(
            "x",
            &["-metadata", "price=$", "pipe:1"]
        )]));
        parse_av_file(&text).unwrap();
    }

    #[test]
    fn the_jpeg_row_must_give_jpeg() {
        // An operator's `jpeg` row of another output would take the floor away.
        let text = operator_file(serde_json::json!([row(
            "jpeg",
            &["-c:v", "libx264", "pipe:1"]
        )]));
        let e = parse_av_file(&text).unwrap_err();
        assert!(e.contains("row jpeg") && e.contains("gives jpeg"), "{e}");
        // Loaded, it is listed broken and the built-in rows stay.
        let (_d, reg) = load(&[("mine.json", &text)]);
        assert_eq!(reg.av().row("jpeg").unwrap().output, AvOutput::Jpeg);
        let mine = reg.handler_files().iter().find(|f| f.id == "mine").unwrap();
        assert_eq!(mine.state, ModeState::Broken);
    }

    #[test]
    fn the_built_in_compressed_rows_are_there() {
        let av = builtin();
        assert_eq!(
            av.row_names(),
            ["jpeg", "x264", "vp9", "vaapi", "nvenc", "qsv"]
        );
        for (name, codec, device, proven) in [
            ("x264", "h264", DeviceClass::None, true),
            ("vp9", "vp9", DeviceClass::None, true),
            ("vaapi", "h264", DeviceClass::DrmRender, true),
            ("nvenc", "h264", DeviceClass::Nvidia, false),
            ("qsv", "h264", DeviceClass::DrmRender, false),
        ] {
            let row = av.row(name).unwrap();
            assert_eq!(
                row.output,
                AvOutput::Fmp4 {
                    codec: codec.into()
                }
            );
            assert_eq!((row.device, row.proven), (device, proven), "{name}");
            // A row written from the documentation says what to check.
            assert!(proven || row.notes.is_some(), "{name}");
        }
        // The vaapi row decodes on the CPU (no -hwaccel, so the card never sees a damaged
        // broadcast), names its card for the filters, and takes the file's thumb from the
        // CPU's frames, as the CPU rows do.
        let vaapi = av.row("vaapi").unwrap();
        for input in vaapi.input.values() {
            assert!(
                input.iter().all(|a| !a.starts_with("-hwaccel")),
                "{input:?}"
            );
            assert!(
                input
                    .windows(2)
                    .any(|w| w == ["-init_hw_device", "vaapi=va:$device"])
            );
        }
        assert!(
            vaapi
                .picture
                .iter()
                .any(|a| a.starts_with("format=nv12,hwupload,"))
        );
        assert!(vaapi.thumb.is_empty());
        assert!(av.row("x264").unwrap().thumb.is_empty());
    }

    #[test]
    fn a_row_of_device_none_that_uses_a_device_is_refused() {
        for (place, arg) in [
            ("input", "-hwaccel"),
            ("input", "-hwaccel:v"),
            ("input", "-init_hw_device"),
            ("input", "-filter_hw_device"),
            ("input", "-vaapi_device"),
            ("input", "-qsv_device"),
            ("codec", "h264_cuvid"),
            ("codec", "mpeg2_cuvid"),
            ("codec", "hevc_cuvid"),
            ("codec", "h264_qsv"),
            ("codec", "h264_v4l2m2m"),
            ("codec", "h264_mmal"),
            ("codec", "h264_rkmpp"),
            ("codec", "h264_mediacodec"),
            ("encoder", "h264_vaapi"),
            ("encoder", "h264_nvenc"),
            ("encoder", "h264_qsv"),
            ("encoder", "h264_amf"),
            ("encoder", "h264_v4l2m2m"),
            ("encoder", "h264_omx"),
            ("encoder", "h264_videotoolbox"),
            ("encoder", "h264_mf"),
            ("picture", "scale_vaapi=w=640:h=-2"),
            ("picture", "hwupload_cuda,scale_cuda=640:-2"),
            ("picture", "scale_npp=640:-2"),
            ("picture", "hwupload,scale_vulkan=640:-2"),
            ("picture", "hwupload,unsharp_opencl"),
            ("picture", "format=nv12,hwmap"),
            ("picture", "hwdownload,format=nv12"),
            ("picture", "libplacebo=w=640:h=-2"),
            ("picture", "vpp_qsv=w=640"),
            ("picture", "deinterlace_vdpau"),
            ("grab", "kmsgrab"),
            ("picture", "ddagrab=0,hwdownload"),
            ("thumb", "-hwaccel_output_format"),
        ] {
            let mut r = row("x", &["-c:v", "libx264", "pipe:1"]);
            match place {
                "input" => r["input"]["*"] = serde_json::json!([arg, "vaapi"]),
                "codec" => r["input"]["*"] = serde_json::json!(["-c:v", arg]),
                "grab" => r["input"]["*"] = serde_json::json!(["-f", arg]),
                "encoder" => r["picture"] = serde_json::json!(["-c:v", arg, "pipe:1"]),
                "picture" => r["picture"] = serde_json::json!(["-vf", arg, "pipe:1"]),
                _ => r["thumb"] = serde_json::json!([arg, "vaapi", "tcp://$thumb_address"]),
            }
            let e = parse_av_file(&operator_file(serde_json::json!([r]))).unwrap_err();
            assert!(
                e.contains("row x") && e.contains("declare its device class") && e.contains(arg),
                "{arg}: {e}"
            );
        }
        // Every family of the list is refused by its own text, in an input and in a picture.
        for family in HARDWARE_ARGS {
            let mut r = row("x", &["-c:v", "libx264", "pipe:1"]);
            r["input"]["*"] = serde_json::json!([format!("a{family}"), "b"]);
            let e = parse_av_file(&operator_file(serde_json::json!([r]))).unwrap_err();
            assert!(e.contains("declare its device class"), "{family}: {e}");
            let mut r = row("x", &["-vf", &format!("a{family}=1"), "pipe:1"]);
            let e = parse_av_file(&operator_file(serde_json::json!([r.clone()]))).unwrap_err();
            assert!(e.contains("declare its device class"), "{family}: {e}");
            // The same text in a row that declares its device is taken.
            r["device"] = "nvidia".into();
            parse_av_file(&operator_file(serde_json::json!([r])))
                .unwrap_or_else(|e| panic!("{family}: {e}"));
        }
        // Asking for no device is not using one; `auto` picks whichever it finds.
        for flag in ["-hwaccel", "-hwaccel:v", "-hwaccel:v:0"] {
            let mut r = row("x", &["-c:v", "libx264", "pipe:1"]);
            r["input"]["*"] = serde_json::json!([flag, "none"]);
            r["thumb"] = serde_json::json!([flag, "none", "tcp://$thumb_address"]);
            parse_av_file(&operator_file(serde_json::json!([r.clone()])))
                .unwrap_or_else(|e| panic!("{flag} none: {e}"));
            for value in ["auto", "vaapi", "cuda", "none,"] {
                r["input"]["*"] = serde_json::json!([flag, value]);
                let e = parse_av_file(&operator_file(serde_json::json!([r.clone()]))).unwrap_err();
                assert!(
                    e.contains("declare its device class"),
                    "{flag} {value}: {e}"
                );
            }
            // Last, with no value after it: refused.
            r["input"]["*"] = serde_json::json!(["-an", flag]);
            parse_av_file(&operator_file(serde_json::json!([r]))).unwrap_err();
        }
        // `none` after another device option is that option's value, not a pass.
        let mut r = row("x", &["-c:v", "libx264", "pipe:1"]);
        r["input"]["*"] = serde_json::json!(["-hwaccel_device", "none"]);
        parse_av_file(&operator_file(serde_json::json!([r]))).unwrap_err();
        // The same arguments in a row that declares its device are taken.
        let mut r = row("x", &["-c:v", "h264_vaapi", "pipe:1"]);
        r["device"] = "drm_render".into();
        r["input"]["*"] = serde_json::json!(["-hwaccel", "vaapi", "-hwaccel_device", "$device"]);
        parse_av_file(&operator_file(serde_json::json!([r]))).unwrap();
        // So is a decoder that opens a card unasked, on the class the reservations judge.
        let mut r = row(
            "x",
            &["-vf", "scale_cuda=640:-2", "-c:v", "h264_nvenc", "pipe:1"],
        );
        r["device"] = "nvidia".into();
        r["input"]["*"] = serde_json::json!(["-c:v", "h264_cuvid"]);
        r["input"]["mpeg2video"] = serde_json::json!(["-c:v", "mpeg2_cuvid"]);
        parse_av_file(&operator_file(serde_json::json!([r]))).unwrap();
        // The built-in file loads: its device rows use the list, its CPU rows none of it.
        let built_in = parse_av_file(EMBEDDED.1).unwrap();
        assert!(hardware_arg(&built_in.sound).is_none() && hardware_arg(&built_in.thumb).is_none());
        for r in &built_in.pipelines {
            let uses = r
                .input
                .values()
                .chain([&r.picture, &r.thumb])
                .any(|args| hardware_arg(args).is_some());
            assert_eq!(uses, r.device != DeviceClass::None, "row {}", r.name);
        }
        // The file's thumb runs on the CPU.
        let mut file: serde_json::Value = serde_json::from_str(EMBEDDED.1).unwrap();
        file["thumb"] = serde_json::json!(["-vf", "scale_vaapi=w=120", "tcp://$thumb_address"]);
        let e = parse_av_file(&file.to_string()).unwrap_err();
        assert!(e.contains("thumb") && e.contains("runs on the CPU"), "{e}");
    }

    #[test]
    fn a_rows_thumb_names_its_address() {
        let mut r = row("x", &["pipe:1"]);
        r["thumb"] = serde_json::json!(["-map", "0:v:0", "-f", "mpjpeg", "pipe:2"]);
        let e = parse_av_file(&operator_file(serde_json::json!([r.clone()]))).unwrap_err();
        assert!(
            e.contains("row x: thumb") && e.contains("$thumb_address"),
            "{e}"
        );
        r["thumb"] = serde_json::json!(["-vf", "scale=$width:-2", "tcp://$thumb_address"]);
        let e = parse_av_file(&operator_file(serde_json::json!([r.clone()]))).unwrap_err();
        assert!(e.contains("row x: thumb") && e.contains("$width"), "{e}");
        r["thumb"] = serde_json::json!(["-f", "mpjpeg", "tcp://$thumb_address"]);
        let file = parse_av_file(&operator_file(serde_json::json!([r]))).unwrap();
        assert_eq!(file.pipelines[0].thumb.len(), 3);
    }
}
