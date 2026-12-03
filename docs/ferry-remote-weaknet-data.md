# Weak-network benchmark: ferry-remote (UDP and SSH only) vs mosh

- plan: reduced, commit 0eff41cc0
- ferry-remote 0.5.7; mosh 1.4.0 [build mosh 1.4.0]
- kernel 7.0.0-42-generic, TCP congestion control cubic
- network profiles (netem on each direction):
  - P0: LAN: 1 ms RTT (`delay 0.5ms`)
  - P3: weak 4G: 300 ms RTT, ±50 ms jitter, 2% loss each way, 1 Mbit/s (`delay 150ms 25ms distribution normal loss 2% rate 1mbit`)
  - P4: bad Wi-Fi: 100 ms RTT, ±30 ms jitter, ~11% bursty loss each way, 5 Mbit/s (`delay 50ms 15ms distribution normal loss gemodel 5% 40% rate 5mbit`)

Jobs rerun with a fixed harness, replacing the first run's results: T3-120s-P0-F (from 20261204-rerun-t3-120s-p0), T3-120s-P0-FS (from 20261204-rerun-t3-120s-p0), T3-120s-P0-M (from 20261204-rerun-t3-120s-p0).

"no result" counts trials with no answer before the timeout (T0 120 s, T1/T2 30 s in the first run and 180 s in reruns, T3/T4 180 s, T5 120 s); they are left out of the other columns, so a column with many of them understates how bad that case is.

## T0 connection time (s)

| profile | client | n | median (95% CI) | p90 | p99 | max | min | no result |
|---|---|---|---|---|---|---|---|---|
| P0 | ferry-remote (UDP) | 10 | 0.21 (0.21–0.22) | 0.24 | 0.44 | 0.46 | 0.20 | 0 |
| P0 | ferry-remote (SSH only) | 10 | 0.21 (0.21–0.22) | 0.25 | 0.51 | 0.54 | 0.21 | 0 |
| P0 | mosh | 10 | 0.33 (0.32–0.33) | 0.36 | 0.51 | 0.52 | 0.32 | 0 |
| | *ferry-remote (UDP) vs mosh: Mann-Whitney p = 0.0022* | | | | | | | |
| | *ferry-remote (SSH only) vs mosh: Mann-Whitney p = 0.0028* | | | | | | | |
| P3 | ferry-remote (UDP) | 10 | 4.38 (4.18–5.17) | 5.25 | 5.74 | 5.80 | 4.00 | 0 |
| P3 | ferry-remote (SSH only) | 10 | 4.52 (4.24–5.13) | 5.43 | 6.57 | 6.70 | 4.14 | 0 |
| P3 | mosh | 10 | 4.67 (4.51–5.09) | 5.18 | 5.88 | 5.96 | 4.43 | 0 |
| | *ferry-remote (UDP) vs mosh: Mann-Whitney p = 0.38* | | | | | | | |
| | *ferry-remote (SSH only) vs mosh: Mann-Whitney p = 0.27* | | | | | | | |
| P4 | ferry-remote (UDP) | 10 | 3.44 (1.78–7.55) | 10.0 | 17.7 | 18.6 | 1.67 | 0 |
| P4 | ferry-remote (SSH only) | 10 | 2.16 (1.82–3.16) | 4.44 | 13.4 | 14.4 | 1.59 | 0 |
| P4 | mosh | 10 | 4.15 (3.05–4.80) | 4.95 | 4.98 | 4.98 | 2.83 | 0 |
| | *ferry-remote (UDP) vs mosh: Mann-Whitney p = 0.97* | | | | | | | |
| | *ferry-remote (SSH only) vs mosh: Mann-Whitney p = 0.021* | | | | | | | |

## T1 key echo shown (mosh: predicted counts) (ms)

