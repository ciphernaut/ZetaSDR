"""Build tv-test.ts from generated picture and sound. Requires ffmpeg with libx264."""
from pathlib import Path
import subprocess


def crc32_mpeg(section):
    crc = 0xFFFFFFFF
    for byte in section:
        crc ^= byte << 24
        for _ in range(8):
            crc = ((crc << 1) ^ (0x04C11DB7 if crc & 0x80000000 else 0)) & 0xFFFFFFFF
    return crc.to_bytes(4, "big")


def mark_scrambled(data):
    # This small SDT fits in one payload. Set free_CA_mode on fixture service 4.
    count = 0
    for offset in range(0, len(data), 188):
        packet = memoryview(data)[offset:offset + 188]
        assert len(packet) == 188 and packet[0] == 0x47
        if ((packet[1] & 31) << 8 | packet[2]) != 0x11 or not packet[1] & 0x40:
            continue
        payload = 5 + packet[4] if packet[3] & 0x20 else 4
        section = packet[payload + 1 + packet[payload]:]
        if section[0] != 0x42:
            continue
        end = 3 + ((section[1] & 15) << 8 | section[2])
        assert end <= len(section) and crc32_mpeg(section[:end]) == bytes(4)
        pos = 11
        while pos < end - 4:
            if int.from_bytes(section[pos:pos + 2], "big") == 4:
                section[pos + 3] |= 0x10
                count += 1
            pos += 5 + ((section[pos + 3] & 15) << 8 | section[pos + 4])
        assert pos == end - 4
        section[pos:end] = crc32_mpeg(section[:pos])
    assert count


def main():
    picture = ("testsrc2=size=320x192:rate=50:duration=4,"
               "drawbox=w=iw:h=ih:color=white:t=fill:enable='lt(mod(t,1),0.08)',"
               "tinterlace=mode=interleave_top")
    sound = "aevalsrc='0.4*sin(2*PI*1000*t)*lt(mod(t,1),0.08)':s=48000:d=4"
    args = ["ffmpeg", "-v", "error", "-f", "lavfi", "-i", picture,
            "-f", "lavfi", "-i", sound, "-map", "0:v", "-map", "1:a", "-map", "1:a",
            "-c:v", "libx264", "-threads:v", "1", "-flags:v", "+ilme+ildct",
            "-x264-params", "tff=1:scenecut=0", "-g", "25", "-crf", "28",
            "-c:a:0", "mp2", "-c:a:1", "ac3", "-b:a", "96k",
            "-metadata:s:a", "language=eng"]
    # Share elementary streams deliberately. The receiver must resolve service IDs
    # independently even when two PMTs reference the same audio or video PID.
    for number, name, streams in [(1, "ZETA TEST 1", [0, 1]), (2, "ZETA TEST 2", [0, 2]),
                                  (3, "ZETA RADIO", [1]), (4, "ZETA SCRAMBLED", [0, 1])]:
        args += ["-program", f"program_num={number}:title={name}" +
                 "".join(f":st={stream}" for stream in streams)]
    data = bytearray(subprocess.check_output(args + ["-f", "mpegts", "pipe:1"]))
    mark_scrambled(data)
    Path(__file__).with_name("tv-test.ts").write_bytes(data)


if __name__ == "__main__":
    main()
