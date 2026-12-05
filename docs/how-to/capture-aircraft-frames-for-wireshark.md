# Capture aircraft frames for Wireshark

Verified: test captures only

This page stores the Mode S frames of an ADS-B job as a packet file, and opens it in Wireshark.

The ADS-B job can decode by dump1090 or by OnAir. Wireshark reads the frames with the node's
dissector. You need a radio that holds 2.4 MHz at 1090 MHz.

## Before you start

- `modes_show adsb_decode`: `handlers` lists `dump1090` and `onair` with their `state`.
- The `outputs` of each handler list `packet`. dump1090's is its Beast output. OnAir's is the pcap stream that `onair-rx` serves, which the operator installs.
- `source_list` and `job_list`: no rigid holder of the radio has a band that the 2.4 MHz capture window at 1090 MHz cannot share.
- No `adsb_decode` job with the handler you want runs there already. A second start is a `duplicate`.

## Steps

1. Start the decoder with `needs: ["packet"]`, so the policy passes over any handler without packets.

   ```json
   {"op":"job_start","kind":"adsb_decode","source":"<source>","center_hz":1090000000,"bandwidth_hz":2400000,"deviation_hz":null,"sideband":null,"dwell_ms":null,"average":null,"bits":null,"method":null,"bin_hz":null,"audio_policy":null,"dwell_scale":null,"elastic":false,"replace":[],"handler":null,"needs":["packet"]}
   ```

   `handler: null` runs the policy's pick. `"onair"` or `"dump1090"` runs that handler. A job of
   each can run at once on one band. On the CLI: `zeta job start --kind adsb_decode --source <source> --center-hz 1090000000 --bandwidth-hz 2400000 --needs packet [--handler onair]`.

2. Attach a `packets` job to the decoder's id. The record's `handler` says which handler runs.

   ```json
   {"op":"job_attach","kind":"packets","job":"<adsb job id>","language":null,"stream":null}
   ```

3. Install the dissector once, on the machine that runs Wireshark.
4. Download the packet file, and open it in Wireshark.

   ```bash
   mkdir -p ~/.local/lib/wireshark/plugins && cp docs/wireshark/zetasdr.lua ~/.local/lib/wireshark/plugins/
   curl -O -H "Authorization: Bearer $ZETA_SECRET" http://<node>/captures/<id>.pcapng
   ```

## Check the result

`packets_list`: the packet file's `link_type` is `mode_s`. Its `packets` count climbs as aircraft
are heard.

In Wireshark, each packet is one Mode S frame under `DLT_USER 148` (USER1). It is dissected as
ZetaSDR Mode S: downlink format, capability, address, ME and type code, and parity. The info
column reads `DF17 <address>`. The packet comment names the job and its handler.

To list the frames without installing the dissector, run
`tshark -X lua_script:docs/wireshark/zetasdr.lua -r <id>.pcapng -T fields -e zetasdr_modes.df -e zetasdr_modes.aa`.

## Stop

`job_stop` on the packets job, then on the decoder if you no longer need it.

## Troubleshooting

| Symptom | Cause | Fix |
|---|---|---|
| Frames heard within one block share a time | A packet takes the time of the handler's events: the start of the latest block of samples fed to it | Nothing. This is how the time is set. |
| No Mode A/C replies in the packet file | dump1090's Mode A/C replies are read and dropped. Only Mode S frames are captured. | Nothing. |
| The two handlers' packet files look alike | OnAir writes Mode S as `USER0`, and its handler file names that `mode_s` | Nothing: both read the same way. |
| The attach is refused, naming the handler that has packets | The job started without `needs`, and the policy ranked a handler with no packets first | Start the decoder again with `needs: ["packet"]`. |

## Related

- [Capture packets for Wireshark](capture-packets-for-wireshark.md): the packet file of any decoder job.
- [Compare two decoders](compare-two-decoders.md): run dump1090 and OnAir side by side.
- [Modes and handlers](../concepts/modes-and-handlers.md): how the policy picks a handler.
