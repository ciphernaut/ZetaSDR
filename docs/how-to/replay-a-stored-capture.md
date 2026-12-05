# Replay a stored capture

This page shows how to run a mode's decoder over a stored IQ capture, with no radio.

`zeta capture decode --capture <id> --kind aprs_decode [--handler ID] [--packets]` replays a
stored IQ capture into a mode's graph, once and in real time, with no radio and no lease. It
checks a decoder against a recording, or compares two handlers on the same one.
