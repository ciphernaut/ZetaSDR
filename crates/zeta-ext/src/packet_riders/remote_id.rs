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
//!   header is 24 bytes, 28 when its Order bit is set. In the body, the Remote ID
//!   messages sit in a vendor specific element: element id 221 (`0xDD`), its length,
//!   the OUI `FA-0B-BC` and OUI type `0x0D`. A NAN service discovery frame is a
//!   public action frame whose vendor specific attribute carries the same element,
//!   so the body is searched for the OUI and type wherever they sit.
//! - **Link type 251** (`LINKTYPE_BLUETOOTH_LE_LL_WITH_PHDR`): the 10-byte
//!   pseudo-header (channel, signal, noise, access-address offenses, reference
//!   access address, flags), the advertising access address `0x8E89BED6`, then the
//!   LE PDU. A legacy advertising PDU's header is two bytes (its type in the low
//!   nibble, its length in the second) and, for ADV_IND, ADV_NONCONN_IND,
//!   ADV_SCAN_IND and ADV_SCAN_RSP, a 6-byte advertiser address and then the
//!   advertising data. The data is a list of `length, type, value` structures; the
//!   Remote ID is a Service Data 16-bit UUID structure (`0x16`) with UUID `0xFFFA`
//!   (little endian on the wire) and app code `0x0D`. A whitened payload is not
//!   read; OnAir's packets are dewhitened.
//!
//! # The messages read
//!
//! A Remote ID message is 25 bytes, whatever its type. The first byte is the message
//! type in its high nibble and the protocol version in its low nibble:
//!
//! - `0x0` Basic ID: byte 1 is the UAS ID type (high nibble) and the UA type (low
//!   nibble); bytes 2 to 21 are the 20-byte ASCII UAS ID, NUL padded.
//! - `0x1` Location/Vector: byte 1 is the status (high nibble: 0 undeclared, 1 ground,
//!   2 airborne, 3 emergency) and the direction (low nibble, one of 16 compass points
//!   of 22.5 degrees, 0 for north); byte 2 is the horizontal speed in 0.25 m/s steps
//!   (0 for not known); byte 3 the vertical speed in 0.5 m/s steps from -62.5 m/s (0
//!   for not known); bytes 4 to 7 the latitude and 8 to 11 the longitude, signed
//!   little-endian in 1e-7 degrees; bytes 12 to 13 the barometric altitude, 14 to 15
//!   the geodetic altitude and 16 to 17 the height above takeoff, each unsigned
//!   little-endian in 0.5 m steps from -1000 m (0 for not known). The accuracies,
//!   timestamp and reserved bytes are not read.
//! - `0x4` System: bytes 2 to 5 the operator's latitude and 6 to 9 the longitude, as
//!   the Location message writes a position; bytes 10 to 11 the area count, byte 12
//!   the area radius in metres, bytes 13 to 14 the area ceiling and 15 to 16 the
//!   area floor, as the altitudes above are written.
//! - `0x5` Operator ID: byte 1 is the operator ID type, bytes 2 to 21 the 20-byte
//!   ASCII operator ID, NUL padded.
//! - `0xF` Message pack: byte 1 is the size of one message (25) and byte 2's low
//!   nibble the number of them (its high nibble numbers the pack); the messages
//!   follow from byte 3.
//!
//! Authentication and Self-ID messages are not read, and neither is a message type
//! this build does not know. A truncated element, message or frame answers nothing:
//! every read is bounds checked.
//!
//! A Wi-Fi beacon and a NAN frame may carry a message pack; a Bluetooth legacy
//! advertisement carries one message, since its 31 bytes of advertising data hold no
//! more than the 25-byte message beside the service data structure.

use serde_json::{Value, json};
use zeta_core::types::Timestamp;

use super::PacketRider;

/// The parser's name, as a row's `packets` decoder writes it.
pub const NAME: &str = "remote_id";

/// The pcap link type of the Wi-Fi packets: a radiotap header, then 802.11.
pub const LINK_TYPE_WIFI: u16 = 127;
/// The pcap link type of the Bluetooth LE packets: a pseudo-header, then the PDU.
pub const LINK_TYPE_BLE: u16 = 251;

/// The ASTM F3411 vendor element's OUI and the byte after it that names Remote ID.
const ASTM_OUI: [u8; 3] = [0xFA, 0x0B, 0xBC];
const ASTM_TYPE: u8 = 0x0D;

