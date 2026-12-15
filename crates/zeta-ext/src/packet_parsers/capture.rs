//! A packet file a `pcap` test case names: classical pcap, or pcapng of one section and
//! one interface, told apart by the first four bytes. A file of anything else is refused
//! with the reason. The link type is the number the file's own header carries; the
//! checker compares it with the case's, and the replayer serves the packets as a classic
//! pcap stream.

use zeta_core::pcapng;

use super::pcap;

/// The pcapng Section Header Block's first four bytes, little- or big-endian.
const PCAPNG: [u8; 4] = [0x0a, 0x0d, 0x0d, 0x0a];

/// A packet file as a case reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Capture {
    /// The link-type number the file's own header carries.
    pub link_type: u16,
    /// Each packet's bytes, in file order.
    pub packets: Vec<Vec<u8>>,
}

/// The packet file `bytes`: classic pcap by [`pcap::read_file`], pcapng (one section,
/// one interface) by [`pcapng::read`], anything else refused with what it was.
pub fn read(bytes: &[u8]) -> Result<Capture, String> {
    if bytes.starts_with(&PCAPNG) {
        let (link_type, packets) = pcapng::read(bytes).map_err(|e| format!("pcapng: {e}"))?;
        return Ok(Capture {
            link_type,
            packets: packets.into_iter().map(|p| p.data).collect(),
        });
    }
    let (link_type, packets) =
        pcap::read_file(bytes).map_err(|e| format!("not a pcap or pcapng file: {e}"))?;
    Ok(Capture { link_type, packets })
}

#[cfg(test)]
mod tests {
    use super::*;
    use zeta_core::stream::LinkType;

    /// A classic pcap file of `link` with `packets`, little-endian.
    fn classic(link: u16, packets: &[&[u8]]) -> Vec<u8> {
        let mut f = Vec::new();
        f.extend_from_slice(&0xa1b2_c3d4u32.to_le_bytes());
        f.extend_from_slice(&2u16.to_le_bytes());
        f.extend_from_slice(&4u16.to_le_bytes());
        f.extend_from_slice(&0i32.to_le_bytes());
        f.extend_from_slice(&0u32.to_le_bytes());
        f.extend_from_slice(&262_144u32.to_le_bytes());
        f.extend_from_slice(&u32::from(link).to_le_bytes());
        for p in packets {
            f.extend_from_slice(&0u32.to_le_bytes());
            f.extend_from_slice(&0u32.to_le_bytes());
            f.extend_from_slice(&(p.len() as u32).to_le_bytes());
            f.extend_from_slice(&(p.len() as u32).to_le_bytes());
            f.extend_from_slice(p);
        }
        f
    }

    #[test]
    fn a_classic_pcap_file_reads_its_link_type_and_packets() {
        let f = classic(147, &[&[1, 2, 3, 4], &[5]]);
        assert_eq!(
            read(&f).unwrap(),
            Capture {
                link_type: 147,
                packets: vec![vec![1, 2, 3, 4], vec![5]],
            }
        );
    }

    #[test]
    fn a_one_interface_pcapng_file_reads_alike() {
        let mut f = Vec::new();
        pcapng::header(&mut f, LinkType::from_number(105));
        pcapng::packet(&mut f, 1_700_000_000_000_000_000, &[7, 8, 9], "");
        pcapng::packet(&mut f, 1_700_000_001_000_000_000, &[10], "");
        let got = read(&f).unwrap();
        assert_eq!(got.link_type, 105);
        assert_eq!(got.packets, vec![vec![7, 8, 9], vec![10]]);
    }

    #[test]
    fn anything_else_is_refused_with_the_reason() {
        let e = read(b"\x89PNG\r\n\x1a\n").unwrap_err();
        assert!(e.contains("not a pcap or pcapng file"), "{e}");
        assert!(e.contains("magic"), "{e}");
    }

    #[test]
    fn a_second_section_header_is_refused() {
        let mut f = Vec::new();
        pcapng::header(&mut f, LinkType::from_number(105));
        pcapng::header(&mut f, LinkType::from_number(105));
        let e = read(&f).unwrap_err();
        assert!(e.starts_with("pcapng: "), "{e}");
        assert!(e.contains("one section"), "{e}");
    }

    /// One section header, two interface blocks (a 24-byte little-endian IDB, its two
    /// lengths included): one file may hold one interface only.
    #[test]
    fn a_second_interface_block_in_one_section_is_refused() {
        let mut f = Vec::new();
        pcapng::header(&mut f, LinkType::from_number(105));
        let mut idb = Vec::new();
        idb.extend_from_slice(&1u32.to_le_bytes());
        idb.extend_from_slice(&24u32.to_le_bytes());
        idb.extend_from_slice(&105u16.to_le_bytes());
        idb.extend_from_slice(&0u16.to_le_bytes());
        idb.extend_from_slice(&0u32.to_le_bytes());
        idb.extend_from_slice(&[0, 0, 0, 0]);
        idb.extend_from_slice(&24u32.to_le_bytes());
        f.extend_from_slice(&idb);
        let e = read(&f).unwrap_err();
        assert!(e.starts_with("pcapng: "), "{e}");
        assert!(e.contains("one interface"), "{e}");
        assert!(!e.contains("one section"), "{e}");
    }
}
