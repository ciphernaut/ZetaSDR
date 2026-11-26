//! MPEG transport programme tables, shared by multiplex discovery and service selection.
use std::collections::{BTreeMap, HashMap};

use serde::Serialize;

pub const PACKET: usize = 188;

pub fn pid(packet: &[u8; PACKET]) -> u16 {
    u16::from_be_bytes([packet[1] & 0x1f, packet[2]])
}

fn number(bytes: &[u8]) -> u16 {
    u16::from_be_bytes([bytes[0], bytes[1]])
}

pub fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = u32::MAX;
    for &byte in bytes {
        crc ^= u32::from(byte) << 24;
        for _ in 0..8 {
            crc = (crc << 1)
                ^ if crc & 0x8000_0000 == 0 {
                    0
                } else {
                    0x04c1_1db7
                };
        }
    }
    crc
}

#[derive(Default)]
struct Sections {
    partial: Vec<u8>,
    cc: Option<u8>,
}

impl Sections {
    fn append(&mut self, mut bytes: &[u8], many: bool, out: &mut Vec<Vec<u8>>) {
        while !bytes.is_empty() {
            if self.partial.is_empty() && bytes[0] == 0xff {
                break;
            }
            let needed = if self.partial.len() < 3 {
                3 - self.partial.len()
            } else {
                let size = 3 + usize::from(number(&self.partial[1..]) & 0xfff);
                if !(12..=1024).contains(&size) {
                    self.partial.clear();
                    return;
                }
                size - self.partial.len()
            };
            let take = needed.min(bytes.len());
            self.partial.extend_from_slice(&bytes[..take]);
            bytes = &bytes[take..];
            if self.partial.len() >= 3
                && self.partial.len() == 3 + usize::from(number(&self.partial[1..]) & 0xfff)
            {
                let section = std::mem::take(&mut self.partial);
                if section.len() >= 12
                    && section[1] & 0x80 != 0
                    && section[5] & 1 != 0
                    && crc32(&section) == 0
                {
                    out.push(section);
                }
                if !many {
                    return;
                }
            }
        }
    }

    fn feed(&mut self, p: &[u8; PACKET]) -> Vec<Vec<u8>> {
        let mut out = vec![];
        if p[1] & 0x80 != 0 {
            *self = Self::default();
            return out;
        }
        if p[3] & 0x20 != 0 && p[4] > 0 && p[5] & 0x80 != 0 {
            *self = Self::default();
        }
        if p[3] & 0x10 == 0 {
            return out;
        }
        let cc = p[3] & 15;
        if self.cc == Some(cc) {
            return out;
        }
        if self.cc.is_some_and(|old| cc != (old + 1) % 16) {
            self.partial.clear();
        }
        self.cc = Some(cc);
        let offset = if p[3] & 0x20 == 0 {
            4
        } else {
            5 + usize::from(p[4])
        };
        let Some(payload) = p.get(offset..) else {
            self.partial.clear();
            return out;
        };
        if p[1] & 0x40 == 0 {
            if !self.partial.is_empty() {
                self.append(payload, false, &mut out);
            }
        } else if let Some((&pointer, rest)) = payload.split_first() {
            let Some((tail, sections)) = rest.split_at_checked(usize::from(pointer)) else {
                self.partial.clear();
                return out;
            };
            if !self.partial.is_empty() {
                self.append(tail, false, &mut out);
            }
            self.partial.clear();
            self.append(sections, true, &mut out);
        }
        out
    }
}

#[derive(Default)]
struct Version {
    header: Option<(u16, u8, u8)>,
    pieces: BTreeMap<u8, Vec<u8>>,
}