| profile | client | n | median (95% CI) | p90 | p99 | max | min | no result |
|---|---|---|---|---|---|---|---|---|
| P0 | ferry-remote (UDP) | 150 | 1.26 (1.26–1.27) | 1.30 | 1.39 | 1.43 | 1.20 | 0 |
| P0 | ferry-remote (SSH only) | 150 | 1.30 (1.30–1.31) | 1.36 | 1.42 | 1.49 | 1.24 | 0 |
| P0 | mosh | 150 | 10.5 (10.5–10.5) | 15.5 | 28.0 | 28.5 | 10.4 | 0 |
| P0 | mosh --predict=never | 150 | 10.5 (10.5–10.5) | 15.6 | 28.5 | 29.5 | 10.4 | 0 |
| | *ferry-remote (UDP) vs mosh: Mann-Whitney p = 1.1e-50* | | | | | | | |
| | *ferry-remote (SSH only) vs mosh: Mann-Whitney p = 1.1e-50* | | | | | | | |
| P3 | ferry-remote (UDP) | 150 | 0.67 (0.65–0.87) | 1.32 | 340 | 1186 | 0.59 | 0 |
| P3 | ferry-remote (SSH only) | 150 | 0.66 (0.64–0.69) | 1.18 | 322 | 348 | 0.58 | 0 |
| P3 | mosh | 150 | 0.58 (0.53–0.78) | 1.14 | 349 | 378 | 0.46 | 0 |
| P3 | mosh --predict=never | 150 | 322 (313–331) | 408 | 828 | 996 | 219 | 0 |
| | *ferry-remote (UDP) vs mosh: Mann-Whitney p = 6.9e-08* | | | | | | | |
| | *ferry-remote (SSH only) vs mosh: Mann-Whitney p = 6.2e-06* | | | | | | | |
| P4 | ferry-remote (UDP) | 150 | 0.65 (0.64–0.65) | 0.96 | 101 | 421 | 0.57 | 0 |
| P4 | ferry-remote (SSH only) | 150 | 0.65 (0.64–0.65) | 0.99 | 121 | 1041 | 0.56 | 0 |
| P4 | mosh | 150 | 0.50 (0.50–0.51) | 0.80 | 127 | 151 | 0.45 | 0 |
| P4 | mosh --predict=never | 150 | 126 (119–133) | 356 | 571 | 657 | 57.5 | 0 |
| | *ferry-remote (UDP) vs mosh: Mann-Whitney p = 5.4e-22* | | | | | | | |
| | *ferry-remote (SSH only) vs mosh: Mann-Whitney p = 2.7e-24* | | | | | | | |

## T1 key echo confirmed by the server (ms)

| profile | client | n | median (95% CI) | p90 | p99 | max | min | no result |
|---|---|---|---|---|---|---|---|---|
| P0 | ferry-remote (UDP) | 150 | 1.86 (1.85–2.05) | 2.17 | 2.44 | 2.91 | 1.74 | 0 |
| P0 | ferry-remote (SSH only) | 150 | 1.89 (1.88–1.92) | 2.19 | 2.68 | 2.77 | 1.77 | 0 |
| P0 | mosh | 150 | 11.0 (11.0–11.0) | 16.0 | 28.5 | 28.9 | 10.8 | 0 |
| P0 | mosh --predict=never | 150 | 11.0 (11.0–11.2) | 16.3 | 29.0 | 30.0 | 10.8 | 0 |
| | *ferry-remote (UDP) vs mosh: Mann-Whitney p = 1.1e-50* | | | | | | | |
| | *ferry-remote (SSH only) vs mosh: Mann-Whitney p = 1.1e-50* | | | | | | | |
| P3 | ferry-remote (UDP) | 150 | 305 (298–311) | 348 | 398 | 1187 | 227 | 0 |
| P3 | ferry-remote (SSH only) | 150 | 333 (324–339) | 372 | 880 | 1191 | 223 | 0 |
| P3 | mosh | 150 | 320 (313–328) | 407 | 701 | 1044 | 230 | 0 |
| P3 | mosh --predict=never | 150 | 323 (315–331) | 408 | 828 | 997 | 219 | 0 |
| | *ferry-remote (UDP) vs mosh: Mann-Whitney p = 0.00049* | | | | | | | |
| | *ferry-remote (SSH only) vs mosh: Mann-Whitney p = 0.039* | | | | | | | |
| P4 | ferry-remote (UDP) | 150 | 105 (102–112) | 155 | 515 | 706 | 50.6 | 0 |
| P4 | ferry-remote (SSH only) | 150 | 125 (120–130) | 548 | 1435 | 1503 | 65.4 | 0 |
| P4 | mosh | 150 | 122 (119–127) | 226 | 517 | 612 | 63.5 | 0 |
| P4 | mosh --predict=never | 150 | 127 (119–134) | 356 | 572 | 657 | 58.2 | 0 |
| | *ferry-remote (UDP) vs mosh: Mann-Whitney p = 2.1e-07* | | | | | | | |
| | *ferry-remote (SSH only) vs mosh: Mann-Whitney p = 0.19* | | | | | | | |

## T2 unpredictable round trip (ms)

