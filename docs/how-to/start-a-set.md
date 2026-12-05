# Start a named set

This page starts a daily setup of several jobs as one operation.

A named set holds several `job_start` and `plan_start` members. Each member is on a radio role,
such as `wide` or `second`, rather than a source. A set file never names a source.
[sets/README.md](../../sets/README.md) gives the file format.

## Before you start

- The built-in sets are `sets/*.json`: `airband`, `airband_vhf`, `airband_vhf_and_sos`, `ais` and `pagers_au`.
- Your own sets go in `--sets-dir PATH`. The default is `$XDG_CONFIG_HOME/zetasdr/sets`.
- A serving node reads that directory again whenever its files change.

## Steps

1. List the sets, with their roles and members.
2. Start a set, mapping each role to a source id. Without `--radio`, the node picks.
3. Stop the set when you are done. That stops only the jobs this set started.

```bash
zeta sets                                                     # the sets, with their roles and members
zeta set start --set airband --radio wide=<id>,second=<id>    # no --radio: the node picks
zeta set start --set airband --members acars,adsb             # only some members
zeta set start --set airband --prefer b210                    # unmapped roles try b210 first
zeta set stop --set airband                                   # stops the jobs this set started
```

`--members` starts only some members. `--prefer` names a source that unmapped roles try first.

## Check the result

`zeta sets` shows the set `running`, with the sources and each job. The node refuses a member whose
program the host lacks, and starts the rest.

## Related

- [Run airband data links as a set](run-airband-data-links.md): the airband set, worked through.
- [About the recipes](recipes.md): a set is the stored form of a recipe.
- [Glossary: set](../reference/glossary.md#set).
