#!/usr/bin/env python3
"""Draws the charts of a weak-network benchmark run into OUT_DIR/figures.

    plot.py RUN_DIR [OUT_DIR [RERUN_DIR...]]

Jobs in a RERUN_DIR take the place of the run's jobs with the same id (as in analyze.py).

Needs matplotlib and a CJK font (Noto Sans CJK); labels are in Chinese, for the write-up in
docs/ferry-remote-weaknet.md.
"""
import json
import sys
from pathlib import Path

import matplotlib

matplotlib.use("Agg")
import matplotlib.pyplot as plt  # noqa: E402
import numpy as np  # noqa: E402
from matplotlib import font_manager  # noqa: E402

GROUPS = ["F", "FS", "M", "M0"]
LABELS = {"F": "ferry-remote（UDP）", "FS": "ferry-remote（仅 SSH）", "M": "mosh",
          "M0": "mosh（关闭预测）"}
COLORS = {"F": "#1a8fd0", "FS": "#4fb39a", "M": "#e8833a", "M0": "#a7a7a7"}
PROFILES = ["P0", "P3", "P4"]
PROFILE_LABELS = {"P0": "P0 局域网\n1 ms RTT", "P3": "P3 弱 4G\n300 ms RTT · 丢包 2%",
                  "P4": "P4 差 Wi-Fi\n100 ms RTT · 突发丢包约 11%"}


def setup_font():
    for name in ["Noto Sans CJK SC", "Noto Sans CJK JP", "Source Han Sans SC", "WenQuanYi Micro Hei"]:
        if any(name in f.name for f in font_manager.fontManager.ttflist):
            plt.rcParams["font.family"] = [name]
            break
    plt.rcParams["axes.unicode_minus"] = False
    plt.rcParams["axes.spines.top"] = False
    plt.rcParams["axes.spines.right"] = False
    plt.rcParams["figure.dpi"] = 110


def load(run, reruns):
    jobs = {}
    for directory in [run, *reruns]:
        for path in sorted((directory / "jobs").glob("*.json")):
            job = json.loads(path.read_text())
            if "trials" in job and not job.get("calibration"):
                jobs[job["id"]] = job
    return list(jobs.values())


def values(jobs, test, metric, profile, group, outage=None):
    for job in jobs:
        if (job["test"] == test and job["profile"] == profile and job["group"] == group
                and job.get("outage_s") == outage):
            raw = [t.get(metric) for t in job["trials"]]
            return [v for v in raw if v is not None], len(raw) - sum(v is not None for v in raw)
    return None, 0


def bar_panel(ax, jobs, test, metric, scale, groups, outage=None, log=False):
    """Bars of the median per profile and group, with whiskers to p10 and p90."""
    width = 0.8 / len(groups)
    xs = np.arange(len(PROFILES))
    any_data = False
    for k, group in enumerate(groups):
        meds, lows, highs, misses = [], [], [], []
        for profile in PROFILES:
            vals, missing = values(jobs, test, metric, profile, group, outage)
            if not vals:
                meds.append(np.nan)
                lows.append(0)
                highs.append(0)
                misses.append(missing)
                continue
            arr = np.array(vals) * scale
            med = np.median(arr)
            any_data = any_data or med > 0
            meds.append(med)
            lows.append(med - np.percentile(arr, 10))
            highs.append(np.percentile(arr, 90) - med)
            misses.append(missing)
        pos = xs - 0.4 + width * (k + 0.5)
        ax.bar(pos, meds, width * 0.92, color=COLORS[group], label=LABELS[group],
               yerr=[lows, highs], capsize=2, error_kw={"elinewidth": 0.8, "ecolor": "#555"})
        for x, med, miss in zip(pos, meds, misses):
            if np.isnan(med):
                continue
            text = f"{med:.0f}" if med >= 10 else f"{med:.1f}" if med >= 1 else f"{med:.2f}"
            if miss:
                text += f"\n({miss} 未完成)"
            ax.annotate(text, (x, med), xytext=(0, 3), textcoords="offset points",
                        ha="center", va="bottom", fontsize=7)
    ax.set_xticks(xs, [PROFILE_LABELS[p] for p in PROFILES], fontsize=8)
    if log and any_data:
        ax.set_yscale("log")
    if not any_data:
        ax.text(0.5, 0.5, "无数据", transform=ax.transAxes, ha="center", color="#888")
    ax.grid(axis="y", alpha=0.25)


def save(fig, out, name):
    fig.tight_layout()
    fig.savefig(out / name, bbox_inches="tight")
    plt.close(fig)
    print(out / name)


