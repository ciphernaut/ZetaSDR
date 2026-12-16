//! The `remote_id` parser: ASTM F3411 drone Remote ID from the packets a Wi-Fi or
//! Bluetooth job's rider receives.
//!
//! # What a packet holds
//!
//! The rider hands this parser a pcap link type and the record's bytes, so it reads
//! the two link types the parent rows write:
//!
//! - **Link type 127** (`LINKTYPE_IEEE802_11_RADIOTAP`): a radiotap header, then the
//!   802.11 frame. The radiotap header's length is its `it_len`, bytes 2 to 3, little
//!   endian. Only management frames are read (frame control's type 0); the 802.11
//!   header is 24 bytes, 28 when its Order bit is set. Two management frames carry
//!   Remote ID:
//!
//!   - A beacon (subtype 8) or a probe response (5): twelve fixed bytes (timestamp,
//!     beacon interval, capability), then the information elements, walked by their
//!     declared lengths (an id, a length, then that many bytes). A vendor specific
//!     element (id 221) whose first four bytes are the OUI `FA-0B-BC` and the OUI type
//!     `0x0D` carries a one-byte message counter and then a message pack.
//!   - A NAN service discovery frame: a public action frame (management subtype 13,
//!     category 4, action 9) whose body is the Wi-Fi Alliance's OUI `50-6F-9A` and the
//!     NAN type `0x13`, then NAN attributes walked by their declared lengths (an id, a
//!     two-byte little-endian length of the attribute's body, then the attribute's
//!     bytes). The Open Drone ID payload sits in a Service Descriptor
//!     Attribute (id 3) whose service id is the first six bytes of SHA-256's digest of
//!     `"org.opendroneid.remoteid"` (`88-69-19-9D-92-09`): its service info is a
//!     one-byte message counter and then a message pack. A vendor specific attribute
//!     (id 221) with the same OUI and type carries the same, which some stacks emit
//!     instead of the service descriptor; both are read, each bounded by its own
//!     attribute's declared length.
//!
//!   Neither walk looks for the OUI across an element's or an attribute's boundary.
//! - **Link type 251** (`LINKTYPE_BLUETOOTH_LE_LL`): the bare link layer, an access
//!   address and then the LE PDU. **Link type 256**
//!   (`LINKTYPE_BLUETOOTH_LE_LL_WITH_PHDR`) puts the 10-byte pseudo-header (channel,
//!   signal, noise, access-address offenses, reference access address, flags) before
//!   the same. The advertising access address is `0x8E89BED6`. A legacy advertising
//!   PDU's header is two bytes (its type in the low nibble, its length in the second)
//!   and, for ADV_IND, ADV_NONCONN_IND, ADV_SCAN_IND and ADV_SCAN_RSP, a 6-byte
//!   advertiser address and then the advertising data, bounded by the declared length.
//!   The data is a list of `length, type, value` structures; the Remote ID is a Service
//!   Data 16-bit UUID structure (`0x16`) with UUID `0xFFFA` (little endian on the wire),
//!   app code `0x0D`, a one-byte message counter and then exactly one 25-byte message.
//!   A whitened payload is not read; OnAir's packets are dewhitened.
//!
//! # The messages read
//!
//! A Remote ID message is 25 bytes, whatever its type. The first byte is the message
//! type in its high nibble and the protocol version in its low nibble, and every event
//! carries that version as `protocol_version`:
//!
//! - `0x0` Basic ID: byte 1 is the UAS ID type (high nibble) and the UA type (low
//!   nibble); bytes 2 to 21 are the 20-byte ASCII UAS ID, NUL padded.
//! - `0x1` Location/Vector: byte 1's high nibble is the status (0 undeclared, 1 ground,
//!   2 airborne, 3 emergency); its low nibble's bit 2 is the height's type (0 above the
//!   takeoff point, 1 above the ground), bit 1 the direction's east/west segment and
//!   bit 0 the speed's multiplier. Byte 2 is the direction of travel below 180 degrees,
//!   plus 180 when the segment bit is set. Byte 3 is the horizontal speed: quarter
//!   metres per second, or, with the multiplier, 63.75 m/s plus three quarters a step;
//!   0 is a speed and 255 is "not known" only with the multiplier (without it, 255 is
//!   63.75 m/s). Byte 4 is the vertical speed, a signed byte in half metres per second;
//!   63 is "not known". Bytes 5 to 8 are the latitude and 9 to 12 the longitude, signed
//!   little endian in 1e-7 degrees: both zero together is "not known", and a zero on one
//!   axis alone is a valid fix. Bytes
//!   13 to 14, 15 to 16 and 17 to 18 are the pressure altitude, the geodetic altitude
//!   and the height above takeoff or ground, unsigned little endian in half metres from
//!   -1000 m, 0 for "not known". The accuracies, the timestamp and the reserved bytes
//!   are not read. The altitudes keep their half metre, as metres (see [`altitude`]).
//! - `0x4` System: bytes 2 to 5 the operator's latitude and 6 to 9 the longitude, as
//!   the Location message writes a position; bytes 10 to 11 the area count, byte 12
//!   the area radius in 10 m steps, bytes 13 to 14 the area ceiling and 15 to 16 the
//!   area floor, as the altitudes above are written.
//! - `0x5` Operator ID: byte 1 is the operator ID type (0 for the operator's own ID),
//!   bytes 2 to 21 the 20-byte ASCII operator ID, NUL padded.
//! - `0xF` Message pack: a header byte whose type nibble is `0xF`, then a one-byte
//!   message size (25), a one-byte message count (1 to 9), then that many messages. A
//!   pack whose size, count or length is not the spec's is refused whole.
//!
//! Authentication and Self-ID messages are not read, and neither is a message type
//! this build does not know. A truncated element, attribute, pack, message or frame
//! answers nothing: every read is bounds checked.
//!
//! A Wi-Fi beacon and a NAN frame carry a message pack; a Bluetooth legacy
//! advertisement carries one message, since its 31 bytes of advertising data hold no
//! more than the 25-byte message beside the service data structure.
//!
//! # One drone, one subject
//!
//! A Location, System or Operator ID message carries no UAS ID of its own, and a
//! Bluetooth advertisement carries only one message, so a drone's Basic ID often
//! arrives in another packet. The rider keeps the Basic ID it heard from each
//! transmitter — a Wi-Fi frame's source address, or a Bluetooth advertiser's address
//! with its TxAdd bit (public or random) — for a minute after a frame last gave a
//! Remote ID message, at most 256 of them: a Wi-Fi frame resolves a Basic ID anywhere in
//! its own pack before emitting that pack's events, and any later message takes its
//! transmitter's remembered ID. A frame that reads no message does not refresh the
//! memory. The subject is the first Basic ID the transmitter gave, except that a serial
//! number (UAS ID type 1) replaces a session ID once seen and is then kept. One drone's
//! messages therefore all name its UAS ID, two drones on one band stay two subjects,
//! and a message whose transmitter has no known Basic ID yet stays unidentified
//! (`uas_id` null).

use serde_json::{Value, json};
use zeta_core::types::Timestamp;

use super::PacketRider;

/// The parser's name, as a row's `packets` decoder writes it.
pub const NAME: &str = "remote_id";

/// The pcap link type of the Wi-Fi packets: a radiotap header, then 802.11.
pub const LINK_TYPE_WIFI: u16 = 127;
/// The pcap link type of the Bluetooth LE packets: the bare link layer, then the PDU.
pub const LINK_TYPE_BLE: u16 = 251;
/// The pcap link type of the Bluetooth LE packets with a pseudo-header before them.
pub const LINK_TYPE_BLE_WITH_PHDR: u16 = 256;

/// The ASTM F3411 vendor element's OUI and the byte after it that names Remote ID.
const ASTM_OUI: [u8; 3] = [0xFA, 0x0B, 0xBC];
const ASTM_TYPE: u8 = 0x0D;

/// One message is 25 bytes, whatever its type.
const MESSAGE_LEN: usize = 25;
/// The message type, in the header byte's high nibble, of a message pack.
const MESSAGE_PACK: u8 = 0xF;
/// The most messages a pack carries (the spec allows 1 to 9).
const PACK_MAX: usize = 9;

/// A beacon's or probe response's fixed parameters, before its information elements.
const BEACON_FIXED: usize = 12;
/// The information element that holds a vendor's own data.
const VENDOR_ELEMENT: u8 = 221;

/// The Wi-Fi Alliance's OUI and the NAN OUI type, as a public action frame writes them.
const WFA_OUI: [u8; 3] = [0x50, 0x6F, 0x9A];
const NAN_OUI_TYPE: u8 = 0x13;
/// A NAN service discovery frame's category and action.
const PUBLIC_ACTION: u8 = 4;
const NAN_SDF: u8 = 9;
/// The attribute ids read: a service descriptor and a vendor specific attribute.
const SERVICE_DESCRIPTOR: u8 = 0x03;
const VENDOR_ATTRIBUTE: u8 = 0xDD;
/// A NAN attribute's id and two-byte length, which counts the body only.
const ATTRIBUTE_HEADER: usize = 3;
/// Open Drone ID's NAN service id: the first six bytes of SHA-256 of
/// `"org.opendroneid.remoteid"`.
const OSD_SERVICE_ID: [u8; 6] = [0x88, 0x69, 0x19, 0x9D, 0x92, 0x09];
/// A service descriptor's fixed fields, to its service info's length: the service id
/// (6), the instance id, the requestor instance id and the service control.
const SERVICE_DESCRIPTOR_FIXED: usize = 9;
/// The service control bits that say an optional field is present: the binding bitmap,
/// the matching filter, the service response filter and the service info. The fields
/// follow the control in that order.
const BINDING_BITMAP_PRESENT: u8 = 0x40;
const MATCHING_FILTER_PRESENT: u8 = 0x04;
const SERVICE_RESPONSE_FILTER_PRESENT: u8 = 0x08;
const SERVICE_INFO_PRESENT: u8 = 0x10;
/// The binding bitmap is two bytes and has no length byte of its own.
const BINDING_BITMAP_LEN: usize = 2;

