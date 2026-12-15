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
use std::path::PathBuf;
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
const PACE: Duration = Duration::from_millis(5);

/// The classic pcap link type field's snaplen, as a program's packet output reads it.
const SNAPLEN: u32 = 262_144;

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
    let (mut sock, _) = listener
        .accept()
        .map_err(|e| format!("accepting the packet connection: {e}"))?;
    let deadline = Instant::now() + HOLD_MAX;
    while !args.release.is_file() {
        if Instant::now() >= deadline {
            return Err(format!(
                "the rider did not attach within {} s: {} was never written",
                HOLD_MAX.as_secs(),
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
    loop {
        std::thread::sleep(Duration::from_secs(1));
    }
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
