# Capture packets for Wireshark

Verified: test captures only

This page shows how to write a decoder job's frames to a pcapng file and fetch it.

`zeta job attach --kind packets --job <id>` writes a decoder job's frames to a pcapng file for
Wireshark, each packet with the frame's own time and a comment naming the job, source and
frequency. `zeta packets list` lists the captures, `GET /captures/<id>.pcapng` downloads one
(while it is still being written too) and `zeta packets delete --capture <id>` removes one. A
packet capture does not resume on a restart.

It needs a running `aprs_decode` job (144.8 MHz is the row's own centre).

## Before you start

`job_list`: the `aprs_decode` job is `running` and has not been captured. `packets_list` does not already hold its file.

## Attach

One op; the job is the decoder's id from `job_list`.

```json
{"op":"job_attach","kind":"packets","job":"<aprs job id>","language":null,"stream":null}
```

## Check the result

The new job's context shows `capture` (the id), and `packets` and `bytes` climb as traffic arrives. Download while it records and open it:

```bash
curl -O -H "Authorization: Bearer $ZETA_SECRET" http://<node>/captures/<id>.pcapng
```

Wireshark dissects AX.25 and APRS; each packet's comment names the job, source and frequency.

## Stop

`job_stop` on the packets job; the file stays listed until `packets_delete`.

## Troubleshooting

A node restart leaves the job `stopped` with the note `packet capture does not resume: attach again`; attach again for a fresh capture. A frame row's capture is `USER0`: bind a user dissector under DLT_USER to read it past the raw bytes.