/// The advertising channels' access address, as it sits in a packet.
const ACCESS_ADDRESS: [u8; 4] = [0xD6, 0xBE, 0x89, 0x8E];
/// `LINKTYPE_BLUETOOTH_LE_LL_WITH_PHDR`'s pseudo-header.
const PSEUDO_HEADER: usize = 10;
/// A legacy advertising PDU's longest payload: a 6-byte address and 31 data bytes.
const LEGACY_ADVERTISING_MAX: usize = 6 + 31;

/// The parser: one event per Remote ID message, in the order the packets carry them.
///
/// The rider also holds one drone's Basic ID for the transmitters it has heard, so a
/// Location, System or Operator ID message that arrives without a Basic ID of its own
/// still names its drone. A Wi-Fi frame resolves its own pack before it emits anything;
/// a Bluetooth advertisement carries one message, so the Basic ID comes from an earlier
/// advertisement of the same advertiser.
#[derive(Default)]
pub struct RemoteId {
    ids: Vec<KnownId>,
}

/// A transmitter whose Basic ID the rider remembers: the address is the Bluetooth
/// advertiser's or the Wi-Fi frame's source, the link type keeps the two address spaces
/// apart, and `random` is the Bluetooth PDU's TxAdd bit (a random address rather than a
/// public one), which keeps the same six bytes distinct.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Transmitter {
    link_type: u16,
    address: [u8; 6],
    random: bool,
}

/// One remembered Basic ID and when its transmitter was last seen.
struct KnownId {
    transmitter: Transmitter,
    uas_id: String,
    /// Whether the ID is a serial number (UAS ID type 1), which outranks a session ID.
    serial: bool,
    seen_ns: Timestamp,
}

/// How long a Basic ID is remembered without being seen again.
const ID_MEMORY_NS: u64 = 60_000_000_000;
/// The Basic ID's UAS ID type for a serial number, the ID a drone keeps as its subject
/// once it has been seen.
const SERIAL_ID_TYPE: u8 = 1;
/// The most transmitters whose Basic ID a rider remembers at once.
const ID_MEMORY_MAX: usize = 256;

impl RemoteId {
    /// The events of one frame's messages, with the transmitter's UAS ID resolved first:
    /// a Basic ID anywhere in the frame names every message in it, and one remembered
    /// from an earlier frame names the rest. A message whose transmitter has no known ID
    /// yet stays unidentified.
    fn events(&mut self, tx: Transmitter, messages: &[&[u8]], t: Timestamp) -> Vec<Value> {
        if let Some((uas_id, serial)) = subject(messages) {
            self.remember(tx, &uas_id, serial, t);
        }
        let known = self.known(tx, t);
        let events: Vec<Value> = messages
            .iter()
            .filter_map(|m| message(m, known.as_deref()))
            .collect();
        // Only a frame that read a Remote ID message says the transmitter was seen: an
        // empty frame, or one this parser reads nothing from, does not keep its ID alive.
        if !events.is_empty() {
            self.touch(tx, t);
        }
        events
    }

    /// Remember `uas_id` for `tx`, forgetting the entries the memory cannot hold. The
    /// first Basic ID a transmitter gives stays its subject, except that a serial number
    /// replaces a session ID once seen and is then kept; a later ID never flips back.
    fn remember(&mut self, tx: Transmitter, uas_id: &str, serial: bool, t: Timestamp) {
        self.ids.retain(|k| !k.expired(t));
        if let Some(k) = self.ids.iter_mut().find(|k| k.transmitter == tx) {
            if k.serial || !serial {
                return;
            }
            k.uas_id = uas_id.to_string();
            k.serial = serial;
            k.seen_ns = t;
            return;
        }
        self.ids.push(KnownId {
            transmitter: tx,
            uas_id: uas_id.to_string(),
            serial,
            seen_ns: t,
        });
        while self.ids.len() > ID_MEMORY_MAX {
            // The oldest goes: a rider on a busy band keeps the newest drones.
            if let Some((at, _)) = self.ids.iter().enumerate().min_by_key(|(_, k)| k.seen_ns.0) {
                self.ids.remove(at);
            }
        }
    }

    /// The UAS ID `tx` was last seen with, if it is still remembered. Reading it does not
    /// count as seeing the transmitter again.
    fn known(&mut self, tx: Transmitter, t: Timestamp) -> Option<String> {
        self.ids.retain(|k| !k.expired(t));
        self.ids
            .iter()
            .find(|k| k.transmitter == tx)
            .map(|k| k.uas_id.clone())
    }

    /// Refresh `tx`'s entry after a frame that read at least one Remote ID message.
    fn touch(&mut self, tx: Transmitter, t: Timestamp) {
        if let Some(k) = self.ids.iter_mut().find(|k| k.transmitter == tx) {
            k.seen_ns = t;
        }
    }
}

impl KnownId {
    /// Whether this ID has not been seen for the whole span the rider remembers.
    fn expired(&self, t: Timestamp) -> bool {
        t.0.saturating_sub(self.seen_ns.0) >= ID_MEMORY_NS
    }
}

impl PacketRider for RemoteId {
    fn push(&mut self, link_type: u16, bytes: &[u8], t: Timestamp) -> Vec<Value> {
        let (tx, messages) = match link_type {
            LINK_TYPE_WIFI => wifi(bytes),
            LINK_TYPE_BLE => ble(bytes, false),
            LINK_TYPE_BLE_WITH_PHDR => ble(bytes, true),
            _ => return Vec::new(),
        };
        match tx {
            Some(tx) => self.events(tx, &messages, t),
            // A frame with no transmitter address cannot name a drone: its messages stay
            // unidentified rather than borrowing another transmitter's ID.
            None => messages.iter().filter_map(|m| message(m, None)).collect(),
        }
    }
}

/// The transmitter and messages of one Wi-Fi frame: its radiotap header, a management
/// frame's header (the transmitter is its second address), then a beacon's information
/// elements or a NAN frame's attributes.
fn wifi(bytes: &[u8]) -> (Option<Transmitter>, Vec<&[u8]>) {
    let none = (None, Vec::new());
    let Some(frame) = after_radiotap(bytes) else {
        return none;
    };
    let Some(control) = frame.get(..2).map(|c| u16::from_le_bytes([c[0], c[1]])) else {
        return none;
    };
    // Management frames only (frame control's type 0).
    if (control >> 2) & 0x3 != 0 {
        return none;
    }
    let header = if control & 0x8000 != 0 { 28 } else { 24 };
    let Some(body) = frame.get(header..) else {
        return none;
    };
    let found = match (control >> 4) & 0x0F {
        // A beacon (8) and a probe response (5) put the elements after their fixed
        // parameters.
        8 | 5 => match body.get(BEACON_FIXED..) {
            Some(elements) => vendor_elements(elements),
            None => Vec::new(),
        },
        // A NAN service discovery frame is a public action frame.
        13 => nan(body),
        _ => Vec::new(),
    };
    let messages: Vec<&[u8]> = found
        .iter()
        .filter_map(|payload| payload.get(1..)) // past the message counter
        .flat_map(pack)
        .collect();
    (transmitter(LINK_TYPE_WIFI, frame, 10), messages)
}

/// A management frame's transmitter address, its second address, as a [`Transmitter`].
fn transmitter(link_type: u16, frame: &[u8], at: usize) -> Option<Transmitter> {
    let address: [u8; 6] = frame.get(at..at + 6)?.try_into().ok()?;
    Some(Transmitter {
        link_type,
        address,
        random: false,
    })
}

/// The 802.11 frame after `bytes`' radiotap header: its `it_len` (bytes 2 to 3,
/// little endian) is the header's length.
fn after_radiotap(bytes: &[u8]) -> Option<&[u8]> {
    let len = bytes.get(2..4)?;
    let len = usize::from(u16::from_le_bytes([len[0], len[1]]));
    if len < 8 {
        return None;
    }
    bytes.get(len..)
}

/// The payloads of the vendor specific elements that carry Remote ID, in the order they
/// appear, each after its OUI and type (so starting at the message counter).
///
/// An element is an id, a length and that many bytes: the walk uses the declared length,
/// so an OUI that runs across two elements is never seen, and a length past the body's
/// end ends the walk.
fn vendor_elements(elements: &[u8]) -> Vec<&[u8]> {
    let mut out = Vec::new();
    let mut at = 0;
    while let Some(&id) = elements.get(at) {
        let Some(length) = elements.get(at + 1) else {
            break;
        };
        let length = usize::from(*length);
        let Some(end) = at.checked_add(2 + length) else {
            break;
        };
        let Some(element) = elements.get(at + 2..end) else {
            break;
        };
        if id == VENDOR_ELEMENT
            && element.len() >= 4
            && element[..3] == ASTM_OUI
            && element[3] == ASTM_TYPE
        {
            out.push(&element[4..]);
        }
        at = end;
    }
    out
}

/// The payloads of the NAN attributes of a public action frame that carry Remote ID: a
/// service descriptor with Open Drone ID's service id, or a vendor specific attribute
/// with the Wi-Fi Alliance's OUI and the NAN type. Each payload starts at its message
/// counter.
///
/// The body's first six bytes are the frame's own fields: the category, the action, the
/// Wi-Fi Alliance's OUI and the NAN OUI type.
fn nan(body: &[u8]) -> Vec<&[u8]> {
    let Some(fields) = body.get(..6) else {
        return Vec::new();
    };
    if fields[0] != PUBLIC_ACTION
        || fields[1] != NAN_SDF
        || fields[2..5] != WFA_OUI
        || fields[5] != NAN_OUI_TYPE
    {
        return Vec::new();
    }
    let mut out = Vec::new();
    for (id, attribute) in attributes(&body[6..]) {
        let payload = match id {
            SERVICE_DESCRIPTOR => service_info(attribute),
            VENDOR_ATTRIBUTE => attribute
                .get(..4)
                .filter(|f| f[..3] == WFA_OUI && f[3] == NAN_OUI_TYPE)
                .and_then(|_| attribute.get(4..)),
            _ => None,
        };
        if let Some(payload) = payload {
            out.push(payload);
        }
    }
    out
}

