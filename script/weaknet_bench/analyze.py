#!/usr/bin/env python3
"""Turns the job results of a weak-network benchmark run into report.md."""
import json
import sys
from collections import defaultdict
from pathlib import Path

import numpy as np
from scipy.stats import mannwhitneyu

GROUP_NAMES = {"F": "ferry-remote (UDP)", "FS": "ferry-remote (SSH only)", "M": "mosh",
               "M0": "mosh --predict=never"}
GROUP_ORDER = ["F", "FS", "M", "M0"]

# (test, metric, title, unit scale, unit)
LATENCY_METRICS = [
    ("T0", "connect_s", "T0 connection time", 1, "s"),
    ("T1", "shown_s", "T1 key echo shown (mosh: predicted counts)", 1000, "ms"),
    ("T1", "confirmed_s", "T1 key echo confirmed by the server", 1000, "ms"),
    ("T2", "rtt_s", "T2 unpredictable round trip", 1000, "ms"),
    ("T3", "recovery_s", "T3 recovery after an outage", 1, "s"),
    ("T4", "recovery_s", "T4 recovery after the client's address changes", 1, "s"),
    ("T5", "interrupt_s", "T5 Ctrl-C during an output flood until FLOODSTOP shows", 1000, "ms"),
]


def load(out, overrides):
    """The run's jobs, with those of the same id in later runs (`overrides`) taking their place."""
    jobs = {}
    replaced = []
    for directory in [out, *overrides]:
        for path in sorted((directory / "jobs").glob("*.json")):
            job = json.loads(path.read_text())
            if job["id"] in jobs:
                replaced.append(f"{job['id']} (from {directory.name})")
            jobs[job["id"]] = job
    return list(jobs.values()), replaced


def median_ci(values, rng, rounds=2000):
    if len(values) < 3:
        return (float("nan"), float("nan"))
    samples = rng.choice(values, size=(rounds, len(values)), replace=True)
    medians = np.median(samples, axis=1)
    return (float(np.percentile(medians, 2.5)), float(np.percentile(medians, 97.5)))


def fmt(value, scale):
    if value is None or np.isnan(value):
        return "–"
    value *= scale
    return f"{value:.0f}" if abs(value) >= 100 else f"{value:.2f}" if abs(value) < 10 else f"{value:.1f}"


def latency_rows(jobs, test, metric, scale, rng):
    """Rows keyed by (profile, extra) holding each group's values."""
    table = defaultdict(dict)
    for job in jobs:
        if job["test"] != test or job.get("calibration") or "trials" not in job:
            continue
        values = [t.get(metric) for t in job["trials"]]
        key = (job["profile"], job.get("outage_s"))
        table[key][job["group"]] = values
    lines = []
    for key in sorted(table, key=lambda k: (k[0], k[1] or 0)):
        profile, outage = key
        groups = table[key]
        for group in GROUP_ORDER:
            if group not in groups:
                continue
            raw = groups[group]
            done = np.array([v for v in raw if v is not None], dtype=float)
            missing = len(raw) - len(done)
            label = profile + (f", {outage} s outage" if outage else "")
            if len(done) == 0:
                lines.append(f"| {label} | {GROUP_NAMES[group]} | {len(raw)} | – | – | – | – | – | {missing} |")
                continue
            low, high = median_ci(done, rng)
            lines.append(
                f"| {label} | {GROUP_NAMES[group]} | {len(raw)} | {fmt(np.median(done), scale)} "
                f"({fmt(low, scale)}–{fmt(high, scale)}) | {fmt(np.percentile(done, 90), scale)} | "
                f"{fmt(np.percentile(done, 99), scale)} | {fmt(done.max(), scale)} | "
                f"{fmt(done.min(), scale)} | {missing} |"
            )
        for group in ["F", "FS"]:
            if group not in groups or "M" not in groups:
                continue
            f = [v for v in groups[group] if v is not None]
            m = [v for v in groups["M"] if v is not None]
            if len(f) >= 3 and len(m) >= 3:
                p = mannwhitneyu(f, m).pvalue
                lines.append(f"| | *{GROUP_NAMES[group]} vs mosh: Mann-Whitney p = {p:.2g}* | | | | | | | |")
    return lines


