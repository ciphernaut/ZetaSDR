//! `kiss_frames`: binary KISS frames read from a socket (`output.via: tcp`), as direwolf's
//! KISS port writes them. A frame is the bytes between two `C0` (FEND) bytes; the framer
//! cuts the stream into frames, and [`parse`] reads one with the `kiss` parser's rules
//! (`kiss::parse_frame`), so the two give the same event for the same frame.
//!
//! A frame is bounded: more than [`MAX_FRAME`] bytes since the last FEND are dropped up to
//! the next FEND and counted ([`Framer::oversize`]), so an unterminated stream cannot grow
//! the buffer. The bytes before the first FEND are not a frame and are dropped. A partial
//! frame at the end of the stream is dropped; a complete one is delivered.

use serde_json::Value;
use std::io;
use tokio::io::{AsyncBufRead, AsyncBufReadExt};

use crate::parsers::kiss;

const FEND: u8 = 0xC0;

/// The most bytes one frame may hold between its FENDs.
pub const MAX_FRAME: usize = 4096;

/// Cuts a byte stream into KISS frames. Its state is what a read leaves for the next, so a
/// read cancelled part way loses no bytes already taken into `out`.
#[derive(Default)]
pub struct Framer {
    /// A FEND has been seen: bytes before it are not a frame.
    synced: bool,
    /// The frame in hand is over [`MAX_FRAME`]: its bytes are dropped up to the next FEND.
    dropping: bool,
    oversize: u64,
}

impl Framer {
    /// Frames dropped for being over [`MAX_FRAME`] so far.
    pub fn oversize(&self) -> u64 {
        self.oversize
    }

    /// The next frame's bytes (without its FENDs) into `out`, `true`; `false` at the end of
    /// the input, with `out` empty and a partial frame dropped. Empty frames (two FENDs
    /// together) are passed over. An oversize frame returns `true` with `out` empty when its
    /// end is read, so the caller sees its count then; one cut short by the end of the input
    /// is counted and returns `false`.
    pub async fn next_frame<R: AsyncBufRead + Unpin + ?Sized>(
        &mut self,
        r: &mut R,
        out: &mut Vec<u8>,
    ) -> io::Result<bool> {
        loop {
            let buf = match r.fill_buf().await {
                Ok(buf) => buf,
                Err(e) => {
                    // A frame cut short by an error is not one.
                    out.clear();
                    return Err(e);
                }
            };
            if buf.is_empty() {
                // The input ends inside an oversize frame: it is dropped and counted.
                if std::mem::take(&mut self.dropping) {
                    self.oversize += 1;
                }
                out.clear();
                return Ok(false);
            }
            let fend = buf.iter().position(|&b| b == FEND);
            let body = &buf[..fend.unwrap_or(buf.len())];
            // Bytes are kept only from a frame that has begun, and up to the bound.
            if self.synced && !self.dropping {
                if out.len() + body.len() > MAX_FRAME {
                    self.dropping = true;
                    out.clear();
                } else {
                    out.extend_from_slice(body);
                }
            }
            let take = fend.map_or(buf.len(), |i| i + 1);
            r.consume(take);
            if fend.is_none() {
                continue;
            }
            let was_synced = std::mem::replace(&mut self.synced, true);
            let dropped = std::mem::take(&mut self.dropping);
            if !was_synced {
                // Before the first FEND: not a frame.
                out.clear();
                continue;
            }
            if dropped {
                // Returned now, empty, so the count is seen before the next frame.
                self.oversize += 1;
                out.clear();
                return Ok(true);
            }
            if out.is_empty() {
                // Two FENDs together.
                continue;
            }
            return Ok(true);
        }
    }
}