/// A NAN frame's attributes: each is an id, a two-byte little-endian length of the
/// attribute's body (the three-byte header is not counted), then the body's bytes. A
/// length longer than what is left ends the walk.
fn attributes(mut rest: &[u8]) -> Vec<(u8, &[u8])> {
    let mut out = Vec::new();
    while let Some(&id) = rest.first() {
        let Some(length) = rest.get(1..3) else {
            break;
        };
        let length = usize::from(u16::from_le_bytes([length[0], length[1]]));
        let Some(end) = ATTRIBUTE_HEADER.checked_add(length) else {
            break;
        };
        let Some(attribute) = rest.get(ATTRIBUTE_HEADER..end) else {
            break;
        };
        out.push((id, attribute));
        rest = &rest[end..];
    }
    out
}

/// A service descriptor's service info: the service id (6 bytes), the instance id, the
/// requestor instance id, the service control, then the optional fields the control
/// names in order — the binding bitmap (two bytes, no length byte), the matching filter
/// and the service response filter, each a one-byte length and its bytes — and finally
/// the service info's one-byte length and its bytes. Service info is present only when
/// the control's `0x10` bit is set. A body too short, or one whose service id is not
/// Open Drone ID's, answers nothing.
fn service_info(attribute: &[u8]) -> Option<&[u8]> {
    if attribute.get(..OSD_SERVICE_ID.len())? != OSD_SERVICE_ID {
        return None;
    }
    let control = *attribute.get(SERVICE_DESCRIPTOR_FIXED - 1)?;
    let mut at = SERVICE_DESCRIPTOR_FIXED;
    if control & BINDING_BITMAP_PRESENT != 0 {
        at = at.checked_add(BINDING_BITMAP_LEN)?;
        attribute.get(..at)?;
    }
    if control & MATCHING_FILTER_PRESENT != 0 {
        at = optional_field(attribute, at)?;
    }
    if control & SERVICE_RESPONSE_FILTER_PRESENT != 0 {
        at = optional_field(attribute, at)?;
    }
    if control & SERVICE_INFO_PRESENT == 0 {
        return None;
    }
    let length = usize::from(*attribute.get(at)?);
    let end = at.checked_add(1 + length)?;
    attribute.get(at + 1..end)
}

/// The end of a one-byte length and its bytes at `at`, or none when it runs past the
/// attribute.
fn optional_field(attribute: &[u8], at: usize) -> Option<usize> {
    let length = usize::from(*attribute.get(at)?);
    let end = at.checked_add(1 + length)?;
    attribute.get(at..end)?;
    Some(end)
}

/// The messages of one message pack: a header byte whose type nibble is `0xF`, a
/// one-byte message size (25), a one-byte message count (1 to 9), then that many
/// messages. A pack whose size, count or length is not the spec's is refused whole.
fn pack(payload: &[u8]) -> Vec<&[u8]> {
    let Some(&first) = payload.first() else {
        return Vec::new();
    };
    if first >> 4 != MESSAGE_PACK {
        return Vec::new();
    }
    let (Some(&size), Some(&count)) = (payload.get(1), payload.get(2)) else {
        return Vec::new();
    };
    let count = usize::from(count);
    if usize::from(size) != MESSAGE_LEN || !(1..=PACK_MAX).contains(&count) {
        return Vec::new();
    }
    let Some(pack) = payload.get(3..3 + count * MESSAGE_LEN) else {
        return Vec::new();
    };
    (0..count)
        .map(|i| &pack[i * MESSAGE_LEN..(i + 1) * MESSAGE_LEN])
        .collect()
}

/// One whole Remote ID message, as a Bluetooth advertisement's service info carries: a
/// message pack is not one, so its header answers nothing.
fn one_message(payload: &[u8]) -> Option<&[u8]> {
    payload
        .get(..MESSAGE_LEN)
        .filter(|m| m[0] >> 4 != MESSAGE_PACK)
}

/// The event of one message, or none for a type this build does not read.
///
/// A Basic ID names its own drone; every other message takes the UAS ID its transmitter
/// has been heard with, and is unidentified (`uas_id` null) until one is known.
fn message(m: &[u8], known: Option<&str>) -> Option<Value> {
    let m = m.get(..MESSAGE_LEN)?;
    let kind = m[0] >> 4;
    let mut event = match kind {
        0x0 => basic_id(m),
        0x1 => location(m),
        0x4 => system(m),
        0x5 => operator_id(m),
        _ => return None,
    };
    if kind != 0x0 {
        event["uas_id"] = known.map_or(Value::Null, Value::from);
    }
    event["protocol_version"] = Value::from(m[0] & 0x0F);
    Some(event)
}

/// The subject a frame's Basic ID messages name: a serial number if any is present,
/// otherwise the first Basic ID, with whether it is a serial number. A frame with no
/// Basic ID names no subject.
fn subject(messages: &[&[u8]]) -> Option<(String, bool)> {
    let mut first = None;
    for (uas_id, id_type) in messages.iter().filter_map(|m| basic_id_entry(m)) {
        if id_type == SERIAL_ID_TYPE {
            return Some((uas_id, true));
        }
        first.get_or_insert((uas_id, false));
    }
    first
}

/// The UAS ID a Basic ID message carries and its UAS ID type, when the message is one
/// and the field is not empty.
fn basic_id_entry(m: &[u8]) -> Option<(String, u8)> {
    let m = m.get(..MESSAGE_LEN)?;
    if m[0] >> 4 != 0x0 {
        return None;
    }
    let uas_id = text(&m[2..22]);
    (!uas_id.is_empty()).then(|| (uas_id, m[1] >> 4))
}

/// Basic ID: the UAS ID type, the UA type and the UAS ID.
fn basic_id(m: &[u8]) -> Value {
    json!({
        "message_type": "basic_id",
        "uas_id": match text(&m[2..22]) {
            uas_id if uas_id.is_empty() => Value::Null,
            uas_id => Value::from(uas_id),
        },
        "id_type": m[1] >> 4,
        "ua_type": m[1] & 0x0F,
    })
}

/// Location/Vector: where the drone is, how it moves and what it is doing.
///
/// The message's bytes, the header at 0: 1 is the status in its high nibble and the
/// flags in its low nibble (bit 2 the height's type, bit 1 the direction's E/W segment,
/// bit 0 the speed's multiplier), 2 the direction, 3 the horizontal speed, 4 the
/// vertical speed, 5 to 8 the latitude, 9 to 12 the longitude, 13 to 14 the pressure
/// altitude, 15 to 16 the geodetic altitude and 17 to 18 the height. The accuracies, the
/// timestamp and the reserved bytes after 18 are not read.
fn location(m: &[u8]) -> Value {
    let status = match m[1] >> 4 {
        0 => "undeclared",
        1 => "ground",
        2 => "airborne",
        3 => "emergency",
        _ => "other",
    };
    let flags = m[1] & 0x0F;
    let (lat, lon) = position_pair(&m[5..9], &m[9..13]);
    json!({
        "message_type": "location",
        "status": status,
        // Bit 2: the height is above the ground (1) or above the takeoff point (0).
        "height_type": if flags & 0x04 != 0 { "ground" } else { "takeoff" },
        // Byte 2: degrees of travel below 180, plus 180 for the E/W segment.
        "heading_deg": direction(m[2], flags & 0x02 != 0),
        // Byte 3: quarter metres per second, or 63.75 m/s plus three quarters each step.
        "speed_mps": speed(m[3], flags & 0x01 != 0),
        // Byte 4: a signed byte in half metres per second.
        "vertical_speed_mps": vertical_speed(m[4]),
        "lat": lat,
        "lon": lon,
        "baro_altitude_m": altitude(&m[13..15]),
        "altitude_m": altitude(&m[15..17]),
        "height_m": altitude(&m[17..19]),
    })
}

/// System: where the operator is and the area the drone flies in.
///
/// The area's radius is a byte in 10 m steps; its ceiling and floor use the same half
/// metre altitude encoding as a Location message's.
fn system(m: &[u8]) -> Value {
    let (operator_lat, operator_lon) = position_pair(&m[2..6], &m[6..10]);
    json!({
        "message_type": "system",
        "operator_lat": operator_lat,
        "operator_lon": operator_lon,
        "area_count": u16::from_le_bytes([m[10], m[11]]),
        "area_radius_m": u32::from(m[12]) * 10,
        "area_ceiling_m": altitude(&m[13..15]),
        "area_floor_m": altitude(&m[15..17]),
    })
}

/// Operator ID: the registration the operator broadcasts.
fn operator_id(m: &[u8]) -> Value {
    json!({
        "message_type": "operator_id",
        "operator_id": text(&m[2..22]),
        "operator_id_type": m[1],
    })
}

/// A 20-byte ASCII field, up to its first NUL and without its padding.
fn text(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).trim().to_string()
}

/// A latitude and longitude pair: each signed little endian in 1e-7 degrees. Both zero
/// together is "not known"; a zero on one axis alone is a valid fix.
fn position_pair(lat: &[u8], lon: &[u8]) -> (Option<f64>, Option<f64>) {
    let (Some(lat), Some(lon)) = (coordinate(lat), coordinate(lon)) else {
        return (None, None);
    };
    if lat == 0 && lon == 0 {
        return (None, None);
    }
    (Some(f64::from(lat) / 1e7), Some(f64::from(lon) / 1e7))
}

/// A latitude or longitude field: signed little endian in 1e-7 degrees.
fn coordinate(bytes: &[u8]) -> Option<i32> {
    let b: [u8; 4] = bytes.get(..4)?.try_into().ok()?;
    Some(i32::from_le_bytes(b))
}

/// An altitude, ceiling or floor: unsigned little endian in half-metre steps from
/// -1000 m, 0 for "not known". The half metre is kept, as a number of metres (a whole
/// metre would lose it, and every half metre is exact in binary floating point).
fn altitude(bytes: &[u8]) -> Option<f64> {
    let b: [u8; 2] = bytes.get(..2)?.try_into().ok()?;
    let value = u16::from_le_bytes(b);
    (value != 0).then(|| f64::from(value) * 0.5 - 1000.0)
}

/// The direction of travel: byte `raw` below 180 degrees, plus 180 when the E/W segment
/// bit is set, so 0 to 359. The spec writes "unknown" as 361, which the byte cannot hold:
/// no raw value above 179 is used, so every one of them means unknown here.
fn direction(raw: u8, east: bool) -> Option<f64> {
    (raw <= 179).then(|| f64::from(raw) + if east { 180.0 } else { 0.0 })
}