def main():
    out = Path(sys.argv[1])
    meta = json.loads((out / "meta.json").read_text())
    jobs, replaced = load(out, [Path(arg) for arg in sys.argv[2:]])
    rng = np.random.default_rng(1)
    report = ["# Weak-network benchmark: ferry-remote (UDP and SSH only) vs mosh", ""]
    report.append(f"- plan: {meta.get('plan')}, commit {meta.get('commit')}")
    report.append(f"- {meta['ferry-remote']}; {meta['mosh']}")
    report.append(f"- kernel {meta['kernel']}, TCP congestion control {meta['tcp_congestion']}")
    report.append("- network profiles (netem on each direction):")
    for name, profile in meta["profiles"].items():
        report.append(f"  - {name}: {profile['desc']} (`{profile['netem']}`)")
    report.append("")
    if replaced:
        report.append("Jobs rerun with a fixed harness, replacing the first run's results: "
                      + ", ".join(replaced) + ".")
        report.append("")
    failures = [f"{job['id']}: {job['connect_failures']}" for job in jobs
                if job.get("connect_failures")]
    if failures:
        report.append("Failed connection attempts (retried): " + ", ".join(failures) + ".")
        report.append("")

    errors = [job for job in jobs if job.get("error")]
    if errors:
        report.append("## Jobs with errors")
        report.append("")
        for job in errors:
            last = job["error"].strip().splitlines()[-1]
            report.append(f"- {job['id']}: {last}")
        report.append("")

    report.append("\"no result\" counts trials with no answer before the timeout (T0 120 s, T1/T2 30 s in the first run and 180 s in reruns, "
                  "T3/T4 180 s, T5 120 s); they are left out of the other columns, so a "
                  "column with many of them understates how bad that case is.")
    report.append("")
    header = ("| profile | client | n | median (95% CI) | p90 | p99 | max | min | no result |\n"
              "|---|---|---|---|---|---|---|---|---|")
    for test, metric, title, scale, unit in LATENCY_METRICS:
        rows = latency_rows(jobs, test, metric, scale, rng)
        if not rows:
            continue
        report += [f"## {title} ({unit})", "", header, *rows, ""]

    # T3: keys typed during the outage
    rows = []
    for job in sorted(jobs, key=lambda j: (j["profile"], j.get("outage_s") or 0, GROUP_ORDER.index(j["group"]))):
        if job["test"] == "T3" and "trials" in job:
            ok = sum(1 for t in job["trials"] if t["keys_ok"])
            rows.append(f"| {job['profile']}, {job['outage_s']} s | {GROUP_NAMES[job['group']]} | "
                        f"{ok}/{len(job['trials'])} |")
    if rows:
        report += ["## T3 keys typed during the outage arrived exactly once", "",
                   "| profile, outage | client | trials ok |", "|---|---|---|", *rows, ""]

    # T5 bytes, T6 overhead, T7 survival, T8 kept lines
    rows = []
    for job in sorted(jobs, key=lambda j: (j["profile"], GROUP_ORDER.index(j["group"]))):
        if job["test"] == "T5" and "trials" in job:
            rx = [t["rx_bytes_after_ctrl_c"] for t in job["trials"]]
            rows.append(f"| {job['profile']} | {GROUP_NAMES[job['group']]} | "
                        f"{np.median(rx) / 1024:.0f} |")
    if rows:
        report += ["## T5 bytes received after Ctrl-C (median, KiB)", "",
                   "| profile | client | KiB |", "|---|---|---|", *rows, ""]

    rows = []
    for job in sorted(jobs, key=lambda j: (j["profile"], GROUP_ORDER.index(j["group"]))):
        if job["test"] == "T6" and "trials" in job and job["trials"]:
            idle = np.median([t["idle_60s_bytes"] for t in job["trials"]])
            typing = np.median([t["typing_100_keys_bytes"] for t in job["trials"]])
            rows.append(f"| {job['profile']} | {GROUP_NAMES[job['group']]} | {idle / 1024:.1f} | "
                        f"{typing / 1024:.1f} |")
    if rows:
        report += ["## T6 bytes on the wire, both directions (median, KiB)", "",
                   "| profile | client | idle 60 s | typing 100 keys |", "|---|---|---|---|",
                   *rows, ""]

    rows = []
    for job in sorted(jobs, key=lambda j: (j["profile"], GROUP_ORDER.index(j["group"]))):
        if job["test"] == "T7" and "trials" in job:
            survived = sum(1 for t in job["trials"] if t["survived"])
            rows.append(f"| {job['profile']} | {GROUP_NAMES[job['group']]} | "
                        f"{survived}/{len(job['trials'])} |")
    if rows:
        report += ["## T7 session survives the client being killed", "",
                   "| profile | client | survived |", "|---|---|---|", *rows, ""]

    rows = []
    for job in sorted(jobs, key=lambda j: (j["profile"], GROUP_ORDER.index(j["group"]))):
        if job["test"] == "T8" and "trials" in job and job["trials"]:
            kept = np.median([t["lines_kept"] for t in job["trials"]])
            total = job["trials"][0]["lines_total"]
            rows.append(f"| {job['profile']} | {GROUP_NAMES[job['group']]} | {kept:.0f}/{total} |")
    if rows:
        report += ["## T8 lines of a 5000-line output the client's terminal ends up with", "",
                   "| profile | client | lines (median) |", "|---|---|---|", *rows, ""]

    calibration = [job for job in jobs if job.get("calibration") and "trials" in job]
    if calibration:
        report += ["## Calibration: P0 T2 run alone vs in parallel (median ms)", "",
                    "| client | alone | in parallel |", "|---|---|---|"]
        for job in calibration:
            alone = [t["rtt_s"] for t in job["trials"] if t["rtt_s"] is not None]
            parallel = [t["rtt_s"] for j in jobs if j["test"] == "T2" and j["profile"] == "P0"
                        and j["group"] == job["group"] and not j.get("calibration")
                        and "trials" in j for t in j["trials"] if t["rtt_s"] is not None]
            report.append(f"| {GROUP_NAMES[job['group']]} | {np.median(alone) * 1000:.2f} | "
                          f"{np.median(parallel) * 1000 if parallel else float('nan'):.2f} |")
        report.append("")

    (out / "report.md").write_text("\n".join(report) + "\n")


if __name__ == "__main__":
    main()
