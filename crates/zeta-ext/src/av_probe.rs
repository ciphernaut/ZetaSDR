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

async fn probe(path: &Path) -> Result<HashSet<String>, String> {
    let _version = listing(path, "-version").await?;
    let names = |s: String| -> HashSet<String> {
        s.lines()
            .filter_map(|l| l.split_whitespace().nth(1))
            .flat_map(|s| s.split(','))
            .map(str::to_owned)
            .collect()
    };
    let decoders = names(listing(path, "-decoders").await?);
    for (flag, required) in [
        ("-demuxers", &["mpegts"][..]),
        // `mpjpeg` carries the thumbnails.
        ("-muxers", &["mp4", "mov", "mpjpeg"][..]),
        ("-encoders", &["mjpeg", "pcm_s16le"][..]),
        ("-filters", &["scale", "yadif"][..]),
    ] {
        let found = names(listing(path, flag).await?);
        if let Some(missing) = required.iter().find(|n| !found.contains(**n)) {
            return Err(format!("ffmpeg {flag} lacks {missing}"));
        }
    }
    Ok(decoders)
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
