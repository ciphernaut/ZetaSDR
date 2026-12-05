# Capture packets for Wireshark

This page shows how to write a decoder job's frames to a pcapng file and fetch it.

`zeta job attach --kind packets --job <id>` writes a decoder job's frames to a pcapng file for
Wireshark, each packet with the frame's own time and a comment naming the job, source and
frequency. `zeta packets list` lists the captures, `GET /captures/<id>.pcapng` downloads one
(while it is still being written too) and `zeta packets delete --capture <id>` removes one. A
packet capture does not resume on a restart.
