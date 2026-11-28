//! Reads ISO fragmented MP4 / QuickTime output from a byte stream: the init segment
//! (`ftyp` + `moov`), then one fragment (`moof` + `mdat`) at a time, with its decode time,
//! key flag and first sample. One track per stream, as `ffmpeg` writes one output.
use std::io;
use std::ops::Range;
use tokio::io::{AsyncRead, AsyncReadExt};

/// The largest box read; a larger one is an `InvalidData` error.
const MAX_BOX: u64 = 16 * 1024 * 1024;

/// One `moof` + `mdat` pair.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fragment {
    /// `tfdt` over the `mdhd` timescale.
    pub decode_ns: u64,
    /// The sum of its samples' durations.
    pub duration_ns: u64,
    /// The first sample is a sync sample.
    pub key: bool,
    /// The whole pair, `moof` first.
    pub bytes: Vec<u8>,
    /// The first sample's data inside `bytes`.
    pub sample: Range<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Segment {
    /// `ftyp` + `moov`.
    Init(Vec<u8>),
    Media(Fragment),
}

fn invalid(what: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what.into())
}

/// Reads one whole top-level box, header included. `Ok(None)` at a clean end before it.
async fn read_box<R: AsyncRead + Unpin>(r: &mut R) -> io::Result<Option<([u8; 4], Vec<u8>)>> {
    let mut header = [0u8; 8];
    let mut got = 0;
    while got < 8 {
        let n = r.read(&mut header[got..]).await?;
        if n == 0 {
            if got == 0 {
                return Ok(None);
            }
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        got += n;
    }
    let kind = [header[4], header[5], header[6], header[7]];
    let mut bytes = header.to_vec();
    let size = match u32::from_be_bytes([header[0], header[1], header[2], header[3]]) {
        0 => return Err(invalid("a box that runs to the end of the stream")),
        1 => {
            let mut large = [0u8; 8];
            r.read_exact(&mut large).await?;
            bytes.extend_from_slice(&large);
            u64::from_be_bytes(large)
        }
        n => u64::from(n),
    };
    if size > MAX_BOX {
        return Err(invalid(format!(
            "a {} box of {size} bytes is over 16 MiB",
            String::from_utf8_lossy(&kind)
        )));
    }
    let size = usize::try_from(size).map_err(|_| invalid("box size"))?;
    if size < bytes.len() {
        return Err(invalid("a box smaller than its header"));
    }
    let start = bytes.len();
    bytes.resize(size, 0);
    r.read_exact(&mut bytes[start..]).await?;
    Ok(Some((kind, bytes)))
}

/// The child boxes of a box body: `(kind, body)`.
fn children(mut body: &[u8]) -> io::Result<Vec<([u8; 4], &[u8])>> {
    let mut out = Vec::new();
    while !body.is_empty() {
        if body.len() < 8 {
            return Err(invalid("a truncated child box"));
        }
        let size = u32::from_be_bytes([body[0], body[1], body[2], body[3]]) as usize;
        let (head, size) = match size {
            0 => (8, body.len()),
            1 if body.len() >= 16 => (
                16,
                usize::try_from(u64::from_be_bytes(body[8..16].try_into().unwrap()))
                    .map_err(|_| invalid("box size"))?,
            ),
            n => (8, n),
        };
        if size < head || size > body.len() {
            return Err(invalid("a child box past its parent"));
        }
        out.push(([body[4], body[5], body[6], body[7]], &body[head..size]));
        body = &body[size..];
    }
    Ok(out)
}

fn child<'a>(body: &'a [u8], kind: &[u8; 4]) -> io::Result<Option<&'a [u8]>> {
    Ok(children(body)?
        .into_iter()
        .find(|(k, _)| k == kind)
        .map(|(_, b)| b))
}

