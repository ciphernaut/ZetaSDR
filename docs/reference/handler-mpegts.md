# Handler MPEG transport output

A handler listens on the allocated IPv4 loopback TCP port. The first byte of each connection starts a 188-byte MPEG-TS packet. TCP reads may split packets anywhere. Preserve the received transport error indicator. A handler can insert timing and discontinuity marks as payload-only null packets. A reader accepts ordinary unmarked streams.

| Byte offset | Value |
|---|---|
| 0–3 | Header `47 1f ff 10` (the low continuity nibble may vary) |
| 4–11 | Eight ASCII bytes `ZETATSMK` |
| 12 | Version 1 |
| 13 | Kind 1 for time, 2 for gap |
| 14–21 | Unsigned 64-bit integer, most significant byte first |
| 22–187 | Stuffing, 0xff |

Time counts complex input samples from the beginning of this handler run at the declared input rate. A count of 256 ends in `00 00 00 00 00 00 01 00`. Send a time mark at connection and at least every quarter second of input while delivering locked data. A gap gives the count of discarded received packets. Zero signals loss of continuity with unknown loss, such as lock loss. Emit the gap before the next retained packet and anchor that run with a fresh time mark. Mark packets do not contribute to discarded-packet counts. Treat unrecognised tags, versions and kinds as ordinary null packets.

The node keeps one connection open while the handler runs. When the handler closes it, or a read fails, while the input goes on, the node notes the loss once per reason as `external.transport` and connects again: first after 100 ms, then doubling to 1 s while the port refuses. The node treats each new connection as a gap of unknown loss. It drops any partial packet from the old connection and flags the next batch downstream as a gap. The tables and continuity counters start over, and timing waits for the new connection's first time mark. Once the input is done, the closed connection ends the reader.

## The node's own mark: flagged packets dropped

A handler never sends this mark; the node writes it. A service's filter (`ts_service`) drops a packet of its programme whose transport error indicator is set. For each batch in which it dropped any, it adds one payload-only null packet to the programme's stream. The programme's decoder (`av_decode`) counts these marks, together with breaks in each PID's continuity counter, as damaged reception. While its input shows damage, it does not count the missing pictures against the host's load. A program that reads the stream ignores the null packet.

| Byte offset | Value |
|---|---|
| 0–3 | Header `47 1f ff 10` |
| 4–11 | Eight ASCII bytes `ZETAFLAG` |
| 12–15 | Unsigned 32-bit count of the flagged packets dropped from that batch, most significant byte first |
| 16–187 | Stuffing, 0xff |