| profile | client | n | median (95% CI) | p90 | p99 | max | min | no result |
|---|---|---|---|---|---|---|---|---|
| P0 | ferry-remote (UDP) | 150 | 1.82 (1.81–1.85) | 2.12 | 2.70 | 3.08 | 1.69 | 0 |
| P0 | ferry-remote (SSH only) | 150 | 1.87 (1.85–1.89) | 2.16 | 2.83 | 3.42 | 1.71 | 0 |
| P0 | mosh | 150 | 11.1 (11.0–11.1) | 14.5 | 26.2 | 26.8 | 10.8 | 0 |
| | *ferry-remote (UDP) vs mosh: Mann-Whitney p = 1.1e-50* | | | | | | | |
| | *ferry-remote (SSH only) vs mosh: Mann-Whitney p = 1.1e-50* | | | | | | | |
| P3 | ferry-remote (UDP) | 150 | 305 (298–314) | 347 | 373 | 376 | 201 | 0 |
| P3 | ferry-remote (SSH only) | 150 | 330 (325–337) | 373 | 874 | 1476 | 232 | 0 |
| P3 | mosh | 150 | 317 (310–330) | 402 | 885 | 1103 | 218 | 0 |
| | *ferry-remote (UDP) vs mosh: Mann-Whitney p = 0.00017* | | | | | | | |
| | *ferry-remote (SSH only) vs mosh: Mann-Whitney p = 0.2* | | | | | | | |
| P4 | ferry-remote (UDP) | 150 | 108 (103–110) | 145 | 594 | 637 | 49.6 | 0 |
| P4 | ferry-remote (SSH only) | 150 | 124 (118–130) | 547 | 1742 | 2018 | 67.8 | 0 |
| P4 | mosh | 150 | 120 (117–128) | 339 | 565 | 653 | 61.8 | 0 |
| | *ferry-remote (UDP) vs mosh: Mann-Whitney p = 4.9e-05* | | | | | | | |
| | *ferry-remote (SSH only) vs mosh: Mann-Whitney p = 0.087* | | | | | | | |

## T3 recovery after an outage (s)

