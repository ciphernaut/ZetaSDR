//! Decode one programme with an operator-installed FFmpeg process.
use crate::proc;
use async_trait::async_trait;
use schemars::JsonSchema;
use serde::Deserialize;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;
use zeta_core::ops::{PictureRate, ServicePicture};
use zeta_core::stage::{Backend, Stage, StageContext, StageError, StageSpec};
use zeta_core::stream::{Frame, Payload, StreamBus, VideoFormat};
use zeta_core::types::{Hz, Provenance, StreamId, StreamKind};

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Params {
    service: u16,
    name: String,
    video: bool,
    audio_pid: Option<u16>,
    picture: Option<ServicePicture>,
}

pub struct AvDecodeStage(StageSpec);

impl Default for AvDecodeStage {
    fn default() -> Self {
        Self(StageSpec {
            kind: "av_decode",
            inputs: vec![StreamKind::Ts],
            outputs: vec![StreamKind::Video, StreamKind::Audio, StreamKind::Event],
            params_schema: schemars::schema_for!(Params),
        })
    }
}

fn jpeg_size(jpeg: &[u8]) -> Option<(u32, u32)> {
    if !jpeg.starts_with(&[255, 216]) {
        return None;
    }
    let mut bytes = &jpeg[2..];
    while bytes.len() >= 4 && bytes[0] == 255 {
        let size = usize::from(u16::from_be_bytes([bytes[2], bytes[3]]));
        if size < 2 || size + 2 > bytes.len() {
            return None;
        }
        if matches!(bytes[1], 0xc0..=0xc2) && size >= 8 {
            return Some((
                u32::from(u16::from_be_bytes([bytes[7], bytes[8]])),
                u32::from(u16::from_be_bytes([bytes[5], bytes[6]])),
            ));
        }
        bytes = &bytes[2 + size..];
    }
    None
}

type Clock = Arc<Mutex<Option<Provenance>>>;
async fn pictures(
    stdout: tokio::process::ChildStdout,
    bus: Arc<StreamBus>,
    out: StreamId,
    clock: Clock,
) -> Result<(), String> {
    let mut reader = BufReader::new(stdout);
    let mut line = Vec::new();
    let mut length = None;
    loop {
        line.clear();
        if !proc::read_line(&mut reader, &mut line, 1024)
            .await
            .map_err(|e| e.to_string())?
        {
            return Ok(());
        }
        let header = std::str::from_utf8(&line)
            .map_err(|e| e.to_string())?
            .trim();
        if let Some((field, n)) = header.split_once(':')
            && field.eq_ignore_ascii_case("content-length")
        {
            length = Some(n.trim().parse::<usize>().map_err(|e| e.to_string())?);
        } else if header.is_empty()
            && let Some(n) = length.take()
        {
            if !(1..=16 * 1024 * 1024).contains(&n) {
                return Err("invalid JPEG length".into());
            }
            let mut bytes = vec![0; n];
            reader
                .read_exact(&mut bytes)
                .await
                .map_err(|e| e.to_string())?;
            let (width, height) = jpeg_size(&bytes).ok_or("invalid JPEG dimensions")?;
            if let Some(prov) = proc::lock(&clock).clone() {
                bus.publish(Frame::new(
                    out.clone(),
                    prov,
                    Payload::Video {
                        width,
                        height,
                        format: VideoFormat::Jpeg,
                        frame: Arc::from(bytes),
                    },
                ));
            }
        }
    }
}
async fn sound(
    listener: TcpListener,
    bus: Arc<StreamBus>,
    out: StreamId,
    clock: Clock,
) -> Result<(), String> {
    let (mut socket, _) = listener.accept().await.map_err(|e| e.to_string())?;
    let mut bytes = [0; 1920];
    loop {
        match socket.read_exact(&mut bytes).await {
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(()),
            Err(e) => return Err(e.to_string()),
        }
        let samples: Vec<_> = bytes
            .chunks_exact(2)
            .map(|s| f32::from(i16::from_le_bytes([s[0], s[1]])) / 32768.)
            .collect();
        if let Some(prov) = proc::lock(&clock).clone() {
            bus.publish(Frame::new(
                out.clone(),
                prov,
                Payload::Audio {
                    sample_rate_hz: Hz(48000),
                    channels: 1,
                    samples: Arc::from(samples),
                },
            ));
        }
    }
}

