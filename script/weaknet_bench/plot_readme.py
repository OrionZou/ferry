#!/usr/bin/env python3
"""Draws the weak-network summary card shown in the READMEs.

    plot_readme.py RUN_DIR OUT_DIR [RERUN_DIR...]

Writes OUT_DIR/readme-summary-en.png and OUT_DIR/readme-summary-zh.png: ferry-remote (UDP)
against mosh on the bad Wi-Fi profile (P4), one small panel per measure. Jobs in a RERUN_DIR
replace the run's jobs with the same id (as in plot.py). Needs matplotlib, plus Inter and
Noto Sans CJK fonts.
"""
import sys
from pathlib import Path

import matplotlib

matplotlib.use("Agg")
import matplotlib.pyplot as plt  # noqa: E402
import numpy as np  # noqa: E402
from matplotlib import font_manager  # noqa: E402
from matplotlib.patches import Rectangle  # noqa: E402

from plot import load, values  # noqa: E402

PROFILE = "P4"
GROUPS = ["F", "M"]
COLORS = {"F": "#1a8fd0", "M": "#e8833a"}
INK = "#1f2328"
MUTED = "#59636e"
GRID = "#e6e8eb"

# (test, metric, outage, scale, unit format, lower is better)
PANELS = [
    ("T2", "rtt_s", None, 1000, "{:.0f} ms", True),
    ("T4", "recovery_s", None, 1, "{:.2f} s", True),
    ("T3", "recovery_s", 5, 1, "{:.2f} s", True),
    ("T3", "recovery_s", 30, 1, "{:.2f} s", True),
    ("T6", "idle_60s_bytes", None, 1 / 1024, "{:.1f} KiB", True),
    ("T8", "lines_kept", None, 1, "{:.0f}", False),
]

TEXT = {
    "en": {
        "font": ["Inter", "Noto Sans CJK SC"],
        "title": "ferry-remote vs mosh on bad Wi-Fi",
        "subtitle": "100 ms RTT, ~11% bursty packet loss, 5 Mbit/s · median of each measure",
        "groups": {"F": "ferry-remote (UDP)", "M": "mosh"},
        "panels": ["Round trip of a keypress", "Back after switching networks",
                   "Back after a 5 s outage", "Back after a 30 s outage",
                   "Traffic while idle for 60 s", "Lines kept of a 5000-line output"],
        "lower": "lower is better",
        "higher": "higher is better",
    },
    "zh": {
        "font": ["Noto Sans CJK SC"],
        "title": "差 Wi-Fi 下的 ferry-remote 与 mosh",
        "subtitle": "往返 100 ms，突发丢包约 11%，5 Mbit/s · 各项取中位数",
        "groups": {"F": "ferry-remote（UDP）", "M": "mosh"},
        "panels": ["按键的往返", "换网络后恢复", "断网 5 秒后恢复", "断网 30 秒后恢复",
                   "空闲 60 秒的流量", "5000 行输出保留的行数"],
        "lower": "越低越好",
        "higher": "越高越好",
    },
}


def median(jobs, test, metric, outage, scale, group):
    vals, _ = values(jobs, test, metric, PROFILE, group, outage)
    return float(np.median(np.array(vals, dtype=float))) * scale


def draw(jobs, lang, out):
    text = TEXT[lang]
    installed = {f.name for f in font_manager.fontManager.ttflist}
    plt.rcParams["font.family"] = [name for name in text["font"] if name in installed] or ["sans-serif"]
    plt.rcParams["axes.unicode_minus"] = False

    fig, axes = plt.subplots(2, 3, figsize=(12, 4.6), dpi=150)
    fig.patch.set_facecolor("white")
    for ax, (test, metric, outage, scale, fmt, lower), name in zip(
            axes.flat, PANELS, text["panels"]):
        meds = [median(jobs, test, metric, outage, scale, group) for group in GROUPS]
        ys = np.arange(len(GROUPS))[::-1]
        ax.barh(ys, meds, height=0.62, color=[COLORS[g] for g in GROUPS], edgecolor="white",
                linewidth=2)
        top = max(meds)
        for y, med in zip(ys, meds):
            ax.text(med + top * 0.03, y, fmt.format(med), va="center", ha="left", fontsize=11,
                    color=INK, fontweight="bold")
        ax.set_xlim(0, top * 1.35)
        ax.set_ylim(-0.45, 1.45)
        ax.set_yticks([])
        ax.set_xticks([])
        for side in ["top", "right", "bottom"]:
            ax.spines[side].set_visible(False)
        ax.spines["left"].set_color(GRID)
        ax.set_title(name, loc="left", fontsize=12, color=INK, fontweight="bold", pad=18)
        ax.text(0, 1.02, text["lower"] if lower else text["higher"], transform=ax.transAxes,
                fontsize=9.5, color=MUTED, va="bottom")

    fig.text(0.04, 0.965, text["title"], fontsize=17, fontweight="bold", color=INK, va="top")
    fig.text(0.04, 0.89, text["subtitle"], fontsize=10.5, color=MUTED, va="top")
    handles = [Rectangle((0, 0), 1, 1, color=COLORS[g]) for g in GROUPS]
    fig.legend(handles, [text["groups"][g] for g in GROUPS], loc="upper right",
               bbox_to_anchor=(0.97, 0.975), ncol=2, frameon=False, fontsize=11,
               labelcolor=INK, handlelength=1.2, handleheight=1.0)
    fig.subplots_adjust(left=0.04, right=0.97, top=0.74, bottom=0.03, hspace=0.95, wspace=0.18)
    path = out / f"readme-summary-{lang}.png"
    fig.savefig(path, facecolor="white")
    plt.close(fig)
    print(path)


def main():
    if len(sys.argv) < 3:
        print(__doc__, file=sys.stderr)
        sys.exit(2)
    run, out = Path(sys.argv[1]), Path(sys.argv[2])
    jobs = load(run, [Path(p) for p in sys.argv[3:]])
    out.mkdir(parents=True, exist_ok=True)
    for lang in TEXT:
        draw(jobs, lang, out)


if __name__ == "__main__":
    main()