| profile | client | n | median (95% CI) | p90 | p99 | max | min | no result |
|---|---|---|---|---|---|---|---|---|
| P0, 5 s outage | ferry-remote (UDP) | 8 | 0.09 (0.09–0.09) | 0.10 | 0.13 | 0.14 | 0.07 | 0 |
| P0, 5 s outage | ferry-remote (SSH only) | 8 | 1.48 (1.44–1.51) | 1.51 | 1.53 | 1.53 | 1.40 | 0 |
| P0, 5 s outage | mosh | 8 | 0.09 (0.06–0.11) | 0.24 | 0.53 | 0.56 | 0.02 | 0 |
| | *ferry-remote (UDP) vs mosh: Mann-Whitney p = 0.51* | | | | | | | |
| | *ferry-remote (SSH only) vs mosh: Mann-Whitney p = 0.00016* | | | | | | | |
| P0, 30 s outage | ferry-remote (UDP) | 8 | 0.09 (0.09–0.09) | 0.09 | 0.09 | 0.09 | 0.09 | 0 |
| P0, 30 s outage | ferry-remote (SSH only) | 8 | 3.72 (3.71–3.72) | 3.72 | 3.73 | 3.73 | 3.70 | 0 |
| P0, 30 s outage | mosh | 8 | 0.08 (0.04–0.26) | 0.32 | 0.44 | 0.46 | 0.02 | 0 |
| | *ferry-remote (UDP) vs mosh: Mann-Whitney p = 0.44* | | | | | | | |
| | *ferry-remote (SSH only) vs mosh: Mann-Whitney p = 0.00016* | | | | | | | |
| P0, 120 s outage | ferry-remote (UDP) | 8 | 0.44 (0.20–0.89) | 0.89 | 0.90 | 0.90 | 0.09 | 0 |
| P0, 120 s outage | ferry-remote (SSH only) | 8 | 0.66 (0.32–2.85) | 4.15 | 4.32 | 4.34 | 0.24 | 0 |
| P0, 120 s outage | mosh | 8 | 0.09 (0.06–0.11) | 0.38 | 0.96 | 1.02 | 0.04 | 0 |
| | *ferry-remote (UDP) vs mosh: Mann-Whitney p = 0.028* | | | | | | | |
| | *ferry-remote (SSH only) vs mosh: Mann-Whitney p = 0.003* | | | | | | | |
| P3, 5 s outage | ferry-remote (UDP) | 8 | 0.34 (0.30–0.36) | 0.36 | 0.37 | 0.37 | 0.25 | 0 |
| P3, 5 s outage | ferry-remote (SSH only) | 8 | 4.16 (1.25–4.47) | 4.49 | 4.54 | 4.54 | 0.76 | 0 |
| P3, 5 s outage | mosh | 8 | 0.32 (0.23–0.38) | 0.55 | 0.91 | 0.95 | 0.20 | 0 |
| | *ferry-remote (UDP) vs mosh: Mann-Whitney p = 0.96* | | | | | | | |
| | *ferry-remote (SSH only) vs mosh: Mann-Whitney p = 0.00031* | | | | | | | |
| P3, 30 s outage | ferry-remote (UDP) | 8 | 1.81 (1.46–1.86) | 1.87 | 1.87 | 1.87 | 1.45 | 0 |
| P3, 30 s outage | ferry-remote (SSH only) | 8 | 8.29 (8.14–8.45) | 8.51 | 8.61 | 8.62 | 8.09 | 0 |
| P3, 30 s outage | mosh | 8 | 0.43 (0.29–0.66) | 0.68 | 0.73 | 0.74 | 0.27 | 0 |
| | *ferry-remote (UDP) vs mosh: Mann-Whitney p = 0.00016* | | | | | | | |
| | *ferry-remote (SSH only) vs mosh: Mann-Whitney p = 0.00016* | | | | | | | |
| P3, 120 s outage | ferry-remote (UDP) | 8 | 1.45 (1.37–1.53) | 1.56 | 1.62 | 1.63 | 1.35 | 0 |
| P3, 120 s outage | ferry-remote (SSH only) | 8 | 9.44 (8.51–11.2) | 11.5 | 12.0 | 12.0 | 6.79 | 0 |
| P3, 120 s outage | mosh | 8 | 0.73 (0.64–1.66) | 2.54 | 4.41 | 4.62 | 0.62 | 0 |
| | *ferry-remote (UDP) vs mosh: Mann-Whitney p = 0.1* | | | | | | | |
| | *ferry-remote (SSH only) vs mosh: Mann-Whitney p = 0.00016* | | | | | | | |
| P4, 5 s outage | ferry-remote (UDP) | 8 | 0.13 (0.10–0.33) | 0.60 | 1.18 | 1.24 | 0.07 | 0 |
| P4, 5 s outage | ferry-remote (SSH only) | 8 | 4.17 (0.69–9.02) | 9.34 | 10.0 | 10.1 | 0.41 | 0 |
| P4, 5 s outage | mosh | 8 | 0.11 (0.09–0.14) | 0.24 | 0.43 | 0.45 | 0.08 | 0 |
| | *ferry-remote (UDP) vs mosh: Mann-Whitney p = 0.65* | | | | | | | |
| | *ferry-remote (SSH only) vs mosh: Mann-Whitney p = 0.00031* | | | | | | | |
| P4, 30 s outage | ferry-remote (UDP) | 8 | 1.36 (0.98–1.53) | 1.86 | 2.54 | 2.62 | 0.73 | 0 |
| P4, 30 s outage | ferry-remote (SSH only) | 8 | 5.57 (5.48–6.04) | 7.07 | 9.21 | 9.45 | 5.34 | 0 |
| P4, 30 s outage | mosh | 8 | 0.16 (0.11–0.55) | 0.72 | 0.76 | 0.76 | 0.10 | 0 |
| | *ferry-remote (UDP) vs mosh: Mann-Whitney p = 0.00031* | | | | | | | |
| | *ferry-remote (SSH only) vs mosh: Mann-Whitney p = 0.00016* | | | | | | | |
| P4, 120 s outage | ferry-remote (UDP) | 8 | 0.87 (0.75–1.13) | 1.25 | 1.34 | 1.35 | 0.54 | 0 |
| P4, 120 s outage | ferry-remote (SSH only) | 8 | 10.6 (7.77–16.6) | 19.9 | 26.5 | 27.2 | 6.06 | 0 |
| P4, 120 s outage | mosh | 8 | 0.33 (0.29–1.19) | 1.24 | 1.32 | 1.33 | 0.27 | 0 |
| | *ferry-remote (UDP) vs mosh: Mann-Whitney p = 0.05* | | | | | | | |
| | *ferry-remote (SSH only) vs mosh: Mann-Whitney p = 0.00016* | | | | | | | |

## T4 recovery after the client's address changes (s)