impl Version {
    fn update(&mut self, s: Vec<u8>) -> bool {
        let key = (number(&s[3..]), s[5] >> 1 & 31, s[7]);
        if s[6] > s[7] {
            return false;
        }
        if self.header != Some(key) {
            self.header = Some(key);
            self.pieces.clear();
        }
        if self.pieces.get(&s[6]) == Some(&s) {
            return false;
        }
        self.pieces.insert(s[6], s);
        self.pieces.len() == usize::from(key.2) + 1
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Elementary {
    pub pid: u16,
    pub codec: String,
    pub language: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Service {
    pub id: u16,
    pub name: String,
    pub provider: String,
    pub kind: String,
    pub scrambled: bool,
    pub video: Option<Elementary>,
    pub audio: Vec<Elementary>,
    pub subtitles: Vec<String>,
    pub same_as: Option<u16>,
    pub pmt_pid: u16,
    pub pcr_pid: u16,
    pub pids: Vec<u16>,
}

#[derive(Default)]
pub struct Tables {
    sections: HashMap<u16, Sections>,
    tables: HashMap<(u16, u16), Version>,
    pat: BTreeMap<u16, u16>,
    programs: HashMap<u16, Service>,
    names: HashMap<u16, (String, String, bool)>,
    pub network_id: Option<u16>,
    transport_id: Option<u16>,
    sdt_id: Option<u16>,
}

fn descriptors(mut data: &[u8]) -> impl Iterator<Item = (u8, &[u8])> {
    std::iter::from_fn(move || {
        let (&tag, rest) = data.split_first()?;
        let (&size, rest) = rest.split_first()?;
        let (desc, rest) = rest.split_at_checked(usize::from(size))?;
        data = rest;
        Some((tag, desc))
    })
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes.strip_prefix(&[0x15]).unwrap_or(bytes)).into_owned()
}

impl Tables {
    /// Discard incomplete sections at a discontinuity. Keep the last complete service list.
    pub fn gap(&mut self) {
        self.sections.clear();
        self.tables.clear();
    }

    pub fn feed(&mut self, p: &[u8; PACKET]) -> bool {
        let id = pid(p);
        if id != 0 && id != 17 && !self.pat.values().any(|&v| v == id) {
            return false;
        }
        let mut changed = false;
        for s in self.sections.entry(id).or_default().feed(p) {
            let ext = number(&s[3..]);
            if !matches!((id, s[0]), (0, 0) | (17, 0x42))
                && !(s[0] == 2 && self.pat.get(&ext) == Some(&id))
            {
                continue;
            }
            let key = (id, if id == 0 || id == 17 { 0 } else { ext });
            let table = self.tables.entry(key).or_default();
            if !table.update(s) {
                continue;
            }
            let sections = table.pieces.values();
            if id == 0 {
                let mut pat = BTreeMap::new();
                for s in sections {
                    for entry in s[8..s.len() - 4].chunks_exact(4) {
                        let program = number(entry);
                        if program != 0 {
                            pat.insert(program, number(&entry[2..]) & 0x1fff);
                        }
                    }
                }
                if self.transport_id != Some(ext) {
                    self.programs.clear();
                }
                self.transport_id = Some(ext);
                self.programs
                    .retain(|id, service| pat.get(id) == Some(&service.pmt_pid));
                self.pat = pat;
                self.tables.retain(|&(pid, prog), _| {
                    pid == 0 || pid == 17 || self.pat.get(&prog) == Some(&pid)
                });
            } else if id == 17 {
                let mut names = HashMap::new();
                for s in sections {
                    if s.len() < 15 {
                        continue;
                    }
                    self.network_id = Some(number(&s[8..]));
                    let mut entries = &s[11..s.len() - 4];
                    while entries.len() >= 5 {
                        let service = number(entries);
                        let scrambled = entries[3] & 0x10 != 0;
                        let size = usize::from(number(&entries[3..]) & 0xfff);
                        let Some((desc, next)) = entries[5..].split_at_checked(size) else {
                            break;
                        };
                        entries = next;
                        let mut names_for_service = (String::new(), String::new(), scrambled);
                        for (_, d) in descriptors(desc).filter(|(t, _)| *t == 0x48) {
                            if d.len() < 3 {
                                continue;
                            }
                            if let Some((provider, tail)) =
                                d[2..].split_at_checked(usize::from(d[1]))
                                && let Some((&n, rest)) = tail.split_first()
                                && let Some(name) = rest.get(..usize::from(n))
                            {
                                names_for_service = (text(name), text(provider), scrambled);
                            }
                        }
                        names.insert(service, names_for_service);
                    }
                }
                self.names = names;
                self.sdt_id = Some(ext);
            } else {
                let mut service = Service {
                    id: ext,
                    name: String::new(),
                    provider: String::new(),
                    kind: "data".into(),
                    scrambled: false,
                    video: None,
                    audio: vec![],
                    subtitles: vec![],
                    same_as: None,
                    pmt_pid: id,
                    pcr_pid: 0x1fff,
                    pids: vec![],
                };
                for s in sections {
                    if !read_pmt(&mut service, s) {
                        return changed;
                    }
                }
                service.pids.sort_unstable();
                self.programs.insert(ext, service);
            }
            changed = true;
        }
        changed
    }

    pub fn program(&self, id: u16) -> Option<&Service> {
        self.programs.get(&id)
    }

    pub fn scrambled(&self, id: u16) -> bool {
        self.names.get(&id).is_some_and(|entry| entry.2)
    }

    pub fn pat_entry(&self, id: u16) -> Option<(u16, u8, u16)> {
        Some((
            self.transport_id?,
            self.tables.get(&(0, 0))?.header?.1,
            *self.pat.get(&id)?,
        ))
    }

    pub fn services(&self) -> Option<Vec<Service>> {
        if self.transport_id.is_none() || self.transport_id != self.sdt_id {
            return None;
        }
        let mut list = Vec::<Service>::new();
        for id in self.pat.keys() {
            let mut s = self.programs.get(id)?.clone();
            if let Some((name, provider, scrambled)) = self.names.get(id) {
                s.name.clone_from(name);
                s.provider.clone_from(provider);
                s.scrambled |= scrambled;
            }
            s.same_as = list.iter().find(|v| v.pids == s.pids).map(|v| v.id);
            list.push(s);
        }
        Some(list)
    }
}

fn read_pmt(s: &mut Service, section: &[u8]) -> bool {
    if section.len() < 16 {
        return false;
    }
    s.pcr_pid = number(&section[8..]) & 0x1fff;
    let data = &section[12..section.len() - 4];
    let Some((desc, mut entries)) =
        data.split_at_checked(usize::from(number(&section[10..]) & 0xfff))
    else {
        return false;
    };
    s.scrambled |= descriptors(desc).any(|(t, _)| t == 9);
    while entries.len() >= 5 {
        let ty = entries[0];
        let pid = number(&entries[1..]) & 0x1fff;
        let size = usize::from(number(&entries[3..]) & 0xfff);
        let Some((desc, rest)) = entries[5..].split_at_checked(size) else {
            return false;
        };
        entries = rest;
        let mut language = None;
        let mut codec = match ty {
            1 => "mpeg1video",
            2 => "mpeg2video",
            0x10 => "mpeg4",
            0x1b => "h264",
            0x24 => "hevc",
            3 | 4 => "mp2",
            15 => "aac",
            17 => "aac_latm",
            0x81 => "ac3",
            _ => "",
        };
        for (tag, d) in descriptors(desc) {
            match tag {
                9 => s.scrambled = true,
                10 if d.len() >= 3 => language = Some(text(&d[..3])),
                0x6a => codec = "ac3",
                0x7a => codec = "eac3",
                0x56 => s.subtitles.push("teletext".into()),
                0x59 => s.subtitles.push("dvb_subtitle".into()),
                _ => {}
            }
        }
        s.pids.push(pid);
        let stream = Elementary {
            pid,
            codec: codec.to_owned(),
            language,
        };
        if matches!(ty, 1 | 2 | 0x10 | 0x1b | 0x24) {
            s.video.get_or_insert(stream);
            s.kind = "tv".into();
        } else if !codec.is_empty() {
            s.audio.push(stream);
            if s.video.is_none() {
                s.kind = "radio".into();
            }
        }
    }
    entries.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synthetic_multiplex_lists_four_services() {
        let mut tables = Tables::default();
        for p in include_bytes!("../../../modes/fixtures/tv-test.ts").chunks_exact(PACKET) {
            tables.feed(p.try_into().unwrap());
        }
        let services = tables.services().unwrap();
        assert_eq!(services.len(), 4);
        assert_eq!(services[0].name, "ZETA TEST 1");
        assert_eq!(services[0].video.as_ref().unwrap().codec, "h264");
        assert_eq!(services[1].audio[0].codec, "ac3");
        assert_eq!(services[2].kind, "radio");
        assert!(services[3].scrambled);
        assert_eq!(services[3].same_as, Some(1));
    }
}
