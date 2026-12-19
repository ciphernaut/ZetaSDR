# Decode utility meters with rtlamr

Verified: test captures only

This page starts `meters_decode` on a radio: rtlamr decoding the ERT utility meters of one band,
through the node's rtl_tcp bridge.

## Before you start

- A radio covering 902-928 MHz, at 2.36 MHz wide for the row's whole band.
- rtlamr on the node's host. There is no Debian package; build it with Go:
  `go install github.com/bemasher/rtlamr@latest`.
- rtlamr on the node's `PATH`, or named by `ZETA_HANDLER_RTLAMR`.
- `zeta modes list` reading `meters_decode` `ready`, with the rtlamr it found.
- A host with one login account. The bridge serves the band's IQ on a loopback port; see
  [Secure a node](secure-a-node.md#a-program-the-node-serves-iq-to).

These meters are a North American system. Outside region 2, expect none on the air.

## What the row gives a job

rtlamr reads only from an rtl_tcp server. The row's job serves its band to rtlamr through the
node's bridge, as an RTL-SDR's `rtl_tcp` would. Each event is one message of one meter.

| Field | What it is |
|---|---|
| `meter` | the subject: the meter's id, whatever message type carried it; one row per meter in the Subjects tab |
| `type` | the message type: `SCM`, `SCM+`, `IDM`, `NetIDM`, `R900` or `R900BCD` |
| `ert_type` | the meter's ERT type, the commodity it measures; R900 messages carry none |
| `consumption` | the meter's reading, in the meter's own units |

The event's `summary` reads the message type, the meter and its reading. Each event carries
`access: "restricted"`. A meter's id and reading belong to a household, so treat them as you
would pager text.

## The rate rtlamr is served

rtlamr derives its timing from the rate it asks its server for. It asks for 32768 samples a
second for each sample of a chip. The row passes it `-symbollength=72`, so it asks for
2,359,296 Hz.

The bridge always delivers the row's `input.rate_hz`, 2,359,296 Hz. The lease decides the band,
and the bridge ignores rtlamr's own tuning. The job's context shows all three numbers under
`external.rtl_tcp`.

| Field | What it is |
|---|---|
| `requested_hz` | the rate rtlamr asked for |
| `leased_hz` | the band the lease gave the job |
| `delivered_hz` | the rate the bridge writes to rtlamr |

A job's band can be narrower than 2.36 MHz, down to 100 kHz. The bridge resamples it to the
delivered rate. A meter hops across the whole span, so a narrower band hears fewer of its
messages.

## The message types

The row's option `msgtype` names the messages rtlamr looks for. The default is `scm`, rtlamr's
own default.

| `msgtype` | Messages |
|---|---|
| `scm` | Standard Consumption Messages |
| `scm+` | SCM+ |
| `idm`, `netidm` | Interval Data Messages, of meters and of net meters |
| `r900`, `r900bcd` | Neptune R900 water meters |
| `all` | `scm`, `scm+`, `idm` and `r900` together |

The message types do not share one id space. Under `all`, two meters of different types
with the same id number would share one row. A band of 100 kHz is the narrowest the row
takes, not a recommendation: a meter hops, so a wide band hears more.

## Steps

1. Ask what the node found for the row:

   ```bash
   zeta modes list
   ```

2. Start the job on rtlamr's default centre, the whole band wide, for every message type:

   ```bash
   zeta job start --kind meters_decode --source <id> --center-hz 912600000 \
     --bandwidth-hz 2359296 --option msgtype=all
   ```

3. Read the messages from the page, or from the job's streams:

   ```bash
   zeta job list
   zeta stream tail --stream <stream> --max-frames 20 --timeout-ms 60000
   ```

## Check the result

- Each message is one event naming its meter, such as `SCM 12345678 123456`.
- A meter keeps one row in the Subjects tab, whatever message type it sends.
- `zeta job context --job <id>` shows `external.rtl_tcp`, its `requested_hz` equal to its
  `delivered_hz`. A running job can show `requested_hz` as null: read it again after the job
  stops.

## Check the mode row against its recording

Each row is proved by its own test, which for `meters_decode` replays one meter's message
through the shipped row and the bridge:

```bash
zeta modes check meters_decode --strict
```

The test recording is `modes/fixtures/meters-912600k.sigmf-meta`, made by
`modes/fixtures/make-meters-test.py`. The script builds one SCM of a made-up meter from the
format's public description.

## Troubleshooting

| Symptom | Cause | Fix |
|---|---|---|
| `meters_decode` reads `unavailable`, `rtlamr missing` | rtlamr is not on the node's `PATH` | Install it, put it on the `PATH` or set `ZETA_HANDLER_RTLAMR`, then run `zeta modes reload`. |
| No events, and the node's log has rtlamr's `not keeping up with rtl_tcp` | a copy of the row delivers a rate other than the one rtlamr asks for | Set the copy's `input.rate_hz` to 32768 times its `-symbollength`. |

## Related

- [Decode ISM remote controls and sensors](decode-ism-sensors.md): rtl_433 on the other ISM bands.
- [The licence page](../reference/licensing.md): why rtlamr runs as its own process.
