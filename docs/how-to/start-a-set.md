# Start a named set

This page shows how to start a daily setup of several jobs as one operation.

A named set is a daily setup as one operation: several `job_start` and `plan_start` members, each
on a radio role (`wide`, `second`) rather than a source. The built-in sets are `sets/*.json`
(`airband`, `airband_vhf`, `airband_vhf_and_sos`, `ais`, `pagers_au`); your own go in `--sets-dir
PATH` (default `$XDG_CONFIG_HOME/zetasdr/sets`), and a serving node reads that directory again
whenever its files change. A set file never names a source; [sets/README.md](../../sets/README.md)
is the file format.

```bash
zeta sets                                                     # the sets, with their roles and members
zeta set start --set airband --radio wide=<id>,second=<id>    # no --radio: the node picks
zeta set start --set airband --members acars,adsb             # only some members
zeta set start --set airband --prefer b210                    # unmapped roles try b210 first
zeta set stop --set airband                                   # stops the jobs this set started
```

A member whose program the host lacks is refused at start and the rest start. [Run airband data links as a set](run-airband-data-links.md)
has the airband set worked through.