fn path<'a>(mut body: &'a [u8], kinds: &[&[u8; 4]]) -> io::Result<Option<&'a [u8]>> {
    for kind in kinds {
        match child(body, kind)? {
            Some(b) => body = b,
            None => return Ok(None),
        }
    }
    Ok(Some(body))
}

/// Big-endian reads that fail as `InvalidData` past the end.
struct Fields<'a>(&'a [u8]);
impl Fields<'_> {
    fn take(&mut self, n: usize) -> io::Result<&[u8]> {
        if self.0.len() < n {
            return Err(invalid("a truncated box field"));
        }
        let (head, rest) = self.0.split_at(n);
        self.0 = rest;
        Ok(head)
    }
    fn u32(&mut self) -> io::Result<u32> {
        Ok(u32::from_be_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn u64(&mut self) -> io::Result<u64> {
        Ok(u64::from_be_bytes(self.take(8)?.try_into().unwrap()))
    }
}

/// The first track's `mdhd` timescale in a `moov` body.
fn timescale(moov: &[u8]) -> io::Result<u32> {
    let mdhd = path(moov, &[b"trak", b"mdia", b"mdhd"])?.ok_or_else(|| invalid("no mdhd"))?;
    let mut f = Fields(mdhd);
    let version = f.u32()? >> 24;
    f.take(if version == 1 { 16 } else { 8 })?;
    match f.u32()? {
        0 => Err(invalid("an mdhd timescale of zero")),
        n => Ok(n),
    }
}

const SAMPLE_IS_NON_SYNC: u32 = 0x0001_0000;

/// One `moof` + `mdat` pair into a [`Fragment`].
fn fragment(bytes: Vec<u8>, moof_len: usize, timescale: u32) -> io::Result<Fragment> {
    if timescale == 0 {
        return Err(invalid("a fragment before the init segment"));
    }
    let moof = &bytes[box_header_len(&bytes)..moof_len];
    // Where the mdat's data starts.
    let data = moof_len + box_header_len(&bytes[moof_len..]);
    let traf = child(moof, b"traf")?.ok_or_else(|| invalid("no traf"))?;
    let mut tfhd = Fields(child(traf, b"tfhd")?.ok_or_else(|| invalid("no tfhd"))?);
    let flags = tfhd.u32()? & 0x00ff_ffff;
    tfhd.u32()?; // track_ID
    if flags & 0x01 != 0 {
        return Err(invalid("an absolute base data offset"));
    }
    if flags & 0x02 != 0 {
        tfhd.u32()?;
    }
    let default_duration = if flags & 0x08 != 0 { tfhd.u32()? } else { 0 };
    let default_size = if flags & 0x10 != 0 {
        Some(tfhd.u32()?)
    } else {
        None
    };
    let default_flags = if flags & 0x20 != 0 { tfhd.u32()? } else { 0 };
    let mut tfdt = Fields(child(traf, b"tfdt")?.ok_or_else(|| invalid("no tfdt"))?);
    let decode = if tfdt.u32()? >> 24 == 1 {
        tfdt.u64()?
    } else {
        u64::from(tfdt.u32()?)
    };
    let mut trun = Fields(child(traf, b"trun")?.ok_or_else(|| invalid("no trun"))?);
    let flags = trun.u32()? & 0x00ff_ffff;
    let count = trun.u32()?;
    if count == 0 {
        return Err(invalid("a fragment without samples"));
    }
    // The base is the moof's first byte (default-base-is-moof, or the first traf).
    let offset = if flags & 0x01 != 0 {
        trun.u32()? as i32 as i64
    } else {
        data as i64
    };
    let first_flags = if flags & 0x04 != 0 {
        Some(trun.u32()?)
    } else {
        None
    };
    let mut duration: u64 = 0;
    let mut first_size = default_size;
    let mut key_flags = first_flags.unwrap_or(default_flags);
    // Each sample's own fields, 4 bytes each: duration, size, flags, composition offset.
    let fields = [0x100, 0x200, 0x400, 0x800]
        .iter()
        .filter(|&&f| flags & f != 0)
        .count();
    // Samples to read one by one: none when every sample takes the defaults, so a huge count
    // costs nothing, and never more than the box holds.
    let listed = if fields == 0 {
        duration = u64::from(count) * u64::from(default_duration);
        0
    } else if (count as usize).saturating_mul(fields * 4) > trun.0.len() {
        return Err(invalid("a trun with more samples than it holds"));
    } else {
        count
    };
    for i in 0..listed {
        let d = if flags & 0x100 != 0 {
            trun.u32()?
        } else {
            default_duration
        };
        let size = if flags & 0x200 != 0 {
            Some(trun.u32()?)
        } else {
            default_size
        };
        let sample_flags = if flags & 0x400 != 0 {
            Some(trun.u32()?)
        } else {
            None
        };
        if flags & 0x800 != 0 {
            trun.u32()?;
        }
        if i == 0 {
            first_size = size;
            key_flags = first_flags.or(sample_flags).unwrap_or(default_flags);
        }
        duration += u64::from(d);
    }
    let size = first_size.ok_or_else(|| invalid("no sample size"))? as usize;
    let start = usize::try_from(offset).map_err(|_| invalid("a negative data offset"))?;
    let sample = start..start + size;
    if start < data || sample.end > bytes.len() {
        return Err(invalid("a sample outside its mdat"));
    }
    let ns = |t: u64| (u128::from(t) * 1_000_000_000 / u128::from(timescale)) as u64;
    Ok(Fragment {
        decode_ns: ns(decode),
        duration_ns: ns(duration),
        key: key_flags & SAMPLE_IS_NON_SYNC == 0,
        bytes,
        sample,
    })
}

/// The next init segment or fragment. `timescale` is set from the init segment and used for
/// the fragments after it. `Ok(None)` at a clean end between segments; a stream that ends
/// inside one is an error.
pub async fn next_segment<R: AsyncRead + Unpin>(
    r: &mut R,
    timescale: &mut u32,
) -> io::Result<Option<Segment>> {
    let mut init: Option<Vec<u8>> = None;
    let mut moof: Option<Vec<u8>> = None;
    loop {
        let Some((kind, bytes)) = read_box(r).await? else {
            if init.is_some() || moof.is_some() {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            return Ok(None);
        };
        match &kind {
            b"ftyp" => init = Some(bytes),
            b"moov" => {
                *timescale = timescale_of(&bytes)?;
                let mut segment = init.take().unwrap_or_default();
                segment.extend_from_slice(&bytes);
                return Ok(Some(Segment::Init(segment)));
            }
            b"moof" => moof = Some(bytes),
            b"mdat" => {
                let Some(mut pair) = moof.take() else {
                    return Err(invalid("an mdat without a moof"));
                };
                let moof_len = pair.len();
                pair.extend_from_slice(&bytes);
                return fragment(pair, moof_len, *timescale).map(|f| Some(Segment::Media(f)));
            }
            // `styp`, `sidx`, `free`, `mfra` and the like carry nothing needed here.
            _ => {}
        }
    }
}

fn timescale_of(moov: &[u8]) -> io::Result<u32> {
    timescale(&moov[box_header_len(moov)..])
}

fn box_header_len(b: &[u8]) -> usize {
    if b.len() >= 4 && b[..4] == [0, 0, 0, 1] {
        16
    } else {
        8
    }
}

/// The first sample entry of the init segment's track: its kind (`avc1`, `vp09`, `mp4a`
/// …) and its body.
fn sample_entry(init: &[u8]) -> Option<([u8; 4], &[u8])> {
    let mut boxes = init;
    let mut moov = None;
    while boxes.len() >= 8 {
        let size = u32::from_be_bytes(boxes[..4].try_into().ok()?) as usize;
        let head = box_header_len(boxes);
        let size = if size == 1 {
            usize::try_from(u64::from_be_bytes(boxes.get(8..16)?.try_into().ok()?)).ok()?
        } else {
            size
        };
        if size < head || size > boxes.len() {
            return None;
        }
        if &boxes[4..8] == b"moov" {
            moov = Some(&boxes[head..size]);
        }
        boxes = &boxes[size..];
    }
    let stsd = path(moov?, &[b"trak", b"mdia", b"minf", b"stbl", b"stsd"]).ok()??;
    // A full box header and an entry count, then the first sample entry.
    children(stsd.get(8..)?).ok()?.into_iter().next()
}

/// The width and height of the init segment's pictures, from its visual sample entry.
pub fn size(init: &[u8]) -> Option<(u32, u32)> {
    let (_, entry) = sample_entry(init)?;
    // Six reserved bytes, the data reference, then 16 of pre-defined and reserved.
    let field = |at: usize| {
        Some(u32::from(u16::from_be_bytes(
            entry.get(at..at + 2)?.try_into().ok()?,
        )))
    };
    match (field(24)?, field(26)?) {
        (0, _) | (_, 0) => None,
        size => Some(size),
    }
}

/// The MIME type a browser's player takes for the init segment's track: `avc1`/`avc3` from
/// `avcC`, `vp09` from `vpcC`. `None` for anything else (MJPEG, PCM).
pub fn mime(init: &[u8]) -> Option<String> {
    let (kind, entry) = sample_entry(init)?;
    // A visual sample entry's own fields come before its child boxes.
    let boxes = children(entry.get(78..)?).ok()?;
    let config = |k: &[u8; 4]| boxes.iter().find(|(c, _)| c == k).map(|(_, b)| *b);
    let codecs = match &kind {
        b"avc1" | b"avc3" => {
            let c = config(b"avcC")?;
            format!(
                "{}.{:02x}{:02x}{:02x}",
                std::str::from_utf8(&kind).ok()?,
                c.get(1)?,
                c.get(2)?,
                c.get(3)?
            )
        }
        b"vp09" => {
            // A full box: version and flags, then profile, level, bit depth in the top 4 bits.
            let c = config(b"vpcC")?;
            format!(
                "vp09.{:02}.{:02}.{:02}",
                c.get(4)?,
                c.get(5)?,
                c.get(6)? >> 4
            )
        }
        _ => return None,
    };
    Some(format!("video/mp4; codecs=\"{codecs}\""))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn fixture() -> String {
        format!(
            "{}/../../modes/fixtures/tv-test.ts",
            env!("CARGO_MANIFEST_DIR")
        )
    }

    /// The fixture through the installed `ffmpeg` with `output`'s arguments; `None` when
    /// there is none.
    fn made(output: &[&str]) -> Option<Vec<u8>> {
        let ffmpeg = crate::proc::find_handler(&["ffmpeg".into()])?;
        let fixture = fixture();
        let mut args = vec![
            "-nostdin", "-v", "error", "-copyts", "-f", "mpegts", "-i", &fixture,
        ];
        args.extend_from_slice(output);
        args.extend(["-avoid_negative_ts", "disabled", "pipe:1"]);
        let out = std::process::Command::new(ffmpeg)
            .args(&args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        Some(out.stdout)
    }

    fn jpeg() -> Option<Vec<u8>> {
        made(&[
            "-map",
            "0:p:1:v:0",
            "-vf",
            "yadif,scale=640:-2",
            "-c:v",
            "mjpeg",
            "-q:v",
            "5",
            "-f",
            "mp4",
            "-movflags",
            "frag_every_frame+empty_moov+default_base_moof+frag_discont",
        ])
    }

    async fn segments(mut bytes: &[u8]) -> (u32, Vec<Segment>) {
        let mut timescale = 0;
        let mut out = Vec::new();
        while let Some(s) = next_segment(&mut bytes, &mut timescale).await.unwrap() {
            out.push(s);
        }
        (timescale, out)
    }

    fn fragments(segments: &[Segment]) -> Vec<&Fragment> {
        segments
            .iter()
            .filter_map(|s| match s {
                Segment::Media(f) => Some(f),
                Segment::Init(_) => None,
            })
            .collect()
    }

    fn init(segments: &[Segment]) -> &[u8] {
        match &segments[0] {
            Segment::Init(i) => i,
            Segment::Media(_) => panic!("expected the init segment first"),
        }
    }

    #[tokio::test]
    async fn jpeg_fragments_carry_the_fixtures_start_time() {
        let Some(bytes) = jpeg() else {
            eprintln!("skipped: ffmpeg is not installed");
            return;
        };
        let (_, segments) = segments(&bytes).await;
        let init = init(&segments);
        assert_eq!(&init[4..8], b"ftyp");
        assert_eq!(mime(init), None);
        let fragments = fragments(&segments);
        assert!(fragments.len() > 90, "{}", fragments.len());
        let first = fragments[0].decode_ns;
        assert!(first.abs_diff(1_480_000_000) < 1_000_000, "{first}");
        for f in &fragments {
            assert!(f.key);
            assert!(f.bytes[f.sample.clone()].starts_with(&[0xff, 0xd8]));
            assert!(f.bytes[f.sample.clone()].ends_with(&[0xff, 0xd9]));
            assert_eq!(f.duration_ns, 40_000_000);
        }
        assert!(
            fragments
                .windows(2)
                .all(|w| w[1].decode_ns > w[0].decode_ns)
        );
    }

    #[tokio::test]
    async fn pcm_fragments_are_contiguous() {
        let Some(bytes) = made(&[
            "-map",
            "0:i:257",
            "-ac",
            "1",
            "-ar",
            "48000",
            "-c:a",
            "pcm_s16le",
            "-f",
            "mov",
            "-movflags",
            "empty_moov+default_base_moof+frag_discont",
            "-frag_duration",
            "20000",
        ]) else {
            eprintln!("skipped: ffmpeg is not installed");
            return;
        };
        let (timescale, segments) = segments(&bytes).await;
        assert_eq!(timescale, 48_000);
        assert_eq!(mime(init(&segments)), None);
        let fragments = fragments(&segments);
        assert!(fragments.len() > 100, "{}", fragments.len());
        assert!(fragments[0].decode_ns.abs_diff(1_480_000_000) < 100_000_000);
        for w in fragments.windows(2) {
            assert_eq!(w[1].decode_ns, w[0].decode_ns + w[0].duration_ns);
        }
        for f in &fragments {
            // Two bytes a sample, one channel.
            let samples = f.sample.len() as u64 / 2;
            assert_eq!(samples * 1_000_000_000 / 48_000, f.duration_ns);
        }
    }

    #[tokio::test]
    async fn mime_names_an_h264_track() {
        let Some(bytes) = made(&[
            "-map",
            "0:p:1:v:0",
            "-c:v",
            "copy",
            "-f",
            "mp4",
            "-movflags",
            "frag_keyframe+empty_moov+default_base_moof+frag_discont",
        ]) else {
            eprintln!("skipped: ffmpeg is not installed");
            return;
        };
        let (_, segments) = segments(&bytes).await;
        let mime = mime(init(&segments)).unwrap();
        assert!(
            mime.starts_with("video/mp4; codecs=\"avc1.") && mime.len() == 31,
            "{mime}"
        );
        // The fixture's pictures, copied as they are.
        assert_eq!(size(init(&segments)), Some((320, 192)));
        let fragments = fragments(&segments);
        assert!(fragments.iter().all(|f| f.key) && fragments.len() >= 4);
    }

    fn mp4_box(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut b = ((body.len() + 8) as u32).to_be_bytes().to_vec();
        b.extend_from_slice(kind);
        b.extend_from_slice(body);
        b
    }

    #[test]
    fn mime_names_a_vp9_track() {
        let vpcc = mp4_box(b"vpcC", &[1, 0, 0, 0, 0, 30, 0x80, 1, 1, 1, 0, 0]);
        let mut entry = vec![0; 78];
        entry[24..28].copy_from_slice(&[2, 128, 1, 104]);
        entry.extend_from_slice(&vpcc);
        let mut stsd = vec![0, 0, 0, 0, 0, 0, 0, 1];
        stsd.extend_from_slice(&mp4_box(b"vp09", &entry));
        let mut moov = mp4_box(b"stsd", &stsd);
        for kind in [b"stbl", b"minf", b"mdia", b"trak", b"moov"] {
            moov = mp4_box(kind, &moov);
        }
        let mut init = mp4_box(b"ftyp", b"isom\0\0\0\0");
        init.extend_from_slice(&moov);
        assert_eq!(
            mime(&init).as_deref(),
            Some("video/mp4; codecs=\"vp09.00.30.08\"")
        );
        assert_eq!(size(&init), Some((640, 360)));
        // An entry too short for its size fields has none.
        assert_eq!(size(&init[..init.len() - 70]), None);
    }

    #[tokio::test]
    async fn a_truncated_box_ends_cleanly() {
        let Some(bytes) = jpeg() else {
            eprintln!("skipped: ffmpeg is not installed");
            return;
        };
        let (_, all) = segments(&bytes).await;
        // Cut after the init segment and two fragments: a clean end.
        let len: usize = all[..3]
            .iter()
            .map(|s| match s {
                Segment::Init(b) => b.len(),
                Segment::Media(f) => f.bytes.len(),
            })
            .sum();
        let (_, three) = segments(&bytes[..len]).await;
        assert_eq!(three.len(), 3);
        // Cut inside the third fragment's mdat, then inside a box header.
        for cut in [len + 200, len + 4] {
            let mut r = &bytes[..cut];
            let mut timescale = 0;
            for _ in 0..3 {
                next_segment(&mut r, &mut timescale).await.unwrap().unwrap();
            }
            let e = next_segment(&mut r, &mut timescale).await.unwrap_err();
            assert_eq!(e.kind(), io::ErrorKind::UnexpectedEof, "{cut}");
        }
    }

    /// A box with a 64-bit size field.
    fn large_box(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut b = vec![0, 0, 0, 1];
        b.extend_from_slice(kind);
        b.extend_from_slice(&((body.len() + 16) as u64).to_be_bytes());
        b.extend_from_slice(body);
        b
    }

    /// An init segment of one track at `timescale`.
    fn init_at(timescale: u32) -> Vec<u8> {
        let mut mdhd = vec![0; 12];
        mdhd.extend_from_slice(&timescale.to_be_bytes());
        mdhd.extend_from_slice(&[0; 8]);
        let mut moov = mp4_box(b"mdhd", &mdhd);
        for kind in [b"mdia", b"trak", b"moov"] {
            moov = mp4_box(kind, &moov);
        }
        let mut init = mp4_box(b"ftyp", b"isom\0\0\0\0");
        init.extend_from_slice(&moov);
        init
    }

    /// A `moof` + `mdat` of `count` samples of 3600 ticks and 4 bytes each by default, at
    /// 2 s of 90 kHz, its sample data `[1, 2, 3, 4]`. `trun_flags` adds per-sample fields;
    /// `offset` writes the data offset; `large` gives both boxes 64-bit headers.
    fn pair(large: bool, offset: bool, count: u32, trun_flags: u32) -> Vec<u8> {
        let make = if large { large_box } else { mp4_box };
        let mdat_head = if large { 16 } else { 8 };
        let build = |data_offset: u32| {
            let mut tfhd = 0x38u32.to_be_bytes().to_vec();
            for v in [1u32, 3600, 4, 0] {
                tfhd.extend_from_slice(&v.to_be_bytes());
            }
            let mut tfdt = vec![1, 0, 0, 0];
            tfdt.extend_from_slice(&180_000u64.to_be_bytes());
            let flags = trun_flags | if offset { 0x01 } else { 0 };
            let mut trun = flags.to_be_bytes().to_vec();
            trun.extend_from_slice(&count.to_be_bytes());
            if offset {
                trun.extend_from_slice(&data_offset.to_be_bytes());
            }
            let mut traf = mp4_box(b"tfhd", &tfhd);
            traf.extend_from_slice(&mp4_box(b"tfdt", &tfdt));
            traf.extend_from_slice(&mp4_box(b"trun", &trun));
            make(b"moof", &mp4_box(b"traf", &traf))
        };
        let moof_len = build(0).len();
        let mut bytes = build((moof_len + mdat_head) as u32);
        bytes.extend_from_slice(&make(b"mdat", &[1, 2, 3, 4]));
        bytes
    }

    async fn read_pair(pair: &[u8]) -> io::Result<Fragment> {
        let mut bytes = init_at(90_000);
        bytes.extend_from_slice(pair);
        let mut r = &bytes[..];
        let mut timescale = 0;
        next_segment(&mut r, &mut timescale).await?;
        match next_segment(&mut r, &mut timescale).await? {
            Some(Segment::Media(f)) => Ok(f),
            s => panic!("expected a fragment, got {s:?}"),
        }
    }

    #[tokio::test]
    async fn a_fragment_with_64_bit_headers_reads_as_with_32_bit_ones() {
        for large in [false, true] {
            for offset in [false, true] {
                let f = read_pair(&pair(large, offset, 1, 0)).await.unwrap();
                assert_eq!(
                    (f.decode_ns, f.duration_ns, f.key),
                    (2_000_000_000, 40_000_000, true),
                    "large {large}, offset {offset}"
                );
                assert_eq!(&f.bytes[f.sample.clone()], &[1, 2, 3, 4]);
            }
        }
    }

    #[tokio::test]
    async fn a_huge_sample_count_is_quick() {
        let started = std::time::Instant::now();
        // No per-sample fields: every sample takes the defaults.
        let f = read_pair(&pair(false, true, u32::MAX, 0)).await.unwrap();
        assert_eq!(
            f.duration_ns,
            (u128::from(u32::MAX) * 3600 * 1_000_000_000 / 90_000) as u64
        );
        // Per-sample durations for more samples than the box holds.
        let e = read_pair(&pair(false, true, u32::MAX, 0x100))
            .await
            .unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::InvalidData);
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn mime_of_a_truncated_box_is_none() {
        let mut short = vec![0, 0, 0, 1];
        short.extend_from_slice(b"moov");
        for len in 8..16 {
            short.resize(len, 0);
            assert_eq!(mime(&short), None, "{len} bytes");
        }
    }

    #[tokio::test]
    async fn an_oversized_box_is_refused() {
        let mut header = (16 * 1024 * 1024 + 9u32).to_be_bytes().to_vec();
        header.extend_from_slice(b"mdat");
        let mut timescale = 0;
        let e = next_segment(&mut &header[..], &mut timescale)
            .await
            .unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::InvalidData);
        let mut large = vec![0, 0, 0, 1];
        large.extend_from_slice(b"moof");
        large.extend_from_slice(&(1u64 << 40).to_be_bytes());
        let e = next_segment(&mut &large[..], &mut timescale)
            .await
            .unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::InvalidData);
        // Exactly 16 MiB is allowed (and here ends early).
        let mut most = (16 * 1024 * 1024u32).to_be_bytes().to_vec();
        most.extend_from_slice(b"free");
        let e = next_segment(&mut &most[..], &mut timescale)
            .await
            .unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::UnexpectedEof);
    }
}