/// The horizontal speed: quarter metres per second up to 63.75, then, with the speed
/// multiplier set, 63.75 m/s plus three quarters for each raw value up to 255 m/s. Zero
/// is a speed; 255 is "not known" only with the multiplier.
fn speed(raw: u8, multiplied: bool) -> Option<f64> {
    if raw == 255 && multiplied {
        return None;
    }
    let value = f64::from(raw);
    Some(match multiplied {
        true => 63.75 + value * 0.75,
        false => value * 0.25,
    })
}

/// The vertical speed: a signed byte in half metres per second, which reaches -62.5 to
/// 31.5 m/s. 63 is "not known"; -63 (a climb of 31.5 m/s) is a speed.
fn vertical_speed(raw: u8) -> Option<f64> {
    if raw == 63 {
        return None;
    }
    Some(f64::from(raw as i8) * 0.5)
}

/// The advertiser and messages of one Bluetooth LE packet: the advertising data's
/// service data, which is one message after its counter.
fn ble(bytes: &[u8], pseudo_header: bool) -> (Option<Transmitter>, Vec<&[u8]>) {
    let Some((address, random, data)) = advertising_data(bytes, pseudo_header) else {
        return (None, Vec::new());
    };
    let mut messages = Vec::new();
    let mut at = 0;
    while let Some(&len) = data.get(at) {
        if len == 0 {
            break;
        }
        let (Some(ad), Some(next)) = (
            data.get(at + 1..at + 1 + usize::from(len)),
            at.checked_add(1 + usize::from(len)),
        ) else {
            break;
        };
        // Service Data, 16-bit UUID: the UUID 0xFFFA and the app code 0x0D, then a
        // one-byte message counter and one whole message.
        if ad.len() >= 5 && ad[0] == 0x16 && ad[1] == 0xFA && ad[2] == 0xFF && ad[3] == 0x0D {
            messages.extend(one_message(&ad[5..]));
        }
        at = next;
    }
    (
        Some(Transmitter {
            link_type: LINK_TYPE_BLE,
            address,
            random,
        }),
        messages,
    )
}