/// The fields of the KISS data frame `frame` (its bytes between FENDs, the command byte
/// first), read as the `kiss` parser reads a hex line; `None` for one it cannot read.
pub fn parse(frame: &[u8]) -> Option<Value> {
    kiss::parse_frame(frame)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::BufReader;
    use zeta_dsp::fixtures::ax25_ui_frame;

    /// Frames cut from `bytes` through a reader of `cap`-byte reads, until the end.
    async fn frames(bytes: &[u8], cap: usize) -> (Vec<Vec<u8>>, u64) {
        let mut r = BufReader::with_capacity(cap, bytes);
        let mut f = Framer::default();
        let mut out = Vec::new();
        let mut got = Vec::new();
        while f.next_frame(&mut r, &mut out).await.unwrap() {
            // An oversize frame's read returns an empty unit, so the count is known at once.
            if !out.is_empty() {
                got.push(std::mem::take(&mut out));
            }
        }
        (got, f.oversize())
    }

    #[tokio::test]
    async fn one_frame_between_two_fends() {
        let (got, _) = frames(&[0xC0, 0x00, 0xAA, 0xBB, 0xC0], 64).await;
        assert_eq!(got, [vec![0x00, 0xAA, 0xBB]]);
    }

    #[tokio::test]
    async fn two_frames_in_one_read() {
        let (got, _) = frames(&[0xC0, 0x00, 0x01, 0xC0, 0x00, 0x02, 0xC0], 64).await;
        assert_eq!(got, [vec![0x00, 0x01], vec![0x00, 0x02]]);
    }

    #[tokio::test]
    async fn a_frame_split_across_reads_is_one_frame() {
        let bytes = [0xC0, 0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0xC0];
        for cap in 1..=bytes.len() {
            let (got, _) = frames(&bytes, cap).await;
            assert_eq!(got, [vec![0x00, 1, 2, 3, 4, 5]], "read size {cap}");
        }
    }

    #[tokio::test]
    async fn escapes_are_kept_for_the_parser_to_undo() {
        // The payload `C0 DB` is sent as `DB DC DB DD`; the framer leaves it as sent.
        let (got, _) = frames(&[0xC0, 0x00, 0xDB, 0xDC, 0xDB, 0xDD, 0xC0], 64).await;
        assert_eq!(got, [vec![0x00, 0xDB, 0xDC, 0xDB, 0xDD]]);
    }

    #[tokio::test]
    async fn garbage_before_the_first_fend_is_dropped() {
        let (got, _) = frames(&[0x11, 0x22, 0x33, 0xC0, 0x00, 0x07, 0xC0], 64).await;
        assert_eq!(got, [vec![0x00, 0x07]]);
    }

    #[tokio::test]
    async fn back_to_back_fends_make_no_frame() {
        let (got, _) = frames(&[0xC0, 0xC0, 0xC0, 0x00, 0x09, 0xC0, 0xC0], 64).await;
        assert_eq!(got, [vec![0x00, 0x09]]);
    }

    #[tokio::test]
    async fn an_unterminated_flood_is_dropped_and_counted_and_the_next_frame_reads() {
        let mut bytes = vec![0xC0];
        bytes.extend(std::iter::repeat_n(0x55u8, 10_000));
        bytes.extend([0xC0, 0x00, 0x42, 0xC0]);
        let (got, oversize) = frames(&bytes, 512).await;
        assert_eq!(got, [vec![0x00, 0x42]]);
        assert_eq!(oversize, 1);
    }

    #[tokio::test]
    async fn an_oversize_frame_cut_by_the_end_of_input_is_counted() {
        let mut bytes = vec![0xC0];
        bytes.extend(std::iter::repeat_n(0x55u8, 5000));
        let (got, oversize) = frames(&bytes, 512).await;
        assert!(got.is_empty());
        assert_eq!(
            oversize, 1,
            "the frame cut short by the end is dropped and counted"
        );
    }

    #[tokio::test]
    async fn an_oversize_frame_ends_its_read_so_its_count_is_known_at_once() {
        let mut bytes = vec![0xC0];
        bytes.extend(std::iter::repeat_n(0x55u8, 5000));
        bytes.extend([0xC0, 0x00, 0x42, 0xC0]);
        let mut r = BufReader::new(&bytes[..]);
        let mut f = Framer::default();
        let mut out = Vec::new();
        // The read that drops the frame returns now, empty, and does not wait for the next
        // frame: a socket that goes idle after the frame's FEND must still show the count.
        assert!(f.next_frame(&mut r, &mut out).await.unwrap());
        assert!(out.is_empty(), "{out:?}");
        assert_eq!(f.oversize(), 1);
    }

    #[tokio::test]
    async fn a_complete_last_frame_is_delivered_and_a_partial_one_dropped() {
        let (got, _) = frames(&[0xC0, 0x00, 0x01, 0xC0, 0x00, 0x02], 64).await;
        assert_eq!(got, [vec![0x00, 0x01]]);
    }

    /// `frame` as a KISS data frame on port 0 on the wire: FENDs around it, its `C0` and `DB`
    /// escaped.
    fn kiss_stream(frame: &[u8]) -> Vec<u8> {
        let mut k = vec![FEND, 0x00];
        for &b in frame {
            match b {
                0xC0 => k.extend([0xDB, 0xDC]),
                0xDB => k.extend([0xDB, 0xDD]),
                b => k.push(b),
            }
        }
        k.push(FEND);
        k
    }

    /// `bytes` as the `kiss` parser reads them: hex, spaces allowed.
    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02X} ")).collect()
    }

    #[tokio::test]
    async fn a_frame_reads_the_same_as_the_text_parser_reads_its_hex() {
        let with_fcs = ax25_ui_frame(
            "VK3ZET-9",
            "APZETA",
            &["WIDE1-1"],
            b"!3745.00S/14458.00E>zeta\xC0",
        );
        // As a TNC sends it: without the FCS, and with it.
        for frame in [&with_fcs[..], &with_fcs[..with_fcs.len() - 2]] {
            let stream = kiss_stream(frame);
            let text = kiss::parse(&hex(&stream)).expect("the text parser reads it");
            let (got, _) = frames(&stream, 64).await;
            assert_eq!(got.len(), 1);
            assert_eq!(parse(&got[0]), Some(text));
        }
    }

    #[test]
    fn a_frame_on_another_command_reads_nothing() {
        // Command 0x01 (TX delay), not a data frame.
        assert_eq!(parse(&[0x01, 0x00]), None);
    }
}
