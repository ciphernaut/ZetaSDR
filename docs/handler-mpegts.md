# Handler MPEG transport output

A handler listens on the allocated IPv4 loopback TCP port. The first byte of each connection starts a 188-byte MPEG-TS packet. TCP reads may split packets anywhere. Preserve the received transport error indicator. A handler may insert timing and discontinuity marks as payload-only null packets. A reader accepts ordinary unmarked streams.

| Byte offset | Value |
|---|---|
| 0–3 | Header `47 1f ff 10` (the low continuity nibble may vary) |
| 4–11 | Eight ASCII bytes `ZETATSMK` |
| 12 | Version 1 |
| 13 | Kind 1 for time, 2 for gap |
| 14–21 | Unsigned 64-bit integer, most significant byte first |
| 22–187 | Stuffing, 0xff |

Time counts complex input samples from the beginning of this handler run at the declared input rate. A count of 256 ends in `00 00 00 00 00 00 01 00`. Send a time mark at connection and at least every quarter second of input while delivering locked data. A gap gives the count of discarded received packets. Zero signals loss of continuity with unknown loss, such as lock loss. Emit the gap before the next retained packet and anchor that run with a fresh time mark. Mark packets do not contribute to discarded-packet counts. Treat unrecognised tags, versions and kinds as ordinary null packets.
