//! Capabilities of the actual decoder installed on this host.
use crate::proc;
use std::{
    collections::HashSet,
    path::Path,
    sync::{Arc, OnceLock},
};
use tokio::{io::AsyncReadExt, sync::Mutex};
use zeta_core::{modes::handlers::ProgramStamp, mpegts::Service};

pub(crate) struct Decoder {
    decoders: HashSet<String>,
    error: Option<String>,
}

impl Decoder {
    /// A decoder that decodes nothing, for `error`.
    pub fn unavailable(error: &str) -> Self {
        Self {
            decoders: HashSet::new(),
            error: Some(error.into()),
        }
    }

    pub fn reason(&self, service: &Service) -> Option<String> {
        if service.scrambled {
            return Some("service is scrambled".into());
        }
        if let Some(error) = &self.error {
            return Some(error.clone());
        }
        if service.video.is_none() && service.audio.is_empty() {
            return Some("no supported picture or sound in programme tables".into());
        }
        for stream in service.video.iter().chain(service.audio.first()) {
            if !self.decoders.contains(&stream.codec) {
                return Some(format!("this ffmpeg has no {} decoder", stream.codec));
            }
        }
        None
    }
}

async fn listing(path: &Path, flag: &str) -> Result<String, String> {
    let mut child = proc::spawn(
        path,
        &["-hide_banner".into(), flag.into()],
        &[],
        proc::Pipes {
            stdin: false,
            stdout: true,
        },
        None,
    )
    .map_err(|e| e.to_string())?;
    let mut output = child.child.stdout.take().unwrap().take(262145);
    let mut error = child.child.stderr.take().unwrap().take(262145);
    let read = async {
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let (status, _, _) = tokio::try_join!(
            child.child.wait(),
            output.read_to_end(&mut stdout),
            error.read_to_end(&mut stderr)
        )
        .map_err(|e| e.to_string())?;
        if !status.success() || stdout.len() > 262144 || stderr.len() > 262144 {
            return Err(format!("ffmpeg {flag} failed"));
        }
        Ok(String::from_utf8_lossy(&stdout).into_owned())
    };
    let answer = tokio::time::timeout(std::time::Duration::from_secs(2), read).await;
    proc::reap(&mut child, "ffmpeg probe").await;
    answer.map_err(|_| format!("ffmpeg {flag} did not answer within 2 s"))?
}

/// What the program says it has: its version line's program and version (`ffmpeg 6.1.1`),
/// and the names of its listings.
pub(crate) struct Listings {
    pub(crate) version: String,
    pub(crate) decoders: HashSet<String>,
    pub(crate) encoders: HashSet<String>,
    pub(crate) filters: HashSet<String>,
    pub(crate) hwaccels: HashSet<String>,
    pub(crate) muxers: HashSet<String>,
    pub(crate) demuxers: HashSet<String>,
}

/// The names of a listing whose lines are a flags column, then the name (`-decoders`,
/// `-encoders`, `-filters`, `-muxers`, `-demuxers`; `mp4,m4a` names two).
fn names(s: &str) -> HashSet<String> {
    s.lines()
        .filter_map(|l| l.split_whitespace().nth(1))
        .flat_map(|s| s.split(','))
        .map(str::to_owned)
        .collect()
}

/// The names of `-hwaccels`: a heading, then one name a line.
fn methods(s: &str) -> HashSet<String> {
    s.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.ends_with(':'))
        .map(str::to_owned)
        .collect()
}

/// `ffmpeg 6.1.1` from `ffmpeg version 6.1.1 Copyright ...`; the first line as it is
/// otherwise.
fn version_of(s: &str) -> String {
    let line = s.lines().next().unwrap_or_default().trim();
    match line.split_whitespace().collect::<Vec<_>>().as_slice() {
        [program, "version", version, ..] => format!("{program} {version}"),
        _ => line.to_owned(),
    }
}

/// The program's listings, each asked with a bound of 2 s.
pub(crate) async fn listings(path: &Path) -> Result<Listings, String> {
    Ok(Listings {
        version: version_of(&listing(path, "-version").await?),
        decoders: names(&listing(path, "-decoders").await?),
        encoders: names(&listing(path, "-encoders").await?),
        filters: names(&listing(path, "-filters").await?),
        hwaccels: methods(&listing(path, "-hwaccels").await?),
        muxers: names(&listing(path, "-muxers").await?),
        demuxers: names(&listing(path, "-demuxers").await?),
    })
}

async fn probe(path: &Path) -> Result<HashSet<String>, String> {
    let found = listings(path).await?;
    for (flag, names, required) in [
        ("-demuxers", &found.demuxers, &["mpegts"][..]),
        // `mpjpeg` carries the thumbnails.
        ("-muxers", &found.muxers, &["mp4", "mov", "mpjpeg"][..]),
        ("-encoders", &found.encoders, &["mjpeg", "pcm_s16le"][..]),
        ("-filters", &found.filters, &["scale", "yadif"][..]),
    ] {
        if let Some(missing) = required.iter().find(|n| !names.contains(**n)) {
            return Err(format!("ffmpeg {flag} lacks {missing}"));
        }
    }
    Ok(found.decoders)
}

type Cache = Option<(Option<ProgramStamp>, Arc<Decoder>)>;
pub(crate) async fn installed() -> Arc<Decoder> {
    static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();
    let path = proc::find_handler(&["ffmpeg".into()]);
    let stamp = path.as_deref().and_then(ProgramStamp::of);
    let mut cache = CACHE.get_or_init(|| Mutex::new(None)).lock().await;
    if let Some((previous, decoder)) = cache.as_ref()
        && previous == &stamp
    {
        return decoder.clone();
    }
    let result = match path {
        Some(path) => probe(&path).await,
        None => Err("ffmpeg is not installed".into()),
    };
    let decoder = Arc::new(match result {
        Ok(decoders) => Decoder {
            decoders,
            error: None,
        },
        Err(error) => Decoder {
            decoders: HashSet::new(),
            error: Some(error),
        },
    });
    *cache = Some((stamp, decoder.clone()));
    decoder
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_listings_are_read_by_their_shape() {
        let encoders = "Encoders:\n V..... = Video\n ------\n V....D libx264              libx264 H.264\n V..... h264_vaapi           H.264/AVC (VAAPI) (codec h264)\n";
        assert_eq!(
            names(encoders),
            ["=", "libx264", "h264_vaapi"]
                .into_iter()
                .map(String::from)
                .collect()
        );
        let muxers = "File formats:\n --\n  E mp4             MP4 (MPEG-4 Part 14)\n  E mov,mp4,m4a     QuickTime\n";
        assert!(names(muxers).contains("m4a") && names(muxers).contains("mov"));
        let hwaccels = "Hardware acceleration methods:\nvdpau\ncuda\nvaapi\n\n";
        assert_eq!(
            methods(hwaccels),
            ["vdpau", "cuda", "vaapi"]
                .into_iter()
                .map(String::from)
                .collect()
        );
        assert_eq!(
            version_of("ffmpeg version 6.1.1-3ubuntu5 Copyright (c) 2000-2023\nbuilt with"),
            "ffmpeg 6.1.1-3ubuntu5"
        );
        assert_eq!(version_of("odd"), "odd");
    }
}
