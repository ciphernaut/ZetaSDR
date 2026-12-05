# Capture packets for Wireshark

Verified: test captures only

This page writes a decoder job's frames to a packet file, and fetches the file for Wireshark.

`zeta job attach --kind packets --job <id>` writes the frames to a pcapng file. Each packet has
the frame's own time, and a comment that names the job, source and frequency.

| Command | What it does |
|---|---|
| `zeta packets list` | Lists the packet files. |
| `GET /captures/<id>.pcapng` | Downloads one, while it is still being written too. |
| `zeta packets delete --capture <id>` | Removes one. |

A packet capture does not resume on a restart. The example uses an `aprs_decode` job. 144.8 MHz is
the mode row's own centre.

## Before you start

- `job_list`: the `aprs_decode` job is `running`, and no `packets` job is attached to it yet.
- `packets_list` does not already hold its file.

## Steps

1. Attach a `packets` job to the decoder's id from `job_list`.

   ```json
   {"op":"job_attach","kind":"packets","job":"<aprs job id>","language":null,"stream":null}
   ```

2. Download the packet file while it records, and open it in Wireshark.

   ```bash
   curl -O -H "Authorization: Bearer $ZETA_SECRET" http://<node>/captures/<id>.pcapng
   ```

## Check the result

The new job's context shows `capture`, the packet file's id. Its `packets` and `bytes` climb as
traffic arrives. Wireshark dissects AX.25 and APRS. Each packet's comment names the job, source
and frequency.

## Stop

`job_stop` on the packets job. The file stays listed until `packets_delete`.

## Troubleshooting

| Symptom | Cause | Fix |
|---|---|---|
| The job is `stopped` with the note `packet capture does not resume: attach again` | The node restarted | Attach again, for a fresh packet file. |
| Wireshark shows a frame row's packets as raw bytes | A frame row's packet file is `USER0` | Bind a user dissector under DLT_USER to read it. |

## Related

- [Capture aircraft frames for Wireshark](capture-aircraft-frames-for-wireshark.md): Mode S frames, with the node's dissector.
- [Decode APRS on 2 m](decode-aprs-on-2-m.md): start the `aprs_decode` job.
- [Glossary: packet file](../reference/glossary.md#packet-file).