| profile | client | n | median (95% CI) | p90 | p99 | max | min | no result |
|---|---|---|---|---|---|---|---|---|
| P0 | ferry-remote (UDP) | 8 | 0.10 (0.10–0.10) | 0.10 | 0.10 | 0.10 | 0.10 | 0 |
| P0 | ferry-remote (SSH only) | 8 | 10.6 (10.6–10.7) | 10.7 | 10.7 | 10.7 | 10.6 | 0 |
| P0 | mosh | 8 | 0.20 (0.19–0.20) | 0.20 | 0.20 | 0.20 | 0.09 | 0 |
| | *ferry-remote (UDP) vs mosh: Mann-Whitney p = 0.01* | | | | | | | |
| | *ferry-remote (SSH only) vs mosh: Mann-Whitney p = 0.00016* | | | | | | | |
| P3 | ferry-remote (UDP) | 8 | 0.38 (0.35–0.39) | 0.39 | 0.40 | 0.40 | 0.34 | 0 |
| P3 | ferry-remote (SSH only) | 8 | 15.3 (14.8–15.9) | 16.0 | 16.1 | 16.1 | 14.4 | 0 |
| P3 | mosh | 8 | 3.32 (0.66–3.42) | 4.32 | 6.21 | 6.42 | 0.42 | 0 |
| | *ferry-remote (UDP) vs mosh: Mann-Whitney p = 0.00016* | | | | | | | |
| | *ferry-remote (SSH only) vs mosh: Mann-Whitney p = 0.00016* | | | | | | | |
| P4 | ferry-remote (UDP) | 8 | 0.16 (0.14–0.43) | 0.43 | 0.45 | 0.45 | 0.13 | 0 |
| P4 | ferry-remote (SSH only) | 8 | 12.6 (12.0–21.8) | 22.3 | 23.3 | 23.4 | 11.8 | 0 |
| P4 | mosh | 8 | 3.05 (0.27–6.14) | 7.04 | 8.91 | 9.12 | 0.13 | 0 |
| | *ferry-remote (UDP) vs mosh: Mann-Whitney p = 0.065* | | | | | | | |
| | *ferry-remote (SSH only) vs mosh: Mann-Whitney p = 0.00016* | | | | | | | |

## T5 Ctrl-C during an output flood until FLOODSTOP shows (ms)

| profile | client | n | median (95% CI) | p90 | p99 | max | min | no result |
|---|---|---|---|---|---|---|---|---|
| P0 | ferry-remote (UDP) | 5 | 24.5 (19.4–39.7) | 35.7 | 39.3 | 39.7 | 19.4 | 0 |
| P0 | ferry-remote (SSH only) | 5 | 34.1 (32.0–40.9) | 40.4 | 40.8 | 40.9 | 32.0 | 0 |
| P0 | mosh | 5 | 16.6 (16.2–35.8) | 35.7 | 35.8 | 35.8 | 16.2 | 0 |
| | *ferry-remote (UDP) vs mosh: Mann-Whitney p = 0.42* | | | | | | | |
| | *ferry-remote (SSH only) vs mosh: Mann-Whitney p = 0.22* | | | | | | | |
| P3 | ferry-remote (UDP) | 5 | 356 (337–434) | 412 | 431 | 434 | 337 | 0 |
| P3 | ferry-remote (SSH only) | 5 | 1427 (1195–1646) | 1601 | 1641 | 1646 | 1195 | 0 |
| P3 | mosh | 5 | 416 (356–527) | 495 | 524 | 527 | 356 | 0 |
| | *ferry-remote (UDP) vs mosh: Mann-Whitney p = 0.22* | | | | | | | |
| | *ferry-remote (SSH only) vs mosh: Mann-Whitney p = 0.0079* | | | | | | | |
| P4 | ferry-remote (UDP) | 5 | 312 (107–876) | 728 | 861 | 876 | 107 | 0 |
| P4 | ferry-remote (SSH only) | 5 | 1125 (795–1895) | 1626 | 1868 | 1895 | 795 | 0 |
| P4 | mosh | 5 | 160 (90.6–475) | 349 | 463 | 475 | 90.6 | 0 |
| | *ferry-remote (UDP) vs mosh: Mann-Whitney p = 0.55* | | | | | | | |
| | *ferry-remote (SSH only) vs mosh: Mann-Whitney p = 0.0079* | | | | | | | |

## T3 keys typed during the outage arrived exactly once

