"""Build the Remote ID packet fixtures: two classic pcap files of ASTM F3411
frames, one of Wi-Fi (link type 127) and one of Bluetooth LE (link type 251).

A Remote ID broadcast is a set of 25-byte messages, each with its type in the
first byte's high nibble and the protocol version (2) in the low nibble:

  0x0 Basic ID       byte 1: the UAS ID type (high nibble) and the UA type (low
                     nibble); bytes 2-21: the 20-byte ASCII UAS ID, NUL padded.
  0x1 Location       byte 1: the status (high nibble: 0 undeclared, 1 ground, 2
                     airborne, 3 emergency); its low nibble: bit 2 the height's
                     type (0 above takeoff, 1 above ground), bit 1 the direction's
                     east/west segment and bit 0 the speed multiplier. Byte 2:
                     the direction of travel, below 180 degrees. Byte 3: the
                     horizontal speed, in 0.25 m/s steps without the multiplier
                     and as 63.75 m/s plus 0.75 m/s a step with it (255 unknown
                     only with the multiplier; without it 255 is 63.75 m/s).
                     Byte 4: the vertical speed, a signed byte in 0.5 m/s steps
                     (63 unknown). Bytes 5-8 and 9-12: latitude and longitude,
                     signed little endian in 1e-7 degrees (both zero unknown; a
                     zero on one axis alone is a valid fix). Bytes 13-14,
                     15-16 and 17-18: the barometric altitude, the geodetic altitude
                     and the height, unsigned little endian in 0.5 m steps from
                     -1000 m (0 unknown).
  0x4 System         bytes 2-5 and 6-9: the operator's latitude and longitude
                     (both zero unknown, as a Location's position); bytes 10-11:
                     the area count; byte 12: the area radius in 10 m steps;
                     bytes 13-14 and 15-16: the area ceiling and floor, as the
                     altitudes above.
  0x5 Operator ID    byte 1: the operator ID type; bytes 2-21: the 20-byte ASCII
                     operator ID, NUL padded.
  0xF Message pack   byte 1: the size of one message (25); byte 2: the number of them
                     (1 to 9); the messages follow from byte 3. A pack of any other
                     size, count or length is not a pack.

The Wi-Fi file holds beacons and one NAN service discovery frame. A beacon's body is
twelve fixed bytes (timestamp, beacon interval, capability), then information elements:
an id, a length and that many bytes. A vendor specific element (id 221) whose first
four bytes are the OUI FA-0B-BC and the OUI type 0x0D carries a one-byte message
counter, then a message pack. A NAN service discovery frame is a public action frame
(management subtype 13, category 4, action 9) whose body is the Wi-Fi Alliance's OUI
50-6F-9A and the NAN type 0x13, then NAN attributes: an id, a two-byte length of the
attribute's body (its three header bytes are not counted), then the attribute. The Open
Drone ID payload sits in a Service Descriptor Attribute (id 3) whose service id is the
first six bytes of SHA-256 of "org.opendroneid.remoteid": the descriptor's service
control sets bit 0x10 for the service info, a one-byte message counter and then a
message pack, after the binding bitmap when bit 0x40 is set (two bytes, with no length
byte), and then the matching filter and service response filter when their bits 0x04
and 0x08 are set. Each Wi-Fi record is a radiotap header with no fields, then the
802.11 management frame.

The Bluetooth file holds legacy advertising packets. Each record is the bare link layer
the pcap link type 251 carries: the advertising access address 0x8E89BED6, then an
ADV_IND PDU (its header, its length, the 6-byte advertiser address and the advertising
data) and the PDU's three CRC bytes. The data is one Service Data 16-bit UUID
structure: length, type 0x16, the UUID 0xFFFA (little endian), app code 0x0D, a
one-byte message counter and one whole message — 25 bytes beside those four is all the
31 bytes of legacy advertising data hold.

The serial and the operator ID are made up, and every position is the demo
station, Brisbane Airport (-27.3842, 153.1175, 4 m). The timestamps are fixed, so
the files are the same on every run. They are written beside this script:
fixtures/remote-id-wifi.pcap (beacons and a NAN frame),
fixtures/remote-id-nan.pcap (a NAN frame alone, so a pcap case covers that
layout on its own) and fixtures/remote-id-ble.pcap.
"""
import hashlib
import struct
import sys
from pathlib import Path

MESSAGE_LEN = 25
ASTM_OUI = bytes([0xFA, 0x0B, 0xBC])
ASTM_TYPE = 0x0D
VERSION = 2