def main():
    run = Path(sys.argv[1])
    out = Path(sys.argv[2]) if len(sys.argv) > 2 else run / "figures"
    out.mkdir(parents=True, exist_ok=True)
    setup_font()
    jobs = load(run, [Path(arg) for arg in sys.argv[3:]])

    # 1. Typing: key echo shown, and confirmed by the server.
    fig, axes = plt.subplots(1, 2, figsize=(12, 4.2))
    bar_panel(axes[0], jobs, "T1", "shown_s", 1000, GROUPS, log=True)
    axes[0].set_title("T1 按键回显出现在屏幕上（含预测回显）")
    axes[0].set_ylabel("毫秒（中位数，须线为 p10–p90，对数轴）")
    bar_panel(axes[1], jobs, "T1", "confirmed_s", 1000, GROUPS, log=True)
    axes[1].set_title("T1 按键被服务端确认")
    axes[0].legend(fontsize=8, loc="best")
    save(fig, out, "t1-key-echo.png")

    # 2. CDF of key echo on the worst network.
    fig, axes = plt.subplots(1, 2, figsize=(12, 4.2))
    for ax, profile in zip(axes, ["P3", "P4"]):
        for group in GROUPS:
            vals, _ = values(jobs, "T1", "shown_s", profile, group)
            if not vals:
                continue
            arr = np.sort(np.array(vals) * 1000)
            ax.plot(arr, np.arange(1, len(arr) + 1) / len(arr), color=COLORS[group],
                    label=LABELS[group], lw=1.8)
        ax.set_xscale("log")
        ax.set_xlabel("按键回显延迟（毫秒，对数轴）")
        ax.set_ylabel("累计比例")
        ax.set_title(f"T1 回显延迟分布 · {PROFILE_LABELS[profile].replace(chr(10), ' · ')}")
        ax.grid(alpha=0.25)
    axes[0].legend(fontsize=8, loc="lower right")
    save(fig, out, "t1-key-echo-cdf.png")

    # 3. Round trip that cannot be predicted, and connection time.
    fig, axes = plt.subplots(1, 2, figsize=(12, 4.2))
    bar_panel(axes[0], jobs, "T2", "rtt_s", 1000, GROUPS[:3], log=True)
    axes[0].set_title("T2 不可预测的往返（发一个键，等服务端的回答）")
    axes[0].set_ylabel("毫秒（中位数，对数轴）")
    bar_panel(axes[1], jobs, "T0", "connect_s", 1, GROUPS[:3])
    axes[1].set_title("T0 建立连接到出现 shell 提示符")
    axes[1].set_ylabel("秒（中位数）")
    axes[0].legend(fontsize=8, loc="best")
    save(fig, out, "t0-t2-connect-rtt.png")

    # 4. Recovery after outages of 5, 30 and 120 s.
    fig, axes = plt.subplots(1, 3, figsize=(15, 4.2), sharey=True)
    for ax, seconds in zip(axes, [5, 30, 120]):
        bar_panel(ax, jobs, "T3", "recovery_s", 1, GROUPS[:3], outage=seconds, log=True)
        ax.set_title(f"T3 断网 {seconds} 秒后恢复")
    axes[0].set_ylabel("秒（中位数，对数轴）")
    axes[0].legend(fontsize=8, loc="best")
    save(fig, out, "t3-outage-recovery.png")

    # 5. Roaming and Ctrl-C.
    fig, axes = plt.subplots(1, 2, figsize=(12, 4.2))
    bar_panel(axes[0], jobs, "T4", "recovery_s", 1, GROUPS[:3], log=True)
    axes[0].set_title("T4 客户端换 IP（换网络）后恢复")
    axes[0].set_ylabel("秒（中位数，对数轴）")
    bar_panel(axes[1], jobs, "T5", "interrupt_s", 1000, GROUPS[:3], log=True)
    axes[1].set_title("T5 大量输出时按 Ctrl-C，到看见程序停下")
    axes[1].set_ylabel("毫秒（中位数，对数轴）")
    axes[0].legend(fontsize=8, loc="best")
    save(fig, out, "t4-t5-roaming-interrupt.png")

    # 6. Bytes on the wire.
    fig, axes = plt.subplots(1, 2, figsize=(12, 4.2))
    for ax, metric, title in [(axes[0], "idle_60s_bytes", "T6 空闲 60 秒的流量（双向）"),
                              (axes[1], "typing_100_keys_bytes", "T6 输入 100 个字符的流量（双向）")]:
        width = 0.8 / 3
        xs = np.arange(len(PROFILES))
        for k, group in enumerate(GROUPS[:3]):
            meds = []
            for profile in PROFILES:
                vals, _ = values(jobs, "T6", metric, profile, group)
                meds.append(np.median(vals) / 1024 if vals else np.nan)
            pos = xs - 0.4 + width * (k + 0.5)
            ax.bar(pos, meds, width * 0.92, color=COLORS[group], label=LABELS[group])
            for x, med in zip(pos, meds):
                if not np.isnan(med):
                    ax.annotate(f"{med:.1f}", (x, med), xytext=(0, 3), textcoords="offset points",
                                ha="center", fontsize=7)
        ax.set_xticks(xs, [PROFILE_LABELS[p] for p in PROFILES], fontsize=8)
        ax.set_title(title)
        ax.set_ylabel("KiB（中位数）")
        ax.grid(axis="y", alpha=0.25)
    axes[0].legend(fontsize=8, loc="best")
    save(fig, out, "t6-bandwidth.png")


if __name__ == "__main__":
    main()
