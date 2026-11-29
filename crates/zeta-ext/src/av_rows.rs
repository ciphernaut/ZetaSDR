//! The decoder's programs' arguments, from the rows of its `av` file
//! ([`zeta_core::modes::av_file`]). Every program starts with [`PROCESS`] and reads the
//! service's transport from its stdin with [`TRANSPORT`]; a row's `input` for the source
//! codec goes between the two, its `picture` after them. The sound's stream is chosen
//! here (`-map 0:i:<pid>`), then the file's `sound` arguments follow.
use zeta_core::modes::av_file::{self, AvFile, AvRow, Fill};
pub use zeta_core::ops::PictureRate;

/// Arguments every program starts with.
pub const PROCESS: [&str; 6] = [
    "-nostdin",
    "-hide_banner",
    "-loglevel",
    "warning",
    "-threads",
    "1",
];

/// How the picture's program reads the transport. With `-copyts` the input's own timestamps
/// reach the outputs, so both programs, reading the same packets, are on one clock. Its
/// probe of a fifth of a second is what a CPU decode of an H.264 or MPEG-2 picture needs to
/// start cleanly from the middle of a stream; a second's probe made the first picture a
/// second late, past its time when the picture leads its sound by less than that.
pub const TRANSPORT: [&str; 7] = [
    "-copyts",
    "-f",
    "mpegts",
    "-analyzeduration",
    "200000",
    "-i",
    "pipe:0",
];

/// How the sound's program reads the transport: as [`TRANSPORT`], with a probe of a tenth of
/// a second (two frames of every broadcast sound codec, HE-AAC's included). The program is
/// given only the sound's track of the service (the stage leaves the other streams out), so
/// the probe reads the sound alone; ffmpeg waits for no more than that much of it before its
/// first output, where a second's probe was a second's delay at every start. The first
/// output's time is still the sound's own (`-copyts`).
pub const SOUND_TRANSPORT: [&str; 7] = [
    "-copyts",
    "-f",
    "mpegts",
    "-analyzeduration",
    "100000",
    "-i",
    "pipe:0",
];

/// `$key_interval` at the full rate: a key picture each second at 25 a second.
pub const KEY_INTERVAL: u32 = 25;

/// `$key_interval` at `rate`, in the pictures the encoder is given, so that a key comes
/// each second whatever the step: 25 at the full rate, 13 at half (`$select` has halved
/// them first), and 1 at key pictures only (each picture a second or so apart already,
/// each one a key).
pub fn key_interval(rate: &PictureRate) -> u32 {
    match rate {
        PictureRate::Half => KEY_INTERVAL.div_ceil(2),
        PictureRate::Keys => 1,
        PictureRate::Full | PictureRate::Off => KEY_INTERVAL,
    }
}

/// `$bitrate` for each pixel of width, in bits a second (800 kbit/s at 640).
const BITS_PER_WIDTH: u32 = 1250;

/// The size and rate a picture runs at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    pub width: u16,
    pub rate: PictureRate,
}

fn strings(a: &[&str]) -> Vec<String> {
    a.iter().map(|s| s.to_string()).collect()
}