| profile, outage | client | trials ok |
|---|---|---|
| P0, 5 s | ferry-remote (UDP) | 8/8 |
| P0, 5 s | ferry-remote (SSH only) | 8/8 |
| P0, 5 s | mosh | 8/8 |
| P0, 30 s | ferry-remote (UDP) | 8/8 |
| P0, 30 s | ferry-remote (SSH only) | 8/8 |
| P0, 30 s | mosh | 8/8 |
| P0, 120 s | ferry-remote (UDP) | 8/8 |
| P0, 120 s | ferry-remote (SSH only) | 8/8 |
| P0, 120 s | mosh | 8/8 |
| P3, 5 s | ferry-remote (UDP) | 8/8 |
| P3, 5 s | ferry-remote (SSH only) | 8/8 |
| P3, 5 s | mosh | 8/8 |
| P3, 30 s | ferry-remote (UDP) | 8/8 |
| P3, 30 s | ferry-remote (SSH only) | 8/8 |
| P3, 30 s | mosh | 8/8 |
| P3, 120 s | ferry-remote (UDP) | 8/8 |
| P3, 120 s | ferry-remote (SSH only) | 8/8 |
| P3, 120 s | mosh | 8/8 |
| P4, 5 s | ferry-remote (UDP) | 8/8 |
| P4, 5 s | ferry-remote (SSH only) | 8/8 |
| P4, 5 s | mosh | 8/8 |
| P4, 30 s | ferry-remote (UDP) | 8/8 |
| P4, 30 s | ferry-remote (SSH only) | 8/8 |
| P4, 30 s | mosh | 8/8 |
| P4, 120 s | ferry-remote (UDP) | 8/8 |
| P4, 120 s | ferry-remote (SSH only) | 8/8 |
| P4, 120 s | mosh | 8/8 |

## T5 bytes received after Ctrl-C (median, KiB)

| profile | client | KiB |
|---|---|---|
| P0 | ferry-remote (UDP) | 36 |
| P0 | ferry-remote (SSH only) | 1065 |
| P0 | mosh | 1 |
| P3 | ferry-remote (UDP) | 20 |
| P3 | ferry-remote (SSH only) | 79 |
| P3 | mosh | 1 |
| P4 | ferry-remote (UDP) | 8 |
| P4 | ferry-remote (SSH only) | 47 |
| P4 | mosh | 2 |

## T6 bytes on the wire, both directions (median, KiB)

| profile | client | idle 60 s | typing 100 keys |
|---|---|---|---|
| P0 | ferry-remote (UDP) | 3.7 | 28.3 |
| P0 | ferry-remote (SSH only) | 11.2 | 94.0 |
| P0 | mosh | 7.6 | 51.4 |
| P3 | ferry-remote (UDP) | 4.4 | 44.0 |
| P3 | ferry-remote (SSH only) | 10.9 | 87.0 |
| P3 | mosh | 7.0 | 44.5 |
| P4 | ferry-remote (UDP) | 4.5 | 46.2 |
| P4 | ferry-remote (SSH only) | 11.6 | 56.5 |
| P4 | mosh | 6.8 | 53.0 |

## T7 session survives the client being killed

| profile | client | survived |
|---|---|---|
| P0 | ferry-remote (UDP) | 3/3 |
| P0 | ferry-remote (SSH only) | 3/3 |
| P0 | mosh | 0/3 |
| P3 | ferry-remote (UDP) | 3/3 |
| P3 | ferry-remote (SSH only) | 3/3 |
| P3 | mosh | 0/3 |
| P4 | ferry-remote (UDP) | 3/3 |
| P4 | ferry-remote (SSH only) | 3/3 |
| P4 | mosh | 0/3 |

## T8 lines of a 5000-line output the client's terminal ends up with

| profile | client | lines (median) |
|---|---|---|
| P0 | ferry-remote (UDP) | 5000/5000 |
| P0 | ferry-remote (SSH only) | 5000/5000 |
| P0 | mosh | 28/5000 |
| P3 | ferry-remote (UDP) | 5000/5000 |
| P3 | ferry-remote (SSH only) | 5000/5000 |
| P3 | mosh | 28/5000 |
| P4 | ferry-remote (UDP) | 5000/5000 |
| P4 | ferry-remote (SSH only) | 5000/5000 |
| P4 | mosh | 28/5000 |

## Calibration: P0 T2 run alone vs in parallel (median ms)

| client | alone | in parallel |
|---|---|---|
| ferry-remote (UDP) | 1.80 | 1.82 |
| ferry-remote (SSH only) | 1.82 | 1.87 |
| mosh | 10.93 | 11.06 |