# NAN: the Wi-Fi Alliance's OUI, the NAN OUI type and Open Drone ID's service id.
WFA_OUI = bytes([0x50, 0x6F, 0x9A])
NAN_OUI_TYPE = 0x13
SERVICE_DESCRIPTOR_ATTRIBUTE = 0x03
OSD_SERVICE_ID = hashlib.sha256(b"org.opendroneid.remoteid").digest()[:6]

UAS_ID = "ZETA-UAS-0001"  # made up: no registration holds it
OPERATOR_ID = "ZETA-OPERATOR-01"  # made up
ID_TYPE_SERIAL = 1
UA_TYPE_MULTIROTOR = 2
OPERATOR_ID_TYPE = 0  # the operator's own ID

# The demo station, Brisbane Airport.
LAT = -27.3842
LON = 153.1175
BARO_ALTITUDE_M = 118.0
ALTITUDE_M = 120.0
HEIGHT_M = 116.0
SPEED_MPS = 12.5
VERTICAL_SPEED_MPS = 0.5
STATUS_AIRBORNE = 2
HEIGHT_ABOVE_TAKEOFF = 0
NO_EAST_WEST = 0
SINGLE_STEP_SPEED = 0
DIRECTION_DEG = 90

AREA_RADIUS_UNITS = 20  # 10 m steps: 200 m
AREA_CEILING_M = 120.0
AREA_FLOOR_M = 0.0

WIFI_LINK_TYPE = 127
BLE_LINK_TYPE = 251
BEACON_SUBTYPE = 8
ACTION_SUBTYPE = 13
ADV_IND = 0x00
ADV_TXADD_RANDOM = 0x40

BROADCAST = bytes([0xFF] * 6)
ACCESS_POINT = bytes([0x02, 0x5A, 0x1E, 0x00, 0x00, 0x01])  # a local address
ADVERTISER = bytes([0xD2, 0x5A, 0x1E, 0x00, 0x00, 0x01])  # a local address
ACCESS_ADDRESS = bytes([0xD6, 0xBE, 0x89, 0x8E])  # the advertising channels'
BLE_CRC = bytes([0x5A, 0x00, 0x00])  # a fixed CRC; the parser does not check it
FIRST_TIMESTAMP = 1766000000  # a fixed second, for a reproducible file


def header(kind):
    """A message's first byte: the type in the high nibble, the version below."""
    return (kind << 4) | VERSION


def position(degrees):
    """A latitude or longitude: signed little endian, 1e-7 degrees."""
    return struct.pack("<i", round(degrees * 1e7))


def altitude(metres):
    """An altitude, ceiling or floor: 0.5 m steps from -1000 m, 0 when unknown."""
    return struct.pack("<H", round((metres + 1000.0) * 2.0))


def padded(text):
    """A 20-byte ASCII field, NUL padded."""
    return text.encode("ascii").ljust(20, b"\0")


def basic_id():
    m = bytearray(MESSAGE_LEN)
    m[0] = header(0x0)
    m[1] = (ID_TYPE_SERIAL << 4) | UA_TYPE_MULTIROTOR
    m[2:22] = padded(UAS_ID)
    return bytes(m)


def location():
    m = bytearray(MESSAGE_LEN)
    m[0] = header(0x1)
    flags = (HEIGHT_ABOVE_TAKEOFF << 2) | (NO_EAST_WEST << 1) | SINGLE_STEP_SPEED
    m[1] = (STATUS_AIRBORNE << 4) | flags
    m[2] = DIRECTION_DEG  # the direction of travel, below 180 degrees
    m[3] = round(SPEED_MPS * 4)  # 0.25 m/s steps
    m[4] = round(VERTICAL_SPEED_MPS * 2)  # a signed byte in 0.5 m/s steps
    m[5:9] = position(LAT)
    m[9:13] = position(LON)
    m[13:15] = altitude(BARO_ALTITUDE_M)
    m[15:17] = altitude(ALTITUDE_M)
    m[17:19] = altitude(HEIGHT_M)
    return bytes(m)


def system():
    m = bytearray(MESSAGE_LEN)
    m[0] = header(0x4)
    m[1] = 0x01  # the operator's location is dynamic
    m[2:6] = position(LAT)
    m[6:10] = position(LON)
    m[10:12] = struct.pack("<H", 1)  # one area
    m[12] = AREA_RADIUS_UNITS
    m[13:15] = altitude(AREA_CEILING_M)
    m[15:17] = altitude(AREA_FLOOR_M)
    return bytes(m)


def operator_id():
    m = bytearray(MESSAGE_LEN)
    m[0] = header(0x5)
    m[1] = OPERATOR_ID_TYPE
    m[2:22] = padded(OPERATOR_ID)
    return bytes(m)


