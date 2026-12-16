//! The replayer a `pcap` test's parent handler runs: it serves a packet file as a
//! classic pcap stream on its packet port and drains the job's IQ input.
//!
//! The checker starts a parent job with a scratch handler entry whose program is the
//! node itself, `zeta pcap-replay`. The replayer holds every packet until `--release`
//! names a file the checker writes once the rider has attached and reads its stream, so
//! no packet is published before a reader is there. Then it writes the file's packets as
//! one classic pcap stream (so both file formats reach the node through its `pcap`
//! parser) and keeps the connection open until the job stops it.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::packet_parsers::capture;

/// How long the replayer holds its packets for the checker's release.
const HOLD_MAX: Duration = Duration::from_secs(60);

/// How often the release file is looked for while holding.
const POLL: Duration = Duration::from_millis(5);

/// The pause between packets once the hold ends. The node's packet bus holds 256 frames
/// (`BUS_CAPACITY`) and a reader that falls behind skips the frames it could not hold, so
/// the whole file must not be written in one burst: a 400-packet case would otherwise lose
/// its first 144. At 5 ms a packet the bus needs 1.28 s with no reader at all before it
/// overflows — far longer than any scheduling stall on the two-CPU host the tests run on,
/// where the rider's own wait for its first event gives it every turn — so the first event
/// is the file's first packet.
///
/// It is also how long a case's feed takes: `modes check` reads the packet count when it
/// opens the file and refuses a case whose replay would outlast its `within_ms`
/// (`zeta::modes_check`).
pub const PACE: Duration = Duration::from_millis(5);

/// The classic pcap link type field's snaplen, as a program's packet output reads it.
const SNAPLEN: u32 = 262_144;

/// The file the replayer writes once it has started and cleared a stale release: the
/// checker waits for it before it writes this run's release, so the replayer cannot take a
/// fresh release for a stale one and remove it.
pub fn ready_path(release: &Path) -> PathBuf {
    release.with_extension("ready")
}

/// What `zeta pcap-replay` names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Args {
    /// The packet file: classic pcap, or pcapng of one section and one interface.
    pub file: PathBuf,
    /// The loopback port the node connects to for the job's packet stream.
    pub packet_port: u16,
    /// The file the checker writes once the rider has attached; packets are held until
    /// it exists.
    pub release: PathBuf,
}

/// Run the replayer to its end: it returns only on a failure, since the job stops it by
/// killing it once the check is done.
pub fn run(args: Args) -> Result<(), String> {
    let bytes = std::fs::read(&args.file).map_err(|e| format!("{}: {e}", args.file.display()))?;
    let capture = capture::read(&bytes).map_err(|e| format!("{}: {e}", args.file.display()))?;
    let listener = TcpListener::bind(("127.0.0.1", args.packet_port))
        .map_err(|e| format!("binding 127.0.0.1:{}: {e}", args.packet_port))?;
    // Drain the job's IQ: the packets are all this program gives, and a full pipe would
    // hold the node's input feed.
    std::thread::spawn(|| {
        let mut stdin = std::io::stdin();
        let mut buf = [0u8; 8192];
        while stdin.read(&mut buf).is_ok_and(|n| n > 0) {}
    });
    serve(&args, &capture, listener, HOLD_MAX, &AtomicBool::new(false))
}

/// Serve `capture` on `listener`: accept the node, hold until the release file is
/// written, then write the packets paced and wait until `stop` (the job's kill, which
/// ends this process, in a real run).
fn serve(
    args: &Args,
    capture: &capture::Capture,
    listener: TcpListener,
    hold: Duration,
    stop: &AtomicBool,
) -> Result<(), String> {
    // A release file another run left behind (a check killed with its scratch dir still
    // there) must not pass for this run's permission to send: remove it before this run's
    // ready file exists, and the checker writes its release only after it does.
    let ready = ready_path(&args.release);
    for stale in [&args.release, &ready] {
        match std::fs::remove_file(stale) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("{}: {e}", stale.display())),
        }
    }
    std::fs::write(&ready, b"").map_err(|e| format!("{}: {e}", ready.display()))?;
    let (mut sock, _) = listener
        .accept()
        .map_err(|e| format!("accepting the packet connection: {e}"))?;
    let deadline = Instant::now() + hold;
    while !args.release.is_file() {
        if stop.load(Ordering::Relaxed) {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "the rider did not attach within {} s: {} was never written",
                hold.as_secs(),
                args.release.display()
            ));
        }
        std::thread::sleep(POLL);
    }
    // One record at a time, paced: the node's packet bus holds 256 frames, and a rider
    // that falls behind skips the frames it could not hold (see `PACE`).
    sock.write_all(&pcap_header(capture.link_type))
        .map_err(|e| format!("writing the file header: {e}"))?;
    for (i, p) in capture.packets.iter().enumerate() {
        sock.write_all(&pcap_record(i, p))
            .and_then(|()| sock.flush())
            .map_err(|e| format!("writing packet {}: {e}", i + 1))?;
        if i + 1 < capture.packets.len() {
            std::thread::sleep(PACE);
        }
    }
    // The packets are out; hold the connection open until the job stops the program.
    while !stop.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(10));
    }
    Ok(())
}