/// A legacy advertising PDU's advertiser address, its TxAdd bit and its advertising
/// data: an access address, the PDU's two header bytes and its 6-byte advertiser
/// address, then the data, bounded by the PDU's declared length. Link type 251 is the
/// bare link layer; 256 puts a 10-byte pseudo-header before it. ADV_IND (0),
/// ADV_NONCONN_IND (2), ADV_SCAN_IND (3) and ADV_SCAN_RSP (5) carry the address and the
/// data, at most 31 bytes; an extended advertisement is not read.
fn advertising_data(bytes: &[u8], pseudo_header: bool) -> Option<([u8; 6], bool, &[u8])> {
    let at = if pseudo_header { PSEUDO_HEADER } else { 0 };
    if bytes.get(at..at + 4) != Some(&ACCESS_ADDRESS[..]) {
        return None;
    }
    let pdu = bytes.get(at + 4..)?;
    let header = *pdu.first()?;
    let length = usize::from(*pdu.get(1)?);
    if !(6..=LEGACY_ADVERTISING_MAX).contains(&length) || !matches!(header & 0x0F, 0 | 2 | 3 | 5) {
        return None;
    }
    let address: [u8; 6] = pdu.get(2..8)?.try_into().ok()?;
    // TxAdd, bit 6: the address is random (1) or public (0).
    let random = header & 0x40 != 0;
    Some((address, random, pdu.get(2 + 6..2 + length)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The made-up UAS id, as the fixtures carry it.
    const UAS_ID: &str = "ZETA-UAS-0001";
    /// The made-up operator id.
    const OPERATOR_ID: &str = "ZETA-OPERATOR-01";
    /// The demo station, Brisbane Airport.
    const LAT: f64 = -27.3842;
    const LON: f64 = 153.1175;

    /// A message header byte: the type in the high nibble, protocol version 2.
    fn header(kind: u8) -> u8 {
        (kind << 4) | 2
    }

    /// The 16-bit field an altitude of `metres` is written as.
    fn altitude_wire(metres: f64) -> [u8; 2] {
        (((metres + 1000.0) * 2.0).round() as u16).to_le_bytes()
    }

    fn position_wire(degrees: f64) -> [u8; 4] {
        ((degrees * 1e7).round() as i32).to_le_bytes()
    }

    /// A Basic ID: a serial-number id on a multirotor.
    fn basic_id() -> Vec<u8> {
        basic_id_of(UAS_ID)
    }

    /// A Basic ID carrying `uas_id`.
    fn basic_id_of(uas_id: &str) -> Vec<u8> {
        let mut m = vec![0u8; 25];
        m[0] = header(0x0);
        m[1] = (1 << 4) | 2; // serial number, multirotor
        m[2..2 + uas_id.len()].copy_from_slice(uas_id.as_bytes());
        m
    }

    /// A Basic ID carrying `uas_id` with UAS ID type `id_type` (1 serial, 4 session ID).
    fn basic_id_of_type(uas_id: &str, id_type: u8) -> Vec<u8> {
        let mut m = basic_id_of(uas_id);
        m[1] = (id_type << 4) | 2;
        m
    }

    /// A Location/Vector message: airborne at the demo station, 90 degrees of travel and
    /// 12.5 m/s forward while climbing at 0.5 m/s.
    fn location() -> Vec<u8> {
        let mut m = vec![0u8; 25];
        m[0] = header(0x1);
        m[1] = 2 << 4; // airborne; height above takeoff, no E/W segment, no multiplier
        m[2] = 90; // 90 degrees
        m[3] = 50; // 12.5 m/s in quarter-metre steps
        m[4] = 1; // 0.5 m/s, a signed byte in half metres
        m[5..9].copy_from_slice(&position_wire(LAT));
        m[9..13].copy_from_slice(&position_wire(LON));
        m[13..15].copy_from_slice(&altitude_wire(118.5));
        m[15..17].copy_from_slice(&altitude_wire(120.5));
        m[17..19].copy_from_slice(&altitude_wire(116.0));
        m
    }

    /// A System message: the operator at the demo station, one 20 m area.
    fn system() -> Vec<u8> {
        let mut m = vec![0u8; 25];
        m[0] = header(0x4);
        m[1] = 0x01;
        m[2..6].copy_from_slice(&position_wire(LAT));
        m[6..10].copy_from_slice(&position_wire(LON));
        m[10..12].copy_from_slice(&1u16.to_le_bytes());
        m[12] = 20;
        m[13..15].copy_from_slice(&altitude_wire(120.0));
        m[15..17].copy_from_slice(&altitude_wire(0.0));
        m
    }

    /// An Operator ID message: the operator's own ID, type 0.
    fn operator_id() -> Vec<u8> {
        let mut m = vec![0u8; 25];
        m[0] = header(0x5);
        m[1] = 0;
        m[2..2 + OPERATOR_ID.len()].copy_from_slice(OPERATOR_ID.as_bytes());
        m
    }

    /// A Self-ID message, which this parser does not read.
    fn self_id() -> Vec<u8> {
        let mut m = vec![0u8; 25];
        m[0] = header(0x3);
        m[1] = 0;
        m[2..22].copy_from_slice(b"ZETA TEST DRONE\0\0\0\0\0");
        m
    }

    /// A message pack of `messages`.
    fn pack(messages: &[Vec<u8>]) -> Vec<u8> {
        let mut p = vec![header(0xF), 25, messages.len() as u8];
        for m in messages {
            p.extend_from_slice(m);
        }
        p
    }

    /// The message counter the wire puts before a payload.
    const COUNTER: u8 = 7;

    /// A payload as the wire carries it: a one-byte message counter, then `messages`.
    fn counted(messages: &[u8]) -> Vec<u8> {
        let mut out = vec![COUNTER];
        out.extend_from_slice(messages);
        out
    }

    /// The ASTM vendor element around `payload`: 0xDD, length, FA-0B-BC, type 0x0D, the
    /// message counter, then `payload`.
    fn element(payload: &[u8]) -> Vec<u8> {
        let payload = counted(payload);
        let mut e = vec![0xDD, (payload.len() + 4) as u8, 0xFA, 0x0B, 0xBC, 0x0D];
        e.extend_from_slice(&payload);
        e
    }

    /// A radiotap header with no fields, then an 802.11 management frame of `subtype`
    /// with broadcast destination and one access point address.
    fn management(subtype: u8, body: &[u8]) -> Vec<u8> {
        management_from(SENDER, subtype, body)
    }

    /// A management frame sent by `sender`.
    fn management_from(sender: [u8; 6], subtype: u8, body: &[u8]) -> Vec<u8> {
        let mut f = vec![0u8, 0, 8, 0, 0, 0, 0, 0]; // radiotap: version 0, length 8
        f.extend_from_slice(&[subtype << 4, 0, 0, 0]); // frame control, duration
        f.extend_from_slice(&[0xFF; 6]); // the destination, broadcast
        f.extend_from_slice(&sender);
        f.extend_from_slice(&sender); // the BSSID
        f.extend_from_slice(&[0x00, 0x00]); // sequence control
        f.extend_from_slice(body);
        f
    }

    /// A beacon's body: its fixed parameters, then `elements`.
    fn beacon_body(elements: &[u8]) -> Vec<u8> {
        let mut body = vec![0u8; BEACON_FIXED]; // timestamp, interval, capability
        body.extend_from_slice(elements);
        body
    }

    /// A beacon: its fixed parameters, then `elements`.
    fn beacon(elements: &[u8]) -> Vec<u8> {
        management(8, &beacon_body(elements))
    }

    /// A NAN attribute: its id, a two-byte length of the body (the header is not
    /// counted), then `body`.
    fn attribute(id: u8, body: &[u8]) -> Vec<u8> {
        let mut a = vec![id];
        a.extend_from_slice(&(body.len() as u16).to_le_bytes());
        a.extend_from_slice(body);
        a
    }

    /// A service descriptor's body: Open Drone ID's service id, the instance id, the
    /// requestor instance id, the service control, then the binding bitmap, the matching
    /// filter, the service response filter and the service info, each when its control
    /// bit says it is present. The bitmap is its two bytes; the other fields are each a
    /// length and bytes.
    fn service_descriptor_with(
        control: u8,
        binding: &[u8],
        matching: &[u8],
        response: &[u8],
        info: &[u8],
    ) -> Vec<u8> {
        let mut body = OSD_SERVICE_ID.to_vec();
        body.extend_from_slice(&[0x00, 0x00, control]);
        if control & 0x40 != 0 {
            body.extend_from_slice(binding);
        }
        if control & 0x04 != 0 {
            body.push(matching.len() as u8);
            body.extend_from_slice(matching);
        }
        if control & 0x08 != 0 {
            body.push(response.len() as u8);
            body.extend_from_slice(response);
        }
        if control & 0x10 != 0 {
            body.push(info.len() as u8);
            body.extend_from_slice(info);
        }
        body
    }

    /// A service descriptor's body: Open Drone ID's service id, the instance id, the
    /// requestor instance id, the service control with the service info present, then the
    /// service info.
    fn service_descriptor(info: &[u8]) -> Vec<u8> {
        service_descriptor_with(0x10, &[], &[], &[], info)
    }

    /// The attributes of an Open Drone ID NAN frame: `payload` in the service descriptor's
    /// service info.
    fn nan_attributes(payload: &[u8]) -> Vec<Vec<u8>> {
        vec![attribute(
            SERVICE_DESCRIPTOR,
            &service_descriptor(&counted(payload)),
        )]
    }

    /// A NAN service discovery frame: a public action frame, then `attributes`.
    fn nan(attributes: &[Vec<u8>]) -> Vec<u8> {
        let mut body = vec![PUBLIC_ACTION, NAN_SDF, 0x50, 0x6F, 0x9A, NAN_OUI_TYPE];
        for a in attributes {
            body.extend_from_slice(a);
        }
        management(13, &body)
    }

    /// The Service Data structure around one message: UUID 0xFFFA, app code 0x0D, the
    /// message counter, then the message.
    fn service_data(message: &[u8]) -> Vec<u8> {
        let mut ad = vec![0x16, 0xFA, 0xFF, 0x0D, COUNTER];
        ad.extend_from_slice(message);
        let mut out = vec![ad.len() as u8];
        out.extend_from_slice(&ad);
        out
    }

    /// A Bluetooth LE legacy advertisement: the access address, an ADV_IND PDU with a
    /// random advertiser address, then `data` and the PDU's CRC. `pseudo_header` puts
    /// link type 256's 10-byte pseudo-header before it, leaving 251's bare layout.
    fn advertisement(data: &[u8], pseudo_header: bool) -> Vec<u8> {
        advertisement_from_with(ADVERTISER, data, pseudo_header, true)
    }

    /// An advertisement from `advertiser`, whose address is random (`TxAdd` set) or
    /// public.
    fn advertisement_from(advertiser: [u8; 6], data: &[u8], pseudo_header: bool) -> Vec<u8> {
        advertisement_from_with(advertiser, data, pseudo_header, true)
    }

    /// An advertisement from `advertiser`, with the PDU header's TxAdd bit set when
    /// `random` is (a random address) and clear otherwise (a public one).
    fn advertisement_from_with(
        advertiser: [u8; 6],
        data: &[u8],
        pseudo_header: bool,
        random: bool,
    ) -> Vec<u8> {
        let mut p = Vec::new();
        if pseudo_header {
            p.extend_from_slice(&[37, 0xD8, 0xA6, 0x00]); // channel, signal, noise, offenses
            p.extend_from_slice(&[0xD6, 0xBE, 0x89, 0x8E]); // reference access address
            p.extend_from_slice(&[0x06, 0x00]); // dewhitened, advertising
        }
        p.extend_from_slice(&[0xD6, 0xBE, 0x89, 0x8E]); // access address
        p.extend_from_slice(&[0x40 * u8::from(random), 6 + data.len() as u8]); // ADV_IND, length
        p.extend_from_slice(&advertiser);
        p.extend_from_slice(data);
        p.extend_from_slice(&[0xAA, 0xBB, 0xCC]); // the PDU's CRC
        p
    }

    const WIFI: u16 = 127;
    const BLE: u16 = 251;
    const BLE_WITH_PHDR: u16 = 256;

    fn events(link_type: u16, packet: &[u8]) -> Vec<Value> {
        RemoteId::default().push(link_type, packet, Timestamp(0))
    }

    /// One rider across several packets, as a job's rider reads a stream.
    fn push(rider: &mut RemoteId, link_type: u16, packet: &[u8], t: u64) -> Vec<Value> {
        rider.push(link_type, packet, Timestamp(t))
    }

    /// The sender of the test frames, a local address (the demo station's own).
    const SENDER: [u8; 6] = [0x02, 0x5A, 0x1E, 0x00, 0x00, 0x01];
    /// Another sender: a second drone's access point.
    const OTHER_SENDER: [u8; 6] = [0x02, 0x5A, 0x1E, 0x00, 0x00, 0x02];
    /// The advertiser of the test advertisements.
    const ADVERTISER: [u8; 6] = [0xD2, 0x5A, 0x1E, 0x00, 0x00, 0x01];
    /// A second advertiser.
    const OTHER_ADVERTISER: [u8; 6] = [0xD2, 0x5A, 0x1E, 0x00, 0x00, 0x02];

    #[test]
    fn a_beacon_gives_basic_id_location_and_system() {
        let got = events(
            WIFI,
            &beacon(&element(&pack(&[basic_id(), location(), system()]))),
        );
        assert_eq!(got.len(), 3, "{got:?}");
        assert_eq!(got[0]["message_type"], "basic_id");
        assert_eq!(got[0]["uas_id"], UAS_ID);
        assert_eq!(got[0]["id_type"], json!(1));
        assert_eq!(got[0]["ua_type"], json!(2));
        assert_eq!(got[1]["message_type"], "location");
        assert_eq!(got[1]["status"], "airborne");
        assert_eq!(got[1]["height_type"], "takeoff");
        assert_eq!(got[1]["heading_deg"], json!(90.0));
        assert_eq!(got[1]["speed_mps"], json!(12.5));
        assert_eq!(got[1]["vertical_speed_mps"], json!(0.5));
        let lat = got[1]["lat"].as_f64().unwrap();
        let lon = got[1]["lon"].as_f64().unwrap();
        assert!((lat - LAT).abs() < 1e-6, "{lat}");
        assert!((lon - LON).abs() < 1e-6, "{lon}");
        assert_eq!(got[1]["baro_altitude_m"], json!(118.5));
        assert_eq!(got[1]["altitude_m"], json!(120.5));
        assert_eq!(got[1]["height_m"], json!(116.0));
        assert_eq!(got[2]["message_type"], "system");
        assert!((got[2]["operator_lat"].as_f64().unwrap() - LAT).abs() < 1e-6);
        assert_eq!(got[2]["area_count"], json!(1));
        assert_eq!(got[2]["area_radius_m"], json!(200));
        assert_eq!(got[2]["area_ceiling_m"], json!(120.0));
        assert_eq!(got[2]["area_floor_m"], json!(0.0));
    }

    #[test]
    fn a_beacon_walks_its_information_elements_by_their_lengths() {
        let mut elements = vec![0x00, 4, 1, 2, 3, 4]; // an SSID
        elements.extend_from_slice(&[0x03, 1, 6]); // a channel
        elements.extend_from_slice(&element(&pack(&[basic_id(), location()])));
        elements.extend_from_slice(&[0x00, 0]); // the SSID of a hidden network
        let got = events(WIFI, &beacon(&elements));
        assert_eq!(got.len(), 2, "{got:?}");
        assert_eq!(got[0]["uas_id"], UAS_ID);
        assert_eq!(got[1]["message_type"], "location");
    }

    #[test]
    fn a_vendor_element_ends_at_its_declared_length() {
        // An OUI split by an element boundary, then a pack's bytes in a later element:
        // a search for the OUI across elements would read the pack as a message.
        let mut elements = vec![VENDOR_ELEMENT, 2, 0xFA, 0x0B];
        elements.extend_from_slice(&[0x00, 2, 0xBC, ASTM_TYPE]);
        elements.extend_from_slice(&[0x00, 30]);
        elements.extend_from_slice(&pack(&[basic_id()]));
        assert!(events(WIFI, &beacon(&elements)).is_empty());

        // A vendor element that ends right after the OUI and its type holds no counter
        // and no messages, and the element after it is still read whole.
        let mut elements = vec![VENDOR_ELEMENT, 4, 0xFA, 0x0B, 0xBC, ASTM_TYPE];
        elements.extend_from_slice(&element(&pack(&[basic_id()])));
        let got = events(WIFI, &beacon(&elements));
        assert_eq!(got.len(), 1, "{got:?}");
        assert_eq!(got[0]["uas_id"], UAS_ID);
    }

    #[test]
    fn an_element_whose_length_passes_the_body_ends_the_walk() {
        let mut body = vec![0u8; BEACON_FIXED];
        body.extend_from_slice(&[VENDOR_ELEMENT, 200]); // longer than the body
        body.extend_from_slice(&counted(&pack(&[basic_id()])));
        assert!(events(WIFI, &management(8, &body)).is_empty());
    }

    #[test]
    fn an_element_that_is_not_a_message_pack_gives_nothing() {
        // The wire's payload is a message pack; one bare message is the Bluetooth
        // advertisement's form, not a beacon's.
        assert!(events(WIFI, &beacon(&element(&operator_id()))).is_empty());
        assert!(events(WIFI, &beacon(&element(b""))).is_empty());
    }

    #[test]
    fn a_message_pack_gives_each_message_it_holds() {
        let got = events(
            WIFI,
            &beacon(&element(&pack(&[basic_id(), location(), operator_id()]))),
        );
        let kinds: Vec<&str> = got
            .iter()
            .map(|e| e["message_type"].as_str().unwrap())
            .collect();
        assert_eq!(kinds, ["basic_id", "location", "operator_id"]);
    }

    #[test]
    fn a_nan_service_descriptor_gives_the_pack_in_its_service_info() {
        let got = events(
            WIFI,
            &nan(&nan_attributes(&pack(&[basic_id(), location()]))),
        );
        assert_eq!(got.len(), 2, "{got:?}");
        assert_eq!(got[0]["uas_id"], UAS_ID);
        assert_eq!(got[1]["message_type"], "location");
    }

    #[test]
    fn a_nan_attribute_length_counts_its_body_not_its_header() {
        // The length field is the body's own length; its three header bytes are not
        // counted, so the walk steps over the header and then the body.
        let info = counted(&pack(&[basic_id(), location()]));
        let mut body = OSD_SERVICE_ID.to_vec();
        body.extend_from_slice(&[0x00, 0x00, 0x10]); // instance, requestor, control
        body.push(info.len() as u8);
        body.extend_from_slice(&info);
        let mut attribute = vec![SERVICE_DESCRIPTOR];
        attribute.extend_from_slice(&(body.len() as u16).to_le_bytes());
        attribute.extend_from_slice(&body);
        let got = events(WIFI, &nan(&[attribute]));
        assert_eq!(got.len(), 2, "{got:?}");
        assert_eq!(got[0]["uas_id"], UAS_ID);
        assert_eq!(got[1]["message_type"], "location");
    }

    #[test]
    fn a_nan_service_descriptor_reads_its_optional_fields_in_order() {
        let info = counted(&pack(&[basic_id(), location()]));
        // Matching filter present (0x04) and service info present (0x10): the filter is a
        // length and bytes before the service info.
        let body = service_descriptor_with(0x14, &[], &[0x02, 0x01, 0x42], &[], &info);
        let got = events(WIFI, &nan(&[attribute(SERVICE_DESCRIPTOR, &body)]));
        assert_eq!(got.len(), 2, "{got:?}");
        assert_eq!(got[0]["uas_id"], UAS_ID);
        assert_eq!(got[1]["message_type"], "location");

        // The service response filter (0x08) comes between them too.
        let body = service_descriptor_with(0x1C, &[], &[0x02, 0x01, 0x42], &[0x00], &info);
        let got = events(WIFI, &nan(&[attribute(SERVICE_DESCRIPTOR, &body)]));
        assert_eq!(got.len(), 2, "{got:?}");
    }

    #[test]
    fn a_nan_service_descriptor_steps_over_its_binding_bitmap() {
        let info = counted(&pack(&[basic_id(), location()]));
        // Binding bitmap present (0x40) comes before every other optional field: two
        // bytes, with no length byte of its own.
        let binding = [0x01, 0x00];
        for (control, matching, response) in [
            (0x50, &[][..], &[][..]),
            (0x54, &[0x02, 0x01, 0x42][..], &[][..]),
            (0x5C, &[0x02, 0x01, 0x42][..], &[0x00][..]),
        ] {
            let body = service_descriptor_with(control, &binding, matching, response, &info);
            let got = events(WIFI, &nan(&[attribute(SERVICE_DESCRIPTOR, &body)]));
            assert_eq!(got.len(), 2, "{control:#04x}: {got:?}");
            assert_eq!(got[0]["message_type"], "basic_id", "{control:#04x}");
            assert_eq!(got[0]["uas_id"], UAS_ID, "{control:#04x}");
            assert_eq!(got[1]["message_type"], "location", "{control:#04x}");
        }

        // The bitmap alone names no service info, so there is no pack.
        let body = service_descriptor_with(0x40, &binding, &[], &[], &[]);
        assert!(events(WIFI, &nan(&[attribute(SERVICE_DESCRIPTOR, &body)])).is_empty());
    }

    #[test]
    fn a_nan_service_descriptor_with_a_truncated_binding_bitmap_gives_nothing() {
        // Control 0x50 says two bitmap bytes follow, but the body ends inside them.
        for bitmap in [&[][..], &[0x01][..]] {
            let mut body = OSD_SERVICE_ID.to_vec();
            body.extend_from_slice(&[0x00, 0x00, 0x50]);
            body.extend_from_slice(bitmap);
            let got = events(WIFI, &nan(&[attribute(SERVICE_DESCRIPTOR, &body)]));
            assert!(got.is_empty(), "{bitmap:?}: {got:?}");
        }
    }

    #[test]
    fn a_nan_service_descriptor_without_the_service_info_bit_gives_nothing() {
        // The service info's bytes are on the wire, but control bit 0x10 is clear: the
        // descriptor names no service info, so there is no pack to read.
        let info = counted(&pack(&[basic_id(), location()]));
        let mut body = OSD_SERVICE_ID.to_vec();
        body.extend_from_slice(&[0x00, 0x00, 0x00]); // instance, requestor, control
        body.push(info.len() as u8);
        body.extend_from_slice(&info);
        assert!(events(WIFI, &nan(&[attribute(SERVICE_DESCRIPTOR, &body)])).is_empty());
    }

    #[test]
    fn a_nan_frame_walks_its_attributes_by_their_lengths() {
        // A vendor attribute before the service descriptor, and one after it: the walk
        // reads every attribute whole and none past its declared length.
        let mut vendor = vec![0x50, 0x6F, 0x9A, NAN_OUI_TYPE];
        vendor.extend_from_slice(&counted(&pack(&[operator_id()])));
        let mut attributes = vec![attribute(VENDOR_ATTRIBUTE, &vendor)];
        attributes.extend(nan_attributes(&pack(&[basic_id()])));
        attributes.push(attribute(0x00, &[1, 2, 3]));
        let got = events(WIFI, &nan(&attributes));
        assert_eq!(got.len(), 2, "{got:?}");
        assert_eq!(got[0]["message_type"], "operator_id");
        assert_eq!(got[1]["uas_id"], UAS_ID);

        // A truncated attribute ends the walk, and one whose length is shorter than its
        // header is not read.
        assert!(events(WIFI, &nan(&[vec![SERVICE_DESCRIPTOR, 2, 0]])).is_empty());
        let mut short = attribute(
            SERVICE_DESCRIPTOR,
            &service_descriptor(&counted(&pack(&[basic_id()]))),
        );
        short.truncate(short.len() - 1);
        assert!(events(WIFI, &nan(&[short])).is_empty());
    }

    #[test]
    fn a_nan_frame_with_a_vendor_element_instead_of_an_attribute_gives_nothing() {
        // The layout this rider first shipped: the ASTM element appended to the public
        // action frame's own fields, with no NAN attribute around it.
        let mut body = vec![PUBLIC_ACTION, NAN_SDF, 0x50, 0x6F, 0x9A, NAN_OUI_TYPE];
        body.extend_from_slice(&element(&pack(&[basic_id(), location()])));
        assert!(events(WIFI, &management(13, &body)).is_empty());
    }

    #[test]
    fn a_ble_advertisement_gives_the_basic_id_and_the_location() {
        let got = events(BLE, &advertisement(&service_data(&basic_id()), false));
        assert_eq!(got.len(), 1, "{got:?}");
        assert_eq!(got[0]["uas_id"], UAS_ID);
        let got = events(BLE, &advertisement(&service_data(&location()), false));
        assert_eq!(got.len(), 1, "{got:?}");
        assert_eq!(got[0]["message_type"], "location");
        assert_eq!(got[0]["altitude_m"], json!(120.5));
    }

    #[test]
    fn a_ble_service_data_holds_one_message_after_its_counter() {
        // UUID 0xFFFA, app code 0x0D, the counter, then exactly one message.
        let mut ad = vec![0x16, 0xFA, 0xFF, 0x0D];
        ad.extend_from_slice(&location());
        let mut without_counter = vec![ad.len() as u8];
        without_counter.extend_from_slice(&ad);
        assert!(events(BLE, &advertisement(&without_counter, false)).is_empty());

        // A message pack is not the form an advertisement carries.
        let mut packed = vec![0x16, 0xFA, 0xFF, 0x0D, COUNTER];
        packed.extend_from_slice(&pack(&[basic_id()]));
        let mut ad = vec![packed.len() as u8];
        ad.extend_from_slice(&packed);
        assert!(events(BLE, &advertisement(&ad, false)).is_empty());
    }

    #[test]
    fn link_type_251_is_the_bare_link_layer_and_256_has_the_pseudo_header() {
        let data = service_data(&location());
        let bare = advertisement(&data, false);
        let with_pseudo_header = advertisement(&data, true);
        assert_eq!(events(BLE, &bare).len(), 1);
        assert_eq!(events(BLE_WITH_PHDR, &with_pseudo_header).len(), 1);
        // The same bytes under the other link type are not the layout it names.
        assert!(events(BLE_WITH_PHDR, &bare).is_empty());
        assert!(events(BLE, &with_pseudo_header).is_empty());
    }

    #[test]
    fn a_location_message_reads_its_status_height_type_and_direction() {
        // Byte 1's high nibble is the status; its low nibble's bits 2, 1 and 0 are the
        // height's type, the direction's E/W segment and the speed's multiplier. Byte 2
        // is the direction: below 180 degrees, plus 180 for the E/W segment.
        let mut m = location();
        m[1] = (3 << 4) | 0x02; // emergency, above takeoff, east/west bit set
        m[2] = 90;
        let got = events(WIFI, &beacon(&element(&pack(&[m.clone()]))));
        assert_eq!(got[0]["status"], "emergency");
        assert_eq!(got[0]["height_type"], "takeoff");
        assert_eq!(got[0]["heading_deg"], json!(270.0));

        m[1] = (1 << 4) | 0x04; // on the ground, the height above the ground
        let got = events(WIFI, &beacon(&element(&pack(&[m.clone()]))));
        assert_eq!(got[0]["status"], "ground");
        assert_eq!(got[0]["height_type"], "ground");
        assert_eq!(got[0]["heading_deg"], json!(90.0));

        m[1] = 4 << 4; // a status this build does not name
        let got = events(WIFI, &beacon(&element(&pack(&[m.clone()]))));
        assert_eq!(got[0]["status"], "other");

        // No raw direction above 179 is used: all of them mean "not known".
        m[1] = 2 << 4;
        for raw in 180..=255u8 {
            m[2] = raw;
            let got = events(WIFI, &beacon(&element(&pack(&[m.clone()]))));
            assert_eq!(got[0]["heading_deg"], Value::Null, "{raw}");
        }
        m[2] = 179;
        m[1] = (2 << 4) | 0x02;
        let got = events(WIFI, &beacon(&element(&pack(&[m]))));
        assert_eq!(got[0]["heading_deg"], json!(359.0));
    }

    #[test]
    fn a_location_message_reads_both_horizontal_speed_scales() {
        let mut m = location();
        // Zero is a speed. 255 is "not known" only with the multiplier: without it, it
        // is the quarter-metre scale's top, 63.75 m/s.
        m[3] = 0;
        let got = events(WIFI, &beacon(&element(&pack(&[m.clone()]))));
        assert_eq!(got[0]["speed_mps"], json!(0.0));
        m[1] = 2 << 4;
        m[3] = 255;
        let got = events(WIFI, &beacon(&element(&pack(&[m.clone()]))));
        assert_eq!(got[0]["speed_mps"], json!(63.75));
        m[1] = (2 << 4) | 0x01;
        let got = events(WIFI, &beacon(&element(&pack(&[m.clone()]))));
        assert_eq!(got[0]["speed_mps"], Value::Null, "the multiplier's 255");
        // The multiplier's scale starts where the quarter-metre one ends.
        m[1] = 2 << 4;
        m[3] = 254;
        let got = events(WIFI, &beacon(&element(&pack(&[m.clone()]))));
        assert_eq!(got[0]["speed_mps"], json!(63.5));
        m[1] = (2 << 4) | 0x01;
        m[3] = 0;
        let got = events(WIFI, &beacon(&element(&pack(&[m.clone()]))));
        assert_eq!(got[0]["speed_mps"], json!(63.75));
        m[3] = 2;
        let got = events(WIFI, &beacon(&element(&pack(&[m]))));
        assert_eq!(got[0]["speed_mps"], json!(65.25));
    }

    #[test]
    fn a_position_is_unknown_only_when_both_axes_are_zero() {
        // A zero on one axis is a valid fix: the pair means "not known" only together.
        let mut m = location();
        m[5..9].copy_from_slice(&position_wire(0.0));
        let got = events(WIFI, &beacon(&element(&pack(&[m.clone()]))));
        assert_eq!(got[0]["lat"], json!(0.0));
        assert!((got[0]["lon"].as_f64().unwrap() - LON).abs() < 1e-6);
        m[9..13].copy_from_slice(&position_wire(0.0));
        let got = events(WIFI, &beacon(&element(&pack(&[m]))));
        assert_eq!(got[0]["lat"], Value::Null);
        assert_eq!(got[0]["lon"], Value::Null);

        // The System message's operator position follows the same pair rule.
        let mut s = system();
        s[6..10].copy_from_slice(&position_wire(0.0));
        let got = events(WIFI, &beacon(&element(&pack(&[s.clone()]))));
        assert!((got[0]["operator_lat"].as_f64().unwrap() - LAT).abs() < 1e-6);
        assert_eq!(got[0]["operator_lon"], json!(0.0));
        s[2..6].copy_from_slice(&position_wire(0.0));
        let got = events(WIFI, &beacon(&element(&pack(&[s]))));
        assert_eq!(got[0]["operator_lat"], Value::Null);
        assert_eq!(got[0]["operator_lon"], Value::Null);
    }

    #[test]
    fn a_location_message_reads_a_signed_vertical_speed() {
        let mut m = location();
        // A signed byte in half metres: 0 is level flight, and 63 is "not known".
        m[4] = 0;
        let got = events(WIFI, &beacon(&element(&pack(&[m.clone()]))));
        assert_eq!(got[0]["vertical_speed_mps"], json!(0.0));
        m[4] = 0xCE; // -50, a descent of 25 m/s
        let got = events(WIFI, &beacon(&element(&pack(&[m.clone()]))));
        assert_eq!(got[0]["vertical_speed_mps"], json!(-25.0));
        m[4] = 62; // 31 m/s up, the fastest the field holds
        let got = events(WIFI, &beacon(&element(&pack(&[m.clone()]))));
        assert_eq!(got[0]["vertical_speed_mps"], json!(31.0));
        m[4] = 63;
        let got = events(WIFI, &beacon(&element(&pack(&[m]))));
        assert_eq!(got[0]["vertical_speed_mps"], Value::Null);
    }

    #[test]
    fn a_location_message_keeps_the_half_metre_and_knows_a_missing_fix() {
        let mut m = location();
        // The lowest altitude the field holds: -1000 m's own code is 0, "not known".
        m[13..15].copy_from_slice(&altitude_wire(-999.5));
        m[15..17].copy_from_slice(&altitude_wire(0.5));
        m[17..19].copy_from_slice(&altitude_wire(116.5));
        let got = events(WIFI, &beacon(&element(&pack(&[m.clone()]))));
        assert_eq!(got[0]["baro_altitude_m"], json!(-999.5));
        assert_eq!(got[0]["altitude_m"], json!(0.5));
        assert_eq!(got[0]["height_m"], json!(116.5));

        // Zero is "not known" for an altitude, a height and a position.
        m[5..9].copy_from_slice(&[0; 4]);
        m[9..13].copy_from_slice(&[0; 4]);
        m[13..15].copy_from_slice(&[0; 2]);
        m[15..17].copy_from_slice(&[0; 2]);
        m[17..19].copy_from_slice(&[0; 2]);
        let got = events(WIFI, &beacon(&element(&pack(&[m]))));
        for field in ["lat", "lon", "baro_altitude_m", "altitude_m", "height_m"] {
            assert_eq!(got[0][field], Value::Null, "{field}");
        }
    }

    #[test]
    fn a_pack_names_every_message_it_carries_from_anywhere_in_it() {
        // The Basic ID sits last: the messages before it still name the same drone.
        let got = events(
            WIFI,
            &beacon(&element(&pack(&[location(), system(), basic_id()]))),
        );
        assert_eq!(got.len(), 3, "{got:?}");
        assert_eq!(got[0]["message_type"], "location");
        assert_eq!(got[0]["uas_id"], UAS_ID);
        assert_eq!(got[1]["uas_id"], UAS_ID);
        assert_eq!(got[2]["uas_id"], UAS_ID);
    }

    #[test]
    fn a_ble_location_before_any_basic_id_stays_unidentified() {
        let got = events(BLE, &advertisement(&service_data(&location()), false));
        assert_eq!(got[0]["message_type"], "location");
        assert_eq!(got[0]["uas_id"], Value::Null);
    }

    #[test]
    fn a_ble_basic_id_names_the_next_advertisements_of_its_drone() {
        let mut rider = RemoteId::default();
        let got = push(
            &mut rider,
            BLE,
            &advertisement(&service_data(&basic_id()), false),
            0,
        );
        assert_eq!(got[0]["message_type"], "basic_id");
        for (t, packet) in [
            (1, advertisement(&service_data(&location()), false)),
            (2, advertisement(&service_data(&system()), false)),
            (3, advertisement(&service_data(&operator_id()), false)),
        ] {
            let got = push(&mut rider, BLE, &packet, t);
            assert_eq!(got[0]["uas_id"], UAS_ID, "{t}: {got:?}");
        }
        // Link type 256 names the same advertiser as 251.
        let got = push(
            &mut rider,
            BLE_WITH_PHDR,
            &advertisement(&service_data(&location()), true),
            5,
        );
        assert_eq!(got[0]["uas_id"], UAS_ID);
        // Another advertiser is another drone, and has no ID yet.
        let got = push(
            &mut rider,
            BLE,
            &advertisement_from(OTHER_ADVERTISER, &service_data(&location()), false),
            6,
        );
        assert_eq!(got[0]["uas_id"], Value::Null);
    }

    #[test]
    fn the_bluetooth_txadd_bit_is_part_of_the_transmitter() {
        let mut rider = RemoteId::default();
        push(
            &mut rider,
            BLE,
            &advertisement_from_with(ADVERTISER, &service_data(&basic_id()), false, true),
            0,
        );
        // The same six bytes as a public address are another transmitter, with no ID.
        let got = push(
            &mut rider,
            BLE,
            &advertisement_from_with(ADVERTISER, &service_data(&location()), false, false),
            1,
        );
        assert_eq!(got[0]["uas_id"], Value::Null);
        // The random address still names its drone.
        let got = push(
            &mut rider,
            BLE,
            &advertisement_from_with(ADVERTISER, &service_data(&location()), false, true),
            2,
        );
        assert_eq!(got[0]["uas_id"], UAS_ID);
    }

    #[test]
    fn a_frame_with_no_remote_id_messages_does_not_refresh_the_id() {
        let mut rider = RemoteId::default();
        push(
            &mut rider,
            BLE,
            &advertisement(&service_data(&basic_id()), false),
            0,
        );
        // An advertisement with no service data carries no Remote ID message: it does
        // not count as seeing the transmitter again.
        let got = push(&mut rider, BLE, &advertisement(&[], false), 50_000_000_000);
        assert!(got.is_empty(), "{got:?}");
        // A minute after the Basic ID, but only eleven seconds after the empty frame.
        let got = push(
            &mut rider,
            BLE,
            &advertisement(&service_data(&location()), false),
            61_000_000_000,
        );
        assert_eq!(got[0]["uas_id"], Value::Null);
    }

    #[test]
    fn a_drone_sending_a_serial_and_a_session_id_keeps_one_subject() {
        const SERIAL: &str = "ZETA-UAS-0001";
        const SESSION: &str = "ZETA-SESSION-09";
        let mut rider = RemoteId::default();
        push(
            &mut rider,
            BLE,
            &advertisement(&service_data(&basic_id_of_type(SERIAL, 1)), false),
            0,
        );
        push(
            &mut rider,
            BLE,
            &advertisement(&service_data(&basic_id_of_type(SESSION, 4)), false),
            1,
        );
        // The two Basic IDs alternate with locations: every location names the serial,
        // so the drone's track stays on one subject.
        let mut track = Vec::new();
        for t in 2..=7u64 {
            let message = match t % 2 {
                0 => location(),
                _ => basic_id_of_type(SESSION, 4),
            };
            let got = push(
                &mut rider,
                BLE,
                &advertisement(&service_data(&message), false),
                t,
            );
            if message[0] >> 4 == 0x1 {
                track.push(got[0]["uas_id"].as_str().unwrap_or("").to_string());
            }
        }
        assert!(track.len() >= 3, "{track:?}");
        assert!(track.iter().all(|id| id == SERIAL), "{track:?}");

        // A session ID seen first is replaced once a serial number arrives, and the
        // serial is kept from then on.
        let mut rider = RemoteId::default();
        push(
            &mut rider,
            BLE,
            &advertisement(&service_data(&basic_id_of_type(SESSION, 4)), false),
            0,
        );
        let got = push(
            &mut rider,
            BLE,
            &advertisement(&service_data(&location()), false),
            1,
        );
        assert_eq!(got[0]["uas_id"], SESSION);
        push(
            &mut rider,
            BLE,
            &advertisement(&service_data(&basic_id_of_type(SERIAL, 1)), false),
            2,
        );
        for t in 3..=5u64 {
            let message = match t % 2 {
                0 => basic_id_of_type(SESSION, 4),
                _ => location(),
            };
            let got = push(
                &mut rider,
                BLE,
                &advertisement(&service_data(&message), false),
                t,
            );
            if message[0] >> 4 == 0x1 {
                assert_eq!(got[0]["uas_id"], SERIAL, "{t}");
            }
        }
    }

    #[test]
    fn two_drones_alternating_locations_keep_two_subjects() {
        const DRONE_A: &str = "ZETA-UAS-0001";
        const DRONE_B: &str = "ZETA-UAS-0002";
        let mut rider = RemoteId::default();
        push(
            &mut rider,
            BLE,
            &advertisement_from(ADVERTISER, &service_data(&basic_id_of(DRONE_A)), false),
            0,
        );
        push(
            &mut rider,
            BLE,
            &advertisement_from(
                OTHER_ADVERTISER,
                &service_data(&basic_id_of(DRONE_B)),
                false,
            ),
            0,
        );
        let mut named = Vec::new();
        for t in 1..=6u64 {
            // The two drones alternate, as two advertisers on one band do.
            let (address, uas_id) = match t % 2 {
                0 => (ADVERTISER, DRONE_A),
                _ => (OTHER_ADVERTISER, DRONE_B),
            };
            let got = push(
                &mut rider,
                BLE,
                &advertisement_from(address, &service_data(&location()), false),
                t * 1_000_000_000,
            );
            assert_eq!(got[0]["uas_id"], uas_id, "{t}: {got:?}");
            named.push(got[0]["uas_id"].as_str().unwrap().to_string());
        }
        assert!(named.contains(&DRONE_A.to_string()));
        assert!(named.contains(&DRONE_B.to_string()));
    }

    #[test]
    fn a_wifi_beacon_names_its_messages_from_an_earlier_frame() {
        let mut rider = RemoteId::default();
        let basic = beacon(&element(&pack(&[basic_id()])));
        push(&mut rider, WIFI, &basic, 0);
        let location_only =
            management_from(SENDER, 8, &beacon_body(&element(&pack(&[location()]))));
        let got = push(&mut rider, WIFI, &location_only, 1);
        assert_eq!(got[0]["uas_id"], UAS_ID);
        // A location on another access point is another drone, unidentified until its
        // own Basic ID.
        let other = management_from(
            OTHER_SENDER,
            8,
            &beacon_body(&element(&pack(&[location()]))),
        );
        let got = push(&mut rider, WIFI, &other, 1);
        assert_eq!(got[0]["uas_id"], Value::Null);
    }

    #[test]
    fn a_remembered_id_expires_after_a_minute_unseen() {
        let mut rider = RemoteId::default();
        push(
            &mut rider,
            BLE,
            &advertisement(&service_data(&basic_id()), false),
            0,
        );
        let got = push(
            &mut rider,
            BLE,
            &advertisement(&service_data(&location()), false),
            59_000_000_000,
        );
        assert_eq!(got[0]["uas_id"], UAS_ID);
        let got = push(
            &mut rider,
            BLE,
            &advertisement(&service_data(&location()), false),
            118_000_000_000,
        );
        assert_eq!(got[0]["uas_id"], UAS_ID, "seen again within the minute");
        let got = push(
            &mut rider,
            BLE,
            &advertisement(&service_data(&location()), false),
            179_000_000_000,
        );
        assert_eq!(got[0]["uas_id"], Value::Null, "unseen for a whole minute");
    }

    #[test]
    fn a_rider_remembers_at_most_256_transmitters() {
        let mut rider = RemoteId::default();
        let address = |n: u16| {
            let mut a = [0u8; 6];
            a[..2].copy_from_slice(&n.to_le_bytes());
            a
        };
        for n in 0..=ID_MEMORY_MAX as u16 {
            push(
                &mut rider,
                BLE,
                &advertisement_from(address(n), &service_data(&basic_id()), false),
                u64::from(n),
            );
        }
        assert_eq!(rider.ids.len(), ID_MEMORY_MAX);
        // The oldest transmitter was let go; the newest is still known.
        let got = push(
            &mut rider,
            BLE,
            &advertisement_from(address(0), &service_data(&location()), false),
            1000,
        );
        assert_eq!(got[0]["uas_id"], Value::Null);
        let newest = address(ID_MEMORY_MAX as u16);
        let got = push(
            &mut rider,
            BLE,
            &advertisement_from(newest, &service_data(&location()), false),
            1000,
        );
        assert_eq!(got[0]["uas_id"], UAS_ID);
    }

    #[test]
    fn a_system_message_reads_its_area_in_ten_metre_steps() {
        let mut m = system();
        m[12] = 20; // 200 m, not 20 m
        m[13..15].copy_from_slice(&altitude_wire(120.5));
        m[15..17].copy_from_slice(&altitude_wire(-999.5));
        let got = events(WIFI, &beacon(&element(&pack(&[m]))));
        assert_eq!(got[0]["message_type"], "system");
        assert_eq!(got[0]["area_count"], json!(1));
        assert_eq!(got[0]["area_radius_m"], json!(200));
        assert_eq!(got[0]["area_ceiling_m"], json!(120.5));
        assert_eq!(got[0]["area_floor_m"], json!(-999.5));
    }

    #[test]
    fn an_operator_id_message_reads_its_type_and_its_text() {
        let got = events(WIFI, &beacon(&element(&pack(&[operator_id()]))));
        assert_eq!(got[0]["message_type"], "operator_id");
        assert_eq!(got[0]["operator_id"], OPERATOR_ID);
        assert_eq!(got[0]["operator_id_type"], json!(0));
    }

    #[test]
    fn every_message_carries_its_protocol_version() {
        let got = events(
            WIFI,
            &beacon(&element(&pack(&[
                basic_id(),
                location(),
                system(),
                operator_id(),
            ]))),
        );
        for event in &got {
            assert_eq!(event["protocol_version"], json!(2), "{event}");
        }
        // The low nibble is the version, not part of the type.
        let mut m = location();
        m[0] = (0x1 << 4) | 1;
        let got = events(WIFI, &beacon(&element(&pack(&[m]))));
        assert_eq!(got[0]["message_type"], "location");
        assert_eq!(got[0]["protocol_version"], json!(1));
    }

    #[test]
    fn a_message_type_this_parser_does_not_read_gives_nothing() {
        let got = events(WIFI, &beacon(&element(&pack(&[basic_id(), self_id()]))));
        assert_eq!(got.len(), 1, "{got:?}");
        assert_eq!(got[0]["message_type"], "basic_id");
    }

    #[test]
    fn another_link_type_a_data_frame_or_other_advertising_gives_nothing() {
        let element = element(&location());
        assert!(events(148, &beacon(&element)).is_empty());
        // An 802.11 data frame (type 2) carries no management element.
        let mut data_frame = beacon(&element);
        data_frame[8] = 0x08;
        assert!(events(WIFI, &data_frame).is_empty());
        // A manufacturer specific advertisement is not the service data.
        let mut other = vec![0x07, 0xFF, 0x34, 0x12, 1, 2, 3, 4];
        assert!(events(BLE, &advertisement(&other, false)).is_empty());
        other.clear();
        assert!(events(BLE, &advertisement(&other, false)).is_empty());
    }

    #[test]
    fn a_message_pack_out_of_its_bounds_gives_nothing() {
        // The count is the whole byte (1 to 9): its high nibble is not a pack number.
        let full = pack(&[basic_id(), location()]);
        let mut count_eighteen = full.clone();
        count_eighteen[2] = 0x12;
        assert!(events(WIFI, &beacon(&element(&count_eighteen))).is_empty());
        let mut count_ten = full.clone();
        count_ten[2] = 10;
        assert!(events(WIFI, &beacon(&element(&count_ten))).is_empty());
        let mut count_zero = full.clone();
        count_zero[2] = 0;
        assert!(events(WIFI, &beacon(&element(&count_zero))).is_empty());
        // A size that is not 25: the stride the messages would be read at is wrong.
        let mut size = full.clone();
        size[1] = 26;
        assert!(events(WIFI, &beacon(&element(&size))).is_empty());
        // A pack shorter than the count it declares is refused whole, not in part.
        let mut short = full.clone();
        short.truncate(3 + MESSAGE_LEN);
        assert!(events(WIFI, &beacon(&element(&short))).is_empty());
    }

    #[test]
    fn a_truncated_wi_fi_frame_gives_nothing_at_every_length() {
        let frame = beacon(&element(&pack(&[location()])));
        for len in 0..frame.len() {
            let got = events(WIFI, &frame[..len]);
            assert!(got.is_empty(), "{len} of {} gave {got:?}", frame.len());
        }
        assert_eq!(events(WIFI, &frame).len(), 1);
    }

    #[test]
    fn a_truncated_nan_frame_gives_nothing_at_every_length() {
        let frame = nan(&nan_attributes(&pack(&[basic_id(), location()])));
        for len in 0..frame.len() {
            let got = events(WIFI, &frame[..len]);
            assert!(got.is_empty(), "{len} of {} gave {got:?}", frame.len());
        }
        assert_eq!(events(WIFI, &frame).len(), 2);
    }

    #[test]
    fn a_truncated_ble_packet_gives_nothing_at_every_length() {
        let packet = advertisement(&service_data(&location()), false);
        // The AD structure ends before the CRC: cut anywhere in it, or in the PDU before
        // it, and nothing is whole. A cut that keeps the AD data whole only loses CRC.
        let end = 4 + 2 + 6 + service_data(&location()).len();
        for len in 0..end {
            let got = events(BLE, &packet[..len]);
            assert!(got.is_empty(), "{len} of {} gave {got:?}", packet.len());
        }
        for len in end..=packet.len() {
            assert_eq!(events(BLE, &packet[..len]).len(), 1, "{len}");
        }
        let with_pseudo_header = advertisement(&service_data(&location()), true);
        for len in 0..with_pseudo_header.len() {
            let _ = events(BLE_WITH_PHDR, &with_pseudo_header[..len]);
        }
    }
}