def message_pack(messages):
    """The pack: a size, a count and the messages."""
    assert 1 <= len(messages) <= 9, len(messages)
    return bytes([header(0xF), MESSAGE_LEN, len(messages)]) + b"".join(messages)


def element(counter, payload):
    """The ASTM vendor element: element id 221, its length, the OUI, the type, the
    message counter and the payload."""
    value = bytes([counter]) + payload
    return bytes([221, len(value) + 4]) + ASTM_OUI + bytes([ASTM_TYPE]) + value


def radiotap():
    """A radiotap header with no fields: version 0, 8 bytes long."""
    return struct.pack("<BBHI", 0, 0, 8, 0)


def management_frame(subtype, body):
    """A radiotap header, then an 802.11 management frame carrying `body`."""
    control = subtype << 4  # protocol version 0, type 0: management
    mac = struct.pack("<HH", control, 0)  # frame control, duration
    mac += BROADCAST + ACCESS_POINT + ACCESS_POINT
    mac += struct.pack("<H", 0)  # sequence control
    return radiotap() + mac + body


def beacon(counter, payload):
    """A beacon: its twelve fixed bytes, then the ASTM vendor element."""
    fixed = bytes(8) + struct.pack("<HH", 100, 0x0411)  # timestamp, interval, capability
    return management_frame(BEACON_SUBTYPE, fixed + element(counter, payload))


def nan_attribute(attribute_id, body):
    """A NAN attribute: its id, a two-byte length of the body (the three-byte header is
    not counted), the body."""
    return bytes([attribute_id]) + struct.pack("<H", len(body)) + body


def service_descriptor(service_info):
    """A service descriptor's body: the service id, the instance id, the requestor
    instance id, the service control with the service info present (0x10), then the
    service info's length and the info."""
    body = OSD_SERVICE_ID
    body += bytes([0x00, 0x00, 0x10])  # instance id, requestor instance id, control
    body += bytes([len(service_info)]) + service_info
    return body


def nan(counter, payload):
    """A NAN service discovery frame: a public action frame, the Wi-Fi Alliance's OUI
    and the NAN OUI type, then one service descriptor attribute around the messages."""
    body = bytes([0x04, 0x09])  # public action, NAN service discovery frame
    body += WFA_OUI + bytes([NAN_OUI_TYPE])
    info = bytes([counter]) + payload
    body += nan_attribute(SERVICE_DESCRIPTOR_ATTRIBUTE, service_descriptor(info))
    return management_frame(ACTION_SUBTYPE, body)


def service_data(counter, message):
    """The Service Data structure around one message: UUID 0xFFFA, app code 0x0D, the
    message counter, then the message."""
    ad = bytes([0x16, 0xFA, 0xFF, 0x0D, counter]) + message
    return bytes([len(ad)]) + ad


def advertisement(data):
    """A Bluetooth LE legacy advertisement, as link type 251 carries it: the bare link
    layer — the access address, an ADV_IND PDU and its CRC."""
    pdu = bytes([ADV_IND | ADV_TXADD_RANDOM, 6 + len(data)]) + ADVERTISER + data
    return ACCESS_ADDRESS + pdu + BLE_CRC


def write_pcap(path, link_type, packets):
    """A little-endian classic pcap of one link type, at fixed timestamps."""
    out = bytearray(struct.pack("<IHHiIII", 0xA1B2C3D4, 2, 4, 0, 0, 65535, link_type))
    for i, packet in enumerate(packets):
        out += struct.pack("<IIII", FIRST_TIMESTAMP + i, 0, len(packet), len(packet))
        out += packet
    path.write_bytes(out)
    print(f"wrote {path} ({len(out)} bytes, {len(packets)} packets, link type {link_type})")


def main():
    out_dir = Path(__file__).resolve().parent
    write_pcap(
        out_dir / "remote-id-wifi.pcap",
        WIFI_LINK_TYPE,
        [
            beacon(0, message_pack([basic_id(), location(), system()])),
            beacon(1, message_pack([operator_id()])),
            nan(2, message_pack([basic_id(), location(), system(), operator_id()])),
        ],
    )
    write_pcap(
        out_dir / "remote-id-nan.pcap",
        WIFI_LINK_TYPE,
        [nan(2, message_pack([basic_id(), location()]))],
    )
    write_pcap(
        out_dir / "remote-id-ble.pcap",
        BLE_LINK_TYPE,
        [
            advertisement(service_data(0, basic_id())),
            advertisement(service_data(1, location())),
            advertisement(service_data(2, system())),
            advertisement(service_data(3, operator_id())),
        ],
    )


if __name__ == "__main__":
    sys.exit(main())