/// `packets` as one little-endian classic pcap stream of `link_type`: a file header, then
/// a record each. The pcap parser reads a program's packet output this way.
#[cfg(test)]
fn pcap_stream(link_type: u16, packets: &[Vec<u8>]) -> Vec<u8> {
    let mut f = pcap_header(link_type);
    for (i, p) in packets.iter().enumerate() {
        f.extend_from_slice(&pcap_record(i, p));
    }
    f
}

/// The classic pcap file header of `link_type`, little-endian, microsecond stamps.
fn pcap_header(link_type: u16) -> Vec<u8> {
    let mut f = Vec::new();
    f.extend_from_slice(&0xa1b2_c3d4u32.to_le_bytes());
    f.extend_from_slice(&2u16.to_le_bytes());
    f.extend_from_slice(&4u16.to_le_bytes());
    f.extend_from_slice(&0i32.to_le_bytes());
    f.extend_from_slice(&0u32.to_le_bytes());
    f.extend_from_slice(&SNAPLEN.to_le_bytes());
    f.extend_from_slice(&u32::from(link_type).to_le_bytes());
    f
}

/// Record `i` of `p`: its seconds, microseconds, captured and original lengths, then the
/// bytes.
fn pcap_record(i: usize, p: &[u8]) -> Vec<u8> {
    let mut f = Vec::new();
    f.extend_from_slice(&(i as u32).to_le_bytes());
    f.extend_from_slice(&0u32.to_le_bytes());
    f.extend_from_slice(&(p.len() as u32).to_le_bytes());
    f.extend_from_slice(&(p.len() as u32).to_le_bytes());
    f.extend_from_slice(p);
    f
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    /// A release file left by an earlier run is not this run's permission to send: with
    /// one there before the replayer starts, no packet leaves until a new one is written.
    #[test]
    fn a_stale_release_file_does_not_release_the_packets() {
        let dir = tempfile::tempdir().unwrap();
        let release = dir.path().join("release");
        std::fs::write(&release, b"an earlier run's").unwrap();
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let args = Args {
            file: dir.path().join("unused"),
            packet_port: port,
            release: release.clone(),
        };
        let capture = capture::Capture {
            link_type: 147,
            packets: vec![vec![1, 2, 3]],
        };
        let stop = Arc::new(AtomicBool::new(false));
        let stop_thread = Arc::clone(&stop);
        let thread = std::thread::spawn(move || {
            serve(
                &args,
                &capture,
                listener,
                Duration::from_secs(5),
                &stop_thread,
            )
        });
        let mut sock = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        sock.set_read_timeout(Some(Duration::from_millis(400)))
            .unwrap();
        let mut buf = [0u8; 24];
        let early = sock.read(&mut buf);
        assert!(
            matches!(
                early.as_ref().map_err(std::io::Error::kind),
                Err(std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut)
            ),
            "the stale release let the header out: {early:?}"
        );
        // The stale file is gone and this run's start marker is out, so a release written
        // from now on is this run's.
        let start = Instant::now();
        while !ready_path(&release).is_file() {
            assert!(start.elapsed() < Duration::from_secs(2), "no ready file");
            std::thread::sleep(POLL);
        }
        assert!(!release.exists(), "the stale release is still there");
        // This run's release file frees them.
        std::fs::write(&release, b"").unwrap();
        sock.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        sock.read_exact(&mut buf).unwrap();
        assert_eq!(&buf[..4], &0xa1b2_c3d4u32.to_le_bytes());
        stop.store(true, Ordering::Relaxed);
        thread.join().unwrap().unwrap();
    }

    #[test]
    fn the_stream_is_one_the_pcap_parser_reads_back() {
        use crate::packet_parsers::PacketParser;
        let stream = pcap_stream(147, &[vec![1, 2, 3], vec![4]]);
        let mut parser = crate::packet_parsers::pcap::PcapParser::new(Default::default());
        let got = parser.push(&stream).unwrap();
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].link_type.number(), 147);
        assert_eq!(got[0].data, [1, 2, 3]);
        assert_eq!(got[1].data, [4]);
    }
}