/// One message is 25 bytes, whatever its type.
const MESSAGE_LEN: usize = 25;
/// The message type, in the header byte's high nibble, of a message pack.
const MESSAGE_PACK: u8 = 0xF;

/// The advertising channels' access address, as it sits in a packet.
const ACCESS_ADDRESS: [u8; 4] = [0xD6, 0xBE, 0x89, 0x8E];
/// `LINKTYPE_BLUETOOTH_LE_LL_WITH_PHDR`'s pseudo-header.
const PSEUDO_HEADER: usize = 10;
/// A legacy advertising PDU's longest payload: a 6-byte address and 31 data bytes.
const LEGACY_ADVERTISING_MAX: usize = 6 + 31;

/// The parser: one event per Remote ID message, in the order the packets carry them.
#[derive(Default)]
pub struct RemoteId;

impl PacketRider for RemoteId {
    fn push(&mut self, link_type: u16, bytes: &[u8], _t: Timestamp) -> Vec<Value> {
        match link_type {
            LINK_TYPE_WIFI => wifi(bytes),
            LINK_TYPE_BLE => ble(bytes),
            _ => Vec::new(),
        }
    }
}

/// The messages of one Wi-Fi frame: its radiotap header, a management frame's header,
/// then every ASTM vendor element in the body.
fn wifi(bytes: &[u8]) -> Vec<Value> {
    let Some(frame) = after_radiotap(bytes) else {
        return Vec::new();
    };
    let Some(control) = frame.get(..2) else {
        return Vec::new();
    };
    let control = u16::from_le_bytes([control[0], control[1]]);
    // Management frames only (frame control's type 0): a beacon, a probe response,
    // an action frame, which is what a NAN service discovery frame is.
    if (control >> 2) & 0x3 != 0 {
        return Vec::new();
    }
    let header = if control & 0x8000 != 0 { 28 } else { 24 };
    let Some(body) = frame.get(header..) else {
        return Vec::new();
    };
    let mut events = Vec::new();
    for payload in vendor_elements(body) {
        events.extend(messages(payload));
    }
    events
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

/// The payload after each `FA-0B-BC 0D` in a frame body, in the order they appear.
///
/// A beacon puts the messages in a vendor specific element (id 221) and a NAN frame in
/// a vendor specific attribute; both hold the OUI and type first, so the body is
/// searched rather than walked element by element.
fn vendor_elements(body: &[u8]) -> Vec<&[u8]> {
    let mut out = Vec::new();
    for (at, window) in body.windows(4).enumerate() {
        if window[..3] == ASTM_OUI && window[3] == ASTM_TYPE {
            out.push(&body[at + 4..]);
        }
    }
    out
}

/// The events of one ASTM payload: one message, or the messages of a message pack.
fn messages(payload: &[u8]) -> Vec<Value> {
    let mut out = Vec::new();
    let Some(&first) = payload.first() else {
        return out;
    };
    if first >> 4 != MESSAGE_PACK {
        if let Some(m) = payload.get(..MESSAGE_LEN) {
            out.extend(message(m));
        }
        return out;
    }
    // A pack: one message's size, then the number of them in the low nibble, then the
    // messages themselves. A truncated pack gives the messages that are whole.
    let (Some(&size), Some(&count)) = (payload.get(1), payload.get(2)) else {
        return out;
    };
    let size = usize::from(size);
    if size < MESSAGE_LEN {
        return out;
    }
    for i in 0..usize::from(count & 0x0F) {
        let at = 3 + i * size;
        let Some(m) = payload.get(at..at + MESSAGE_LEN) else {
            break;
        };
        out.extend(message(m));
    }
    out
}

/// The event of one message, or none for a type this build does not read.
fn message(m: &[u8]) -> Option<Value> {
    let m = m.get(..MESSAGE_LEN)?;
    match m[0] >> 4 {
        0x0 => Some(basic_id(m)),
        0x1 => Some(location(m)),
        0x4 => Some(system(m)),
        0x5 => Some(operator_id(m)),
        _ => None,
    }
}

/// Basic ID: the UAS ID type, the UA type and the UAS ID.
fn basic_id(m: &[u8]) -> Value {
    json!({
        "message_type": "basic_id",
        "uas_id": text(&m[2..22]),
        "id_type": m[1] >> 4,
        "ua_type": m[1] & 0x0F,
    })
}

/// Location/Vector: where the drone is, how it moves and what it is doing.
fn location(m: &[u8]) -> Value {
    let status = match m[1] >> 4 {
        0 => "undeclared",
        1 => "ground",
        2 => "airborne",
        3 => "emergency",
        _ => "other",
    };
    json!({
        "message_type": "location",
        "status": status,
        // One of 16 compass points: 0 is north, each step 22.5 degrees.
        "heading_deg": f64::from(m[1] & 0x0F) * 22.5,
        "speed_mps": speed(m[2]),
        "vertical_speed_mps": vertical_speed(m[3]),
        "lat": position(&m[4..8]),
        "lon": position(&m[8..12]),
        "baro_altitude_m": altitude(&m[12..14]),
        "altitude_m": altitude(&m[14..16]),
        "height_m": altitude(&m[16..18]),
    })
}

/// System: where the operator is and the area the drone flies in.
fn system(m: &[u8]) -> Value {
    json!({
        "message_type": "system",
        "operator_lat": position(&m[2..6]),
        "operator_lon": position(&m[6..10]),
        "area_count": u16::from_le_bytes([m[10], m[11]]),
        "area_radius_m": m[12],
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

/// A latitude or longitude: signed little endian, 1e-7 degrees.
fn position(bytes: &[u8]) -> Option<f64> {
    let b: [u8; 4] = bytes.get(..4)?.try_into().ok()?;
    Some(f64::from(i32::from_le_bytes(b)) / 1e7)
}

/// An altitude, ceiling or floor: unsigned little endian, 0.5 m steps from -1000 m,
/// 0 for "not known". Read as whole metres.
fn altitude(bytes: &[u8]) -> Option<i64> {
    let b: [u8; 2] = bytes.get(..2)?.try_into().ok()?;
    let value = u16::from_le_bytes(b);
    (value != 0).then(|| (f64::from(value) * 0.5 - 1000.0).round() as i64)
}

/// The horizontal speed: 0.25 m/s steps, 0 for "not known".
fn speed(value: u8) -> Option<f64> {
    (value != 0).then(|| f64::from(value) * 0.25)
}

/// The vertical speed: 0.5 m/s steps from -62.5 m/s, 0 for "not known".
fn vertical_speed(value: u8) -> Option<f64> {
    (value != 0).then(|| f64::from(value) * 0.5 - 62.5)
}

/// The messages of one Bluetooth LE packet: its advertising data's service data.
fn ble(bytes: &[u8]) -> Vec<Value> {
    let Some(data) = advertising_data(bytes) else {
        return Vec::new();
    };
    let mut events = Vec::new();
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
        // Service Data, 16-bit UUID: the UUID 0xFFFA and the app code 0x0D, then the
        // messages.
        if ad.len() >= 4 && ad[0] == 0x16 && ad[1] == 0xFA && ad[2] == 0xFF && ad[3] == 0x0D {
            events.extend(messages(&ad[4..]));
        }
        at = next;
    }
    events
}

/// The advertising data of a legacy advertising PDU: the pseudo-header, the access
/// address, the PDU's two header bytes and its 6-byte advertiser address, then the
/// data. A packet without the pseudo-header (the bare link-layer packet) is read too.
fn advertising_data(bytes: &[u8]) -> Option<&[u8]> {
    let pdu = if bytes.get(PSEUDO_HEADER..PSEUDO_HEADER + 4) == Some(&ACCESS_ADDRESS) {
        bytes.get(PSEUDO_HEADER + 4..)?
    } else if bytes.get(..4) == Some(&ACCESS_ADDRESS) {
        bytes.get(4..)?
    } else {
        return None;
    };
    legacy_advertising_data(pdu)
}

/// The data of a legacy advertising PDU: ADV_IND (0), ADV_NONCONN_IND (2),
/// ADV_SCAN_IND (3) and ADV_SCAN_RSP (5) carry an advertiser address and the data,
/// which is at most 31 bytes. An extended advertisement is not read.
fn legacy_advertising_data(pdu: &[u8]) -> Option<&[u8]> {
    let header = *pdu.first()?;
    let length = usize::from(*pdu.get(1)?);
    if !(6..=LEGACY_ADVERTISING_MAX).contains(&length) {
        return None;
    }
    match header & 0x0F {
        0 | 2 | 3 | 5 => pdu.get(2 + 6..2 + length),
        _ => None,
    }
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
        let mut m = vec![0u8; 25];
        m[0] = header(0x0);
        m[1] = (1 << 4) | 2; // serial number, multirotor
        m[2..2 + UAS_ID.len()].copy_from_slice(UAS_ID.as_bytes());
        m
    }

    /// A Location/Vector message: airborne at the demo station, heading 180.
    fn location() -> Vec<u8> {
        let mut m = vec![0u8; 25];
        m[0] = header(0x1);
        m[1] = (2 << 4) | 8; // airborne, direction 8 of 16
        m[2] = 50; // 12.5 m/s
        m[3] = 126; // 0.5 m/s
        m[4..8].copy_from_slice(&position_wire(LAT));
        m[8..12].copy_from_slice(&position_wire(LON));
        m[12..14].copy_from_slice(&altitude_wire(118.0));
        m[14..16].copy_from_slice(&altitude_wire(120.0));
        m[16..18].copy_from_slice(&altitude_wire(116.0));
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

    /// An Operator ID message.
    fn operator_id() -> Vec<u8> {
        let mut m = vec![0u8; 25];
        m[0] = header(0x5);
        m[1] = 1; // operator ID, not a CAA registration number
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

    /// The ASTM vendor element around `payload`: 0xDD, length, FA-0B-BC, type 0x0D.
    fn element(payload: &[u8]) -> Vec<u8> {
        let mut e = vec![0xDD, (payload.len() + 4) as u8, 0xFA, 0x0B, 0xBC, 0x0D];
        e.extend_from_slice(payload);
        e
    }

    /// A radiotap header with no fields, then an 802.11 management frame of `subtype`
    /// with broadcast destination and one access point address.
    fn management(subtype: u8, body: &[u8]) -> Vec<u8> {
        let mut f = vec![0u8, 0, 8, 0, 0, 0, 0, 0]; // radiotap: version 0, length 8
        f.extend_from_slice(&[subtype << 4, 0, 0, 0]); // frame control, duration
        f.extend_from_slice(&[0xFF; 6]); // the destination, broadcast
        f.extend_from_slice(&[0x02, 0x5A, 0x1E, 0x00, 0x00, 0x01]); // the sender
        f.extend_from_slice(&[0x02, 0x5A, 0x1E, 0x00, 0x00, 0x01]); // the BSSID
        f.extend_from_slice(&[0x00, 0x00]); // sequence control
        f.extend_from_slice(body);
        f
    }

    /// A beacon: its fixed parameters, then `element`.
    fn beacon(element: &[u8]) -> Vec<u8> {
        let mut body = vec![0u8; 12]; // timestamp, beacon interval, capability
        body.extend_from_slice(element);
        management(8, &body)
    }

    /// A NAN service discovery frame: a public action frame carrying `element`.
    fn nan(element: &[u8]) -> Vec<u8> {
        let mut body = vec![0x04, 0x09, 0x50, 0x6F, 0x9A, 0x13, 0x00];
        body.extend_from_slice(element);
        management(13, &body)
    }

    /// The Service Data structure around `payload`: UUID 0xFFFA, app code 0x0D.
    fn service_data(payload: &[u8]) -> Vec<u8> {
        let mut ad = vec![0x16, 0xFA, 0xFF, 0x0D];
        ad.extend_from_slice(payload);
        let mut out = vec![ad.len() as u8];
        out.extend_from_slice(&ad);
        out
    }

    /// A Bluetooth LE legacy advertisement: the pseudo-header, the access address, an
    /// ADV_IND PDU with a random advertiser address, then `data`.
    fn advertisement(data: &[u8]) -> Vec<u8> {
        let mut p = vec![37, 0xD8, 0xA6, 0x00]; // channel 37, signal, noise, offenses
        p.extend_from_slice(&[0xD6, 0xBE, 0x89, 0x8E]); // reference access address
        p.extend_from_slice(&[0x06, 0x00]); // dewhitened, advertising
        p.extend_from_slice(&[0xD6, 0xBE, 0x89, 0x8E]); // access address
        p.extend_from_slice(&[0x40, 6 + data.len() as u8]); // ADV_IND, length
        p.extend_from_slice(&[0xD2, 0x5A, 0x1E, 0x00, 0x00, 0x01]); // the advertiser
        p.extend_from_slice(data);
        p
    }

    const WIFI: u16 = 127;
    const BLE: u16 = 251;

    fn events(link_type: u16, packet: &[u8]) -> Vec<Value> {
        RemoteId.push(link_type, packet, Timestamp(0))
    }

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
        assert_eq!(got[1]["heading_deg"], json!(180.0));
        assert_eq!(got[1]["speed_mps"], json!(12.5));
        assert_eq!(got[1]["vertical_speed_mps"], json!(0.5));
        let lat = got[1]["lat"].as_f64().unwrap();
        let lon = got[1]["lon"].as_f64().unwrap();
        assert!((lat - LAT).abs() < 1e-6, "{lat}");
        assert!((lon - LON).abs() < 1e-6, "{lon}");
        assert_eq!(got[1]["baro_altitude_m"], json!(118));
        assert_eq!(got[1]["altitude_m"], json!(120));
        assert_eq!(got[1]["height_m"], json!(116));
        assert_eq!(got[2]["message_type"], "system");
        assert!((got[2]["operator_lat"].as_f64().unwrap() - LAT).abs() < 1e-6);
        assert_eq!(got[2]["area_count"], json!(1));
        assert_eq!(got[2]["area_radius_m"], json!(20));
        assert_eq!(got[2]["area_ceiling_m"], json!(120));
        assert_eq!(got[2]["area_floor_m"], json!(0));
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
    fn an_element_holding_one_message_gives_that_message() {
        let got = events(WIFI, &beacon(&element(&operator_id())));
        assert_eq!(got.len(), 1, "{got:?}");
        assert_eq!(got[0]["message_type"], "operator_id");
        assert_eq!(got[0]["operator_id"], OPERATOR_ID);
        assert_eq!(got[0]["operator_id_type"], json!(1));
    }

    #[test]
    fn a_nan_action_frame_gives_the_messages_it_carries() {
        let got = events(WIFI, &nan(&element(&pack(&[basic_id(), location()]))));
        assert_eq!(got.len(), 2, "{got:?}");
        assert_eq!(got[0]["uas_id"], UAS_ID);
        assert_eq!(got[1]["message_type"], "location");
    }

    #[test]
    fn a_ble_advertisement_gives_the_basic_id_and_the_location() {
        let got = events(BLE, &advertisement(&service_data(&basic_id())));
        assert_eq!(got.len(), 1, "{got:?}");
        assert_eq!(got[0]["uas_id"], UAS_ID);
        let got = events(BLE, &advertisement(&service_data(&location())));
        assert_eq!(got.len(), 1, "{got:?}");
        assert_eq!(got[0]["message_type"], "location");
        assert_eq!(got[0]["altitude_m"], json!(120));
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
        assert!(events(BLE, &advertisement(&other)).is_empty());
        other.clear();
        assert!(events(BLE, &advertisement(&other)).is_empty());
    }

    #[test]
    fn a_truncated_wi_fi_frame_gives_nothing_at_every_length() {
        let frame = beacon(&element(&location()));
        for len in 0..frame.len() {
            let got = events(WIFI, &frame[..len]);
            assert!(got.is_empty(), "{len} of {} gave {got:?}", frame.len());
        }
        assert_eq!(events(WIFI, &frame).len(), 1);
    }

    #[test]
    fn a_message_pack_cut_short_gives_only_the_messages_that_are_whole() {
        let full = pack(&[basic_id(), location(), operator_id()]);
        let frame = beacon(&element(&full));
        // Up to the end of the first message, one event; between messages, the same
        // one; only the whole pack gives three.
        let whole = events(WIFI, &frame);
        assert_eq!(whole.len(), 3);
        for len in 0..frame.len() {
            let got = events(WIFI, &frame[..len]);
            assert!(
                got.len() <= whole.len(),
                "{len} of {} gave {got:?}",
                frame.len()
            );
            assert_eq!(got, whole[..got.len()].to_vec(), "{len} of {}", frame.len());
        }
    }

    #[test]
    fn a_truncated_ble_packet_gives_nothing_at_every_length() {
        let packet = advertisement(&service_data(&location()));
        for len in 0..packet.len() {
            let got = events(BLE, &packet[..len]);
            assert!(got.is_empty(), "{len} of {} gave {got:?}", packet.len());
        }
        assert_eq!(events(BLE, &packet).len(), 1);
    }
}