#[async_trait]
impl Stage for AvDecodeStage {
    fn spec(&self) -> &StageSpec {
        &self.0
    }
    fn backend(&self) -> Backend {
        Backend::Cpu
    }
    fn outputs_for(&self, params: &serde_json::Value) -> Vec<StreamKind> {
        let mut outputs = vec![];
        if params["video"] == true {
            outputs.push(StreamKind::Video);
        }
        if params["audio_pid"].is_number() {
            outputs.push(StreamKind::Audio);
        }
        outputs.push(StreamKind::Event);
        outputs
    }
    async fn run(
        &self,
        params: serde_json::Value,
        mut inputs: Vec<broadcast::Receiver<Frame>>,
        outputs: Vec<StreamId>,
        bus: Arc<StreamBus>,
        cancel: CancellationToken,
        ctx: StageContext,
    ) -> Result<(), StageError> {
        let kinds = self.outputs_for(&params);
        let p: Params =
            serde_json::from_value(params).map_err(|e| StageError::Failed(e.to_string()))?;
        if kinds.len() != outputs.len() {
            return Err(StageError::Failed(
                "av_decode: outputs differ from parameters".into(),
            ));
        }
        let Some(mut input) = inputs.pop() else {
            return Err(StageError::Failed("av_decode needs transport input".into()));
        };
        let executable = proc::find_handler(&["ffmpeg".into()])
            .ok_or_else(|| StageError::Failed("ffmpeg is not installed".into()))?;
        let width = p.picture.as_ref().map_or(640, |s| s.width);
        let mut args = vec![
            "-nostdin",
            "-hide_banner",
            "-loglevel",
            "warning",
            "-threads",
            "1",
        ]
        .into_iter()
        .map(String::from)
        .collect::<Vec<_>>();
        if matches!(p.picture.as_ref().map(|s| &s.rate), Some(PictureRate::Keys)) {
            args.extend(["-skip_frame".into(), "nokey".into()]);
        }
        args.extend(
            [
                "-f",
                "mpegts",
                "-analyzeduration",
                "1000000",
                "-i",
                "pipe:0",
            ]
            .map(String::from),
        );
        if p.video {
            let mut filter = format!("yadif,scale={width}:trunc(ow/dar/2)*2,setsar=1");
            if matches!(p.picture.as_ref().map(|s| &s.rate), Some(PictureRate::Half)) {
                filter.push_str(",select=not(mod(n\\,2))");
            }
            args.extend(["-map".into(), "0:v:0".into(), "-vf".into(), filter]);
            args.extend(
                [
                    "-fps_mode",
                    "vfr",
                    "-c:v",
                    "mjpeg",
                    "-threads",
                    "1",
                    "-q:v",
                    "5",
                    "-f",
                    "mpjpeg",
                    "pipe:1",
                ]
                .map(String::from),
            );
        }
        let listener = if let Some(pid) = p.audio_pid {
            let listener = TcpListener::bind("127.0.0.1:0")
                .await
                .map_err(|e| StageError::Failed(e.to_string()))?;
            let address = listener
                .local_addr()
                .map_err(|e| StageError::Failed(e.to_string()))?;
            args.extend(["-map".into(), format!("0:i:{pid}")]);
            args.extend(
                [
                    "-ac",
                    "1",
                    "-ar",
                    "48000",
                    "-c:a",
                    "pcm_s16le",
                    "-f",
                    "s16le",
                ]
                .map(String::from),
            );
            args.push(format!("tcp://{address}"));
            Some(listener)
        } else {
            None
        };
        let mut child = proc::spawn(
            &executable,
            &args,
            &[],
            proc::Pipes {
                stdin: true,
                stdout: p.video,
            },
        )
        .map_err(|e| StageError::Failed(e.to_string()))?;
        let tail = proc::Tail::default();
        let _stderr = proc::AbortOnDrop(tokio::spawn(proc::copy_stderr(
            "av_decode".into(),
            child.child.stderr.take().unwrap(),
            tail.clone(),
        )));
        let clock: Clock = Arc::default();
        let picture_task = child.child.stdout.take().map(|out| {
            proc::AbortOnDrop(tokio::spawn(pictures(
                out,
                bus.clone(),
                outputs[0].clone(),
                clock.clone(),
            )))
        });
        let sound_task = listener.map(|sock| {
            proc::AbortOnDrop(tokio::spawn(sound(
                sock,
                bus.clone(),
                outputs[usize::from(p.video)].clone(),
                clock.clone(),
            )))
        });
        ctx.note(
            serde_json::json!({"service":{"id":p.service,"name":p.name},"content":"broadcast"}),
        );
        let mut stdin = child.child.stdin.take().unwrap();
        let feed = async {
            loop {
                match input.recv().await {
                    Ok(f) => {
                        if let Payload::Ts { data, .. } = f.payload {
                            *proc::lock(&clock) = Some(f.provenance);
                            stdin
                                .write_all(&data)
                                .await
                                .map_err(|e| StageError::Failed(e.to_string()))?;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => return Ok(()),
                }
            }
        };
        let mut result = tokio::select! {
            _ = cancel.cancelled() => Err(StageError::Cancelled),
            r = feed => r,
            status = child.child.wait() => Err(StageError::Failed(format!("ffmpeg exited ({status:?}): {}",proc::tail_text(&tail)))),
        };
        drop(stdin);
        if result.is_ok() {
            let drain = async {
                let status = child
                    .child
                    .wait()
                    .await
                    .map_err(|e| StageError::Failed(e.to_string()))?;
                if !status.success() {
                    return Err(StageError::Failed(proc::tail_text(&tail)));
                }
                for mut task in [picture_task, sound_task].into_iter().flatten() {
                    (&mut task.0)
                        .await
                        .map_err(|e| StageError::Failed(e.to_string()))?
                        .map_err(StageError::Failed)?;
                }
                Ok(())
            };
            result = tokio::select! {
                _=cancel.cancelled()=>Err(StageError::Cancelled),
                r=tokio::time::timeout(Duration::from_secs(5),drain)=>r.unwrap_or_else(|_|Err(StageError::Failed("ffmpeg timed out draining outputs".into()))),
            };
        }
        proc::reap(&mut child, "av_decode").await;
        result
    }
}
