//! The programme clock: the PCR of the transport, watched for a step back.

/// A PCR step back of more than this (100 ms at 90 kHz) restarts the programs.
const BACK_STEP: u64 = 9_000;
pub(super) const PACKET: usize = 188;

/// The 90 kHz base of a transport packet's PCR, with its PID; `None` when it carries none.
fn pcr(packet: &[u8]) -> Option<(u16, u64)> {
    if packet.len() < 12 || packet[0] != 0x47 || packet[3] & 0x20 == 0 {
        return None;
    }
    if packet[4] < 7 || packet[5] & 0x10 == 0 {
        return None;
    }
    let pid = u16::from_be_bytes([packet[1] & 0x1f, packet[2]]);
    let base = (u64::from(packet[6]) << 25)
        | (u64::from(packet[7]) << 17)
        | (u64::from(packet[8]) << 9)
        | (u64::from(packet[9]) << 1)
        | (u64::from(packet[10]) >> 7);
    Some((pid, base))
}

/// Whether the clock stepped back from `last` to `next` by more than [`BACK_STEP`]: a looping
/// source, a multiplex restart or the 33-bit wrap. A forward step is not one.
fn stepped_back(last: u64, next: u64) -> bool {
    next + BACK_STEP < last
}

/// Watches the PCR of the first PID that carries one.
#[derive(Default)]
pub(super) struct ClockWatch {
    pid: Option<u16>,
    last: Option<u64>,
}

impl ClockWatch {
    /// The index of the first packet in `data` whose PCR steps back from the one before.
    pub(super) fn back_step(&mut self, data: &[u8]) -> Option<usize> {
        for (i, packet) in data.chunks_exact(PACKET).enumerate() {
            let Some((pid, base)) = pcr(packet) else {
                continue;
            };
            if *self.pid.get_or_insert(pid) != pid {
                continue;
            }
            if self
                .last
                .replace(base)
                .is_some_and(|last| stepped_back(last, base))
            {
                return Some(i);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A packet on `pid` with an adaptation field: `pcr` (90 kHz) when given, else flags 0.
    fn packet(pid: u16, pcr: Option<u64>) -> [u8; PACKET] {
        let mut p = [0xff; PACKET];
        p[..4].copy_from_slice(&[0x47, (pid >> 8) as u8, pid as u8, 0x30]);
        p[4] = 7;
        p[5] = 0;
        if let Some(base) = pcr {
            p[5] = 0x10;
            p[6] = (base >> 25) as u8;
            p[7] = (base >> 17) as u8;
            p[8] = (base >> 9) as u8;
            p[9] = (base >> 1) as u8;
            p[10] = ((base & 1) << 7) as u8 | 0x7e;
            p[11] = 0;
        }
        p
    }

    #[test]
    fn a_packet_with_a_pcr_gives_it() {
        let base = (1 << 33) - 3;
        assert_eq!(pcr(&packet(0x100, Some(base))), Some((0x100, base)));
        assert_eq!(pcr(&packet(0x100, Some(90_000))), Some((0x100, 90_000)));
    }

    #[test]
    fn a_packet_without_a_pcr_gives_none() {
        // Payload only.
        let mut p = packet(0x100, None);
        p[3] = 0x10;
        assert_eq!(pcr(&p), None);
        // An adaptation field without the PCR flag.
        assert_eq!(pcr(&packet(0x100, None)), None);
        // An adaptation field too short to hold one.
        let mut p = packet(0x100, Some(5));
        p[4] = 1;
        assert_eq!(pcr(&p), None);
    }

    fn stream(pcrs: &[u64]) -> Vec<u8> {
        pcrs.iter()
            .flat_map(|&b| {
                let mut v = packet(0x100, Some(b)).to_vec();
                v.extend_from_slice(&packet(0x101, None));
                v
            })
            .collect()
    }

    #[test]
    fn a_backward_step_is_found_at_its_packet() {
        let mut watch = ClockWatch::default();
        // 4 s, then back to the start: the loop of a source.
        let data = stream(&[126_000, 360_000, 486_000, 126_000, 130_000]);
        assert_eq!(watch.back_step(&data), Some(6));
        // From the step on, the clock runs forward again.
        assert_eq!(watch.back_step(&data[6 * PACKET..]), None);
    }

    #[test]
    fn a_wrap_is_a_backward_step() {
        let mut watch = ClockWatch::default();
        let top = 1 << 33;
        assert_eq!(
            watch.back_step(&stream(&[top - 9_000, top - 4_500, 1_000])),
            Some(4)
        );
        assert!(stepped_back(top - 1, 0));
    }

    #[test]
    fn a_forward_step_or_jitter_is_not() {
        let mut watch = ClockWatch::default();
        // Ten seconds forward, then a step back of under 100 ms.
        assert_eq!(
            watch.back_step(&stream(&[0, 900_000, 895_000, 905_000])),
            None
        );
        assert!(!stepped_back(9_000, 0));
        assert!(stepped_back(9_001, 0));
    }

    #[test]
    fn only_the_first_clock_pid_is_watched() {
        let mut watch = ClockWatch::default();
        let mut data = packet(0x100, Some(900_000)).to_vec();
        data.extend_from_slice(&packet(0x200, Some(0)));
        data.extend_from_slice(&packet(0x100, Some(903_600)));
        assert_eq!(watch.back_step(&data), None);
    }
}
