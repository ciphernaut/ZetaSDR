"""Build the Remote ID packet fixtures: two classic pcap files of ASTM F3411
frames, one of Wi-Fi (link type 127) and one of Bluetooth LE (link type 251).

A Remote ID broadcast is a set of 25-byte messages, each with its type in the
first byte's high nibble and the protocol version (2) in the low nibble:

  0x0 Basic ID       byte 1: the UAS ID type (high nibble) and the UA type (low
                     nibble); bytes 2-21: the 20-byte ASCII UAS ID, NUL padded.
  0x1 Location       byte 1: the status (high nibble: 0 undeclared, 1 ground, 2
                     airborne, 3 emergency) and the direction (low nibble: one of
                     16 compass points of 22.5 degrees); byte 2: the horizontal
                     speed in 0.25 m/s steps (0 unknown); byte 3: the vertical
                     speed in 0.5 m/s steps from -62.5 m/s (0 unknown); bytes 4-7
                     and 8-11: latitude and longitude, signed little endian in
                     1e-7 degrees; bytes 12-13, 14-15 and 16-17: the barometric
                     altitude, the geodetic altitude and the height above takeoff,
                     unsigned little endian in 0.5 m steps from -1000 m (0 unknown).
  0x4 System         bytes 2-5 and 6-9: the operator's latitude and longitude;
                     bytes 10-11: the area count; byte 12: the area radius in
                     metres; bytes 13-14 and 15-16: the area ceiling and floor, as
                     the altitudes above.
  0x5 Operator ID    byte 1: the operator ID type; bytes 2-21: the 20-byte ASCII
                     operator ID, NUL padded.
  0xF Message pack   byte 1: the size of one message (25); byte 2's low nibble: the
                     number of them; the messages follow from byte 3.

The Wi-Fi file holds beacons and one NAN service discovery frame. A beacon carries
the messages in a vendor specific element: element id 221, its length, the OUI
FA-0B-BC and OUI type 0x0D, then one message or one message pack. A NAN frame is a
public action frame whose vendor specific attribute carries the same element, so
both frames are read by finding that OUI in the frame body. Each record is a
radiotap header with no fields, then the 802.11 management frame.

The Bluetooth file holds legacy advertising packets. Each record is the
LINKTYPE_BLUETOOTH_LE_LL_WITH_PHDR pseudo-header (channel, signal, noise,
access-address offenses, reference access address, flags), the advertising access
address 0x8E89BED6, then an ADV_IND PDU: its type, its length, the 6-byte
advertiser address and the advertising data. The data is one Service Data 16-bit
UUID structure: length, type 0x16, the UUID 0xFFFA (little endian) and app code
0x0D, then one whole message — 25 bytes beside those four is all the 31 bytes of
legacy advertising data hold.

The serial and the operator ID are made up, and every position is the demo
station, Brisbane Airport (-27.3842, 153.1175, 4 m). The timestamps are fixed, so
the files are the same on every run. They are written beside this script:
fixtures/remote-id-wifi.pcap and fixtures/remote-id-ble.pcap.
"""
import struct
import sys
from pathlib import Path

MESSAGE_LEN = 25
ASTM_OUI = bytes([0xFA, 0x0B, 0xBC])
ASTM_TYPE = 0x0D
VERSION = 2

UAS_ID = "ZETA-UAS-0001"  # made up: no registration holds it
OPERATOR_ID = "ZETA-OPERATOR-01"  # made up
ID_TYPE_SERIAL = 1
UA_TYPE_MULTIROTOR = 2
OPERATOR_ID_TYPE = 1  # an operator ID, not a CAA registration number

# The demo station, Brisbane Airport.
LAT = -27.3842
LON = 153.1175
BARO_ALTITUDE_M = 118.0
ALTITUDE_M = 120.0
HEIGHT_M = 116.0
SPEED_MPS = 12.5
VERTICAL_SPEED_MPS = 0.5
STATUS_AIRBORNE = 2
DIRECTION = 8  # 180 degrees, the eighth of 16 compass points

AREA_RADIUS_M = 20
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
BLE_CHANNEL = 37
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
    m[1] = (STATUS_AIRBORNE << 4) | DIRECTION
    m[2] = round(SPEED_MPS * 4)  # 0.25 m/s steps
    m[3] = round((VERTICAL_SPEED_MPS + 62.5) * 2)  # 0.5 m/s steps from -62.5
    m[4:8] = position(LAT)
    m[8:12] = position(LON)
    m[12:14] = altitude(BARO_ALTITUDE_M)
    m[14:16] = altitude(ALTITUDE_M)
    m[16:18] = altitude(HEIGHT_M)
    return bytes(m)


def system():
    m = bytearray(MESSAGE_LEN)
    m[0] = header(0x4)
    m[1] = 0x01  # the operator's location is dynamic
    m[2:6] = position(LAT)
    m[6:10] = position(LON)
    m[10:12] = struct.pack("<H", 1)  # one area
    m[12] = AREA_RADIUS_M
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
    assert 1 <= len(messages) <= 15, len(messages)
    return bytes([header(0xF), MESSAGE_LEN, len(messages)]) + b"".join(messages)


def element(payload):
    """The ASTM vendor element: element id 221, its length, the OUI and type."""
    return bytes([221, len(payload) + 4]) + ASTM_OUI + bytes([ASTM_TYPE]) + payload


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


def beacon(payload):
    """A beacon: its fixed parameters, then the ASTM vendor element."""
    fixed = bytes(8) + struct.pack("<HH", 100, 0x0411)  # timestamp, interval, capability
    return management_frame(BEACON_SUBTYPE, fixed + element(payload))


def nan(payload):
    """A NAN service discovery frame: a public action frame, the Wi-Fi Alliance's
    OUI and NAN OUI type, then the ASTM vendor element as its vendor attribute."""
    body = bytes([0x04, 0x09])  # public action, vendor specific
    body += bytes([0x50, 0x6F, 0x9A, 0x13])  # the WFA's OUI and the NAN OUI type
    body += element(payload)
    return management_frame(ACTION_SUBTYPE, body)


def service_data(payload):
    """The Service Data structure around one message: UUID 0xFFFA, app code 0x0D."""
    ad = bytes([0x16, 0xFA, 0xFF, 0x0D]) + payload
    return bytes([len(ad)]) + ad


def advertisement(data):
    """A Bluetooth LE legacy advertisement: the pseudo-header, the access address,
    an ADV_IND PDU and `data`."""
    pseudo = bytes([BLE_CHANNEL, 0xD8, 0xA6, 0x00])  # signal -40, noise -90 dBm
    pseudo += ACCESS_ADDRESS  # the reference access address
    pseudo += struct.pack("<H", 0x0006)  # dewhitened, advertising channel
    pdu = bytes([ADV_IND | ADV_TXADD_RANDOM, 6 + len(data)]) + ADVERTISER + data
    return pseudo + ACCESS_ADDRESS + pdu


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
            beacon(message_pack([basic_id(), location(), system()])),
            beacon(operator_id()),
            nan(message_pack([basic_id(), location(), system()])),
        ],
    )
    write_pcap(
        out_dir / "remote-id-ble.pcap",
        BLE_LINK_TYPE,
        [
            advertisement(service_data(basic_id())),
            advertisement(service_data(location())),
            advertisement(service_data(system())),
            advertisement(service_data(operator_id())),
        ],
    )


if __name__ == "__main__":
    sys.exit(main())