/// The picture program's arguments for `row` on a source of `source_codec`, opening
/// `device` (a row's `$device`), at `step`: [`PROCESS`], the row's `input` for the codec
/// (else `"*"`), [`TRANSPORT`], then its `picture`. An error names the row: no input for
/// the codec, `$device` without a device, `rate` `off`, or a placeholder a row does not
/// take.
pub fn picture_args(
    row: &AvRow,
    source_codec: &str,
    device: Option<&str>,
    step: &Step,
) -> Result<Vec<String>, String> {
    let at = |e: String| format!("row {}: {e}", row.name);
    let input = row
        .input
        .get(source_codec)
        .or_else(|| row.input.get("*"))
        .ok_or_else(|| at(format!("no input for {source_codec}, and no \"*\"")))?;
    if step.rate == PictureRate::Off {
        return Err(at("a picture at rate off has no arguments".into()));
    }
    let fill = |name: &str| {
        Ok(match name {
            "device" => Fill::Text(
                device
                    .ok_or("it opens a device, and none was given")?
                    .into(),
            ),
            "width" => Fill::Text(step.width.to_string()),
            "select" if step.rate == PictureRate::Half => {
                Fill::Text(",select=not(mod(n\\,2))".into())
            }
            "skip" if step.rate == PictureRate::Keys => {
                Fill::Args(strings(&["-skip_frame", "nokey"]))
            }
            "select" => Fill::Text(String::new()),
            "skip" => Fill::Args(Vec::new()),
            "bitrate" => Fill::Text((u32::from(step.width) * BITS_PER_WIDTH).to_string()),
            "key_interval" => Fill::Text(key_interval(&step.rate).to_string()),
            other => return Err(format!("${other} is not a row's placeholder")),
        })
    };
    let mut args = strings(&PROCESS);
    args.extend(av_file::expand(input, fill).map_err(at)?);
    args.extend(strings(&TRANSPORT));
    args.extend(av_file::expand(&row.picture, fill).map_err(at)?);
    Ok(args)
}

/// The sound program's arguments for the track `pid`, its output at `address` (a
/// loopback `host:port`): [`PROCESS`], [`SOUND_TRANSPORT`], `-map 0:i:<pid>`, then the
/// file's `sound` with `$sound_address` filled.
pub fn sound_args(file: &AvFile, pid: u16, address: &str) -> Vec<String> {
    let mut args = strings(&PROCESS);
    args.extend(strings(&SOUND_TRANSPORT));
    args.extend(["-map".into(), format!("0:i:{pid}")]);
    // The file was checked at load: `$sound_address` is its sound's only placeholder.
    args.extend(
        file.sound
            .iter()
            .map(|a| a.replace("$sound_address", address)),
    );
    args
}

