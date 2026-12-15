SatDump 1.2.2's answers to GET /api, saved by the Task 27 trial run (plan 56, Phase
56.5) on the build host, 2026-12-10. Every input the trial fed SatDump was synthesised;
nothing was taken off the air. The bodies are as SatDump served them, and the whole
response shows one answer with its headers. Copied from the trial's keep directory
(~/.cache/plan56-findings/t27-satdump-keep/) with a `satdump-1.2.2-` prefix.

  satdump-1.2.2-status-lrpt-locked.json          meteor_m2-x_lrpt locked on the synthetic
                                                coded signal
  satdump-1.2.2-status-lrpt-no-lock.json         the same pipeline on random OQPSK
                                                symbols: carrier, no frames
  satdump-1.2.2-status-lrpt-80k-no-signal.json   meteor_m2-x_lrpt_80k on noise: the
                                                parent key is meteor_lrpt_decoder
  satdump-1.2.2-status-lrpt-wrong-format-null-freq.json   input read in the wrong sample
                                                format: "freq": null, rs_avg garbage
  satdump-1.2.2-status-noaa_apt-running.json     noaa_apt: unsynced_lines only
  satdump-1.2.2-status-lrpt-finishing-after-timeout.json  answered after --timeout,
                                                while the pictures were being written
  satdump-1.2.2-status-response-with-headers.txt one whole response, headers included