/// The thumbnail output's arguments for `row`, its output at `address` (a loopback
/// `host:port`): the row's own `thumb`, else the file's, with `$thumb_address` filled, to
/// follow the picture's own output as a second output of the picture program. Empty when
/// neither has one.
pub fn thumb_args(file: &AvFile, row: &AvRow, address: &str) -> Vec<String> {
    let thumb = if row.thumb.is_empty() {
        &file.thumb
    } else {
        &row.thumb
    };
    // The file was checked at load: `$thumb_address` is a thumb's only placeholder.
    thumb
        .iter()
        .map(|a| a.replace("$thumb_address", address))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    fn jpeg() -> AvRow {
        av_file::builtin().row("jpeg").unwrap().clone()
    }

    fn at(rate: PictureRate) -> Step {
        Step { width: 640, rate }
    }

    /// The picture program's arguments Task 3's stage built for a 640-wide picture at the
    /// full rate.
    fn todays_picture() -> Vec<String> {
        strings(&[
            "-nostdin",
            "-hide_banner",
            "-loglevel",
            "warning",
            "-threads",
            "1",
            "-copyts",
            "-f",
            "mpegts",
            "-analyzeduration",
            "200000",
            "-i",
            "pipe:0",
            "-map",
            "0:v:0",
            "-vf",
            "yadif,scale=640:trunc(ow/dar/2)*2,setsar=1",
            "-fps_mode",
            "vfr",
            "-c:v",
            "mjpeg",
            "-threads",
            "1",
            "-q:v",
            "5",
            "-avoid_negative_ts",
            "disabled",
            "-use_editlist",
            "0",
            "-f",
            "mp4",
            "-movflags",
            "frag_every_frame+empty_moov+default_base_moof+frag_discont",
            "pipe:1",
        ])
    }

    #[test]
    fn the_jpeg_row_at_640_full_gives_todays_arguments() {
        for codec in ["mpeg2video", "h264", ""] {
            assert_eq!(
                picture_args(&jpeg(), codec, None, &at(PictureRate::Full)).unwrap(),
                todays_picture(),
                "{codec}"
            );
        }
        assert_eq!(
            sound_args(av_file::builtin(), 257, "127.0.0.1:40123"),
            strings(&[
                "-nostdin",
                "-hide_banner",
                "-loglevel",
                "warning",
                "-threads",
                "1",
                "-copyts",
                "-f",
                "mpegts",
                "-analyzeduration",
                "100000",
                "-i",
                "pipe:0",
                "-map",
                "0:i:257",
                "-ac",
                "1",
                "-ar",
                "48000",
                "-c:a",
                "pcm_s16le",
                "-avoid_negative_ts",
                "disabled",
                "-use_editlist",
                "0",
                "-f",
                "mov",
                "-movflags",
                "empty_moov+default_base_moof+frag_discont",
                "-frag_duration",
                "20000",
                "tcp://127.0.0.1:40123",
            ])
        );
    }

    #[test]
    fn half_rate_adds_the_select() {
        let mut want = todays_picture();
        want[16] = "yadif,scale=640:trunc(ow/dar/2)*2,setsar=1,select=not(mod(n\\,2))".into();
        assert_eq!(
            picture_args(&jpeg(), "h264", None, &at(PictureRate::Half)).unwrap(),
            want
        );
    }

    #[test]
    fn keys_adds_the_skip() {
        let mut want = todays_picture();
        want.splice(6..6, strings(&["-skip_frame", "nokey"]));
        assert_eq!(
            picture_args(&jpeg(), "h264", None, &at(PictureRate::Keys)).unwrap(),
            want
        );
    }

    #[test]
    fn a_row_takes_its_codecs_input_its_device_and_the_bitrate() {
        let mut row = jpeg();
        row.input
            .insert("h264".into(), strings(&["-hwaccel_device", "$device"]));
        row.picture = strings(&["-g", "$key_interval", "-b:v", "$bitrate", "pipe:1"]);
        let step = Step {
            width: 720,
            rate: PictureRate::Full,
        };
        let args = picture_args(&row, "h264", Some("/dev/dri/renderD128"), &step).unwrap();
        assert_eq!(
            &args[6..8],
            ["-hwaccel_device", "/dev/dri/renderD128"],
            "{args:?}"
        );
        assert_eq!(&args[15..], ["-g", "25", "-b:v", "900000", "pipe:1"]);
        // Another codec takes `*`; `$device` without one is refused, naming the row.
        assert_eq!(
            &picture_args(&row, "mpeg2video", None, &step).unwrap()[6..8],
            ["-copyts", "-f"]
        );
        let e = picture_args(&row, "h264", None, &step).unwrap_err();
        assert!(e.contains("jpeg") && e.contains("device"), "{e}");
        row.input.remove("*");
        let e = picture_args(&row, "mpeg2video", None, &step).unwrap_err();
        assert!(e.contains("mpeg2video"), "{e}");
    }

    #[test]
    fn the_thumb_follows_the_picture_at_its_address() {
        let av = av_file::builtin();
        let thumb = thumb_args(av, &jpeg(), "127.0.0.1:40124");
        assert_eq!(&thumb[..2], ["-map", "0:v:0"]);
        assert_eq!(thumb.last().unwrap(), "tcp://127.0.0.1:40124");
        assert!(thumb.windows(2).any(|w| w == ["-f", "mpjpeg"]), "{thumb:?}");
        assert!(thumb.iter().all(|a| !a.contains('$')), "{thumb:?}");
        // A row of its own thumb takes it.
        let mut own = jpeg();
        own.thumb = strings(&["-map", "0:v:0", "-f", "mpjpeg", "tcp://$thumb_address"]);
        let mine = thumb_args(av, &own, "127.0.0.1:40124");
        assert_eq!(
            mine,
            ["-map", "0:v:0", "-f", "mpjpeg", "tcp://127.0.0.1:40124"]
        );
        // The vaapi row decodes on the CPU, so the file's thumb serves it from the CPU's
        // frames, before they go up to the card.
        let vaapi = thumb_args(av, av.row("vaapi").unwrap(), "127.0.0.1:40124");
        assert_eq!(vaapi, thumb);
    }

    #[test]
    fn the_vaapi_row_decodes_on_the_cpu_and_encodes_on_its_device() {
        let av = av_file::builtin();
        let row = av.row("vaapi").unwrap();
        let device = "/dev/dri/renderD129";
        for codec in ["h264", "mpeg2video", ""] {
            let args = picture_args(row, codec, Some(device), &at(PictureRate::Full)).unwrap();
            let after = |flag: &str| {
                let i = args.iter().position(|a| a == flag).unwrap();
                args[i + 1].as_str()
            };
            // The broadcast is decoded on the CPU: no -hwaccel of any kind.
            assert!(args.iter().all(|a| !a.starts_with("-hwaccel")), "{args:?}");
            // The card is opened by name, before the input, for the filters.
            assert_eq!(after("-init_hw_device"), format!("vaapi=va:{device}"));
            assert_eq!(after("-filter_hw_device"), "va");
            assert!(
                args.iter().position(|a| a == "-init_hw_device").unwrap()
                    < args.iter().position(|a| a == "-i").unwrap()
            );
            // Clean frames go up to it for deinterlace, scale and encode.
            assert_eq!(
                after("-vf"),
                "format=nv12,hwupload,deinterlace_vaapi,\
                 scale_vaapi=w=640:h=trunc(ow/dar/2)*2,setsar=1"
            );
            assert_eq!(after("-c:v"), "h264_vaapi");
            assert_eq!(after("-bf"), "0");
            assert_eq!(after("-g"), "25");
            assert_eq!(after("-b:v"), "800000");
            assert_eq!(args.last().unwrap(), "pipe:1");
        }
        // Without a device it is refused, naming the row.
        let e = picture_args(row, "h264", None, &at(PictureRate::Full)).unwrap_err();
        assert!(e.contains("vaapi") && e.contains("device"), "{e}");
        // The keys step skips on the decoder, before the transport.
        let keys = picture_args(row, "h264", Some(device), &at(PictureRate::Keys)).unwrap();
        assert!(keys.windows(2).any(|w| w == ["-skip_frame", "nokey"]));
        assert!(keys.windows(2).any(|w| w == ["-g", "1"]));
    }

    #[test]
    fn the_compressed_rows_ask_for_a_key_each_second_and_no_reordering() {
        let av = av_file::builtin();
        for (name, encoder) in [("x264", "libx264"), ("vp9", "libvpx-vp9")] {
            let row = av.row(name).unwrap();
            assert!(
                matches!(&row.output, av_file::AvOutput::Fmp4 { .. }),
                "{name}"
            );
            let args = picture_args(row, "h264", None, &at(PictureRate::Half)).unwrap();
            let after = |flag: &str| {
                let at = args.iter().position(|a| a == flag).unwrap_or_else(|| {
                    panic!("{name}: no {flag} in {args:?}");
                });
                args[at + 1].as_str()
            };
            assert_eq!(after("-c:v"), encoder);
            // Half the pictures: a key every 13 of them is still one each second.
            assert_eq!(after("-g"), "13");
            assert_eq!(after("-b:v"), "800000");
            assert!(after("-vf").ends_with(",select=not(mod(n\\,2))"), "{name}");
            assert!(
                after("-movflags").starts_with("frag_every_frame+"),
                "{name}"
            );
            assert_eq!(args.last().unwrap(), "pipe:1");
        }
        let x264 = picture_args(av.row("x264").unwrap(), "", None, &at(PictureRate::Full));
        let x264 = x264.unwrap();
        assert!(x264.windows(2).any(|w| w == ["-bf", "0"]));
        assert!(x264.windows(2).any(|w| w == ["-g", "25"]));
        let keys = picture_args(av.row("x264").unwrap(), "", None, &at(PictureRate::Keys));
        assert!(keys.unwrap().windows(2).any(|w| w == ["-g", "1"]));
        let vp9 = picture_args(av.row("vp9").unwrap(), "", None, &at(PictureRate::Full));
        assert!(
            vp9.unwrap()
                .windows(2)
                .any(|w| w == ["-lag-in-frames", "0"])
        );
    }
}
