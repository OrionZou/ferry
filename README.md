<p align="center">
  <img src="app/channels/oss/icon/source/ferry-icon.svg" width="128" alt="Ferry logo" />
</p>

<h1 align="center">Ferry</h1>

<p align="center">
  <a href="README.md"><img alt="English" src="https://img.shields.io/badge/English-current-3FD1C7?style=for-the-badge" /></a>
  <a href="README.zh-CN.md"><img alt="简体中文" src="https://img.shields.io/badge/%E7%AE%80%E4%BD%93%E4%B8%AD%E6%96%87-switch-1B3A5C?style=for-the-badge" /></a>
</p>

<p align="center">
  <a href="https://github.com/OrionZou/ferry/releases/latest">Download</a>
  ·
  <a href="#features">Features</a>
  ·
  <a href="#weak-network-results">Weak-network results</a>
  ·
  <a href="#based-on-warp">Based on Warp</a>
  ·
  <a href="#license">License</a>
</p>

Ferry is a cross-platform terminal, modified from the open-source [Warp](https://github.com/warpdotdev/warp). It removes the AI features, keeps Warp's modern terminal experience (command blocks, the input editor, completions and more), and makes working on remote hosts better: remote sessions that survive disconnects and stay usable on weak networks.

It runs on Linux, macOS (Apple silicon) and Windows, in Simplified Chinese or English.

<p align="center">
  <img src="assets/readme/screenshot-en.png" width="900" alt="Ferry screenshot: the devices panel on the left, terminal blocks on a remote host on the right" />
</p>

## Features

- **Devices panel**: lists the hosts in `~/.ferry/ssh_config` and your account's other devices, shows whether they are reachable, and connects in one click.
- **ferry-remote**: remote terminal sessions that survive disconnects like mosh and stay on the remote host like zellij.
  - Reconnects by itself after a drop or a network change and continues the output where it stopped; sessions are still there after you quit and reopen Ferry.
  - Uses encrypted UDP on weak networks (ports 60001–61000), with input prediction and retransmission. When UDP does not get through it falls back to SSH and offers to open the remote firewall.
  - Remote hosts can run Linux, macOS or Windows. The worker installs itself on first connect and is upgraded along with Ferry.
  - Also works on its own from the command line: `ferry-remote <host> <session>`.
  - How it compares with mosh on weak networks: see [Weak-network results](#weak-network-results).
- **Session sharing**: share a running terminal session with others through a link. They can watch it live in the browser, read-only, after signing in with a Ferry account, without installing Ferry.
- **Quick commands**: short names for long commands you use often, per host, configured in `~/.ferry/quick_commands.toml`.
- **Automatic updates**: Ferry checks this repository for new stable versions, downloads them in the background and offers to relaunch; otherwise the update is installed when you quit.

## Weak-network results

We ran ferry-remote and mosh 1.4.0 side by side under the same simulated networks (LAN, weak 4G, bad Wi-Fi), shaped with `tc netem`. ferry-remote 0.5.7, 2026-12-04.

<p align="center">
  <a href="docs/ferry-remote-weaknet.md"><img src="docs/images/weaknet/readme-summary-en.png" width="900" alt="ferry-remote vs mosh on bad Wi-Fi: round trip 108 vs 120 ms, back after switching networks 0.16 vs 3.05 s, back after a 5 s outage 0.13 vs 0.11 s, back after a 30 s outage 1.36 vs 0.16 s, idle traffic 4.5 vs 6.8 KiB, lines kept of a 5000-line output 5000 vs 28" /></a>
</p>

| | ferry-remote (UDP) | mosh |
|---|:---:|:---:|
| Typing feel (predictive echo on weak networks) | **< 1 ms** · LAN 1.3 ms | < 1 ms · LAN 10.5 ms |
| Round trip of a keypress, weak 4G / bad Wi-Fi | **305 / 108 ms** | 317 / 120 ms |
| Back after switching networks | **0.1–0.4 s** | 0.2–3.3 s |
| Back after a 5 s outage | 0.1–0.3 s | 0.1–0.3 s |
| Back after a 30 s+ outage on a weak network | 0.9–1.8 s | **0.2–0.7 s** |
| Session survives the client being killed | **9 / 9** | 0 / 9 |
| Lines kept of a 5000-line output | **5000** | 28 |

Medians; bold marks the better one. ferry-remote is behind mosh in one place: after an outage of 30 seconds or more on a weak network it takes about a second longer to come back, which is the next thing to fix. When UDP is blocked and ferry-remote stays on SSH, typing feels the same but recovering from an outage takes 0.7–11 s.

**[Read the full report →](docs/ferry-remote-weaknet.md)** (in Chinese): method, all nine tests, charts, and how to rerun it with `script/weaknet_bench/run`.

## Download

From the [Releases](https://github.com/OrionZou/ferry/releases) page:

| Platform | Package |
|---|---|
| Linux x86_64 | `ferry_<version>_amd64.deb`, or the portable `ferry-<version>-x86_64.AppImage` |
| macOS (Apple silicon) | `Ferry-<version>-arm64.dmg` |
| Windows x64 | `Ferry-<version>-x64-Setup.exe` |

Releases not marked as prereleases are the stable versions; automatic updates only move to stable versions.

The macOS app is signed ad hoc. If macOS blocks it the first time, allow it under System Settings → Privacy & Security.

## Based on Warp

Ferry is a modified version of [warpdotdev/warp](https://github.com/warpdotdev/warp). It keeps the full upstream history up to 2026-06-25 (commit `6d1ac1dd7`); the commits after that are Ferry's changes. The main ones:

- Removed the AI module, the agent features and the tools panel.
- Accounts use a self-hosted Supabase (email and password), and session sharing goes through Supabase Realtime.
- No calls to Warp's update or telemetry services; updates come from this repository's GitHub releases.
- Added the devices panel, ferry-remote and quick commands, and translated the interface into Simplified Chinese.
- Renamed the product, icon, packages and app identifier to Ferry (`dev.ferry.Ferry`).

Ferry is not a Warp product and is not affiliated with Warp (Denver Technologies, Inc.). Where the interface refers to Warp's own services (such as Warp Drive or its docs), it still uses Warp's name.

## Building from source

```bash
./script/bootstrap   # install platform dependencies
./script/run         # build and run Ferry
./script/presubmit   # format check, clippy and tests
```

See [AGENTS.md](AGENTS.md) for coding style, testing and platform notes.

## License

The same as upstream Warp:

- The UI framework (the `warpui_core` and `warpui` crates) is under the [MIT license](LICENSE-MIT).
- The rest of the code is under the [AGPL v3](LICENSE-AGPL). Ferry's changes are open source under the AGPL v3 as well.

The original copyright notices are in the license files.

## Acknowledgements

Thanks to the Warp team for open-sourcing Warp's client. Ferry also benefits from the open source dependencies Warp calls out:

- [Tokio](https://github.com/tokio-rs/tokio)
- [NuShell](https://github.com/nushell/nushell)
- [Fig Completion Specs](https://github.com/withfig/autocomplete)
- [Warp Server Framework](https://github.com/seanmonstar/warp)
- [Alacritty](https://github.com/alacritty/alacritty)
- [Hyper HTTP library](https://github.com/hyperium/hyper)
- [FontKit](https://github.com/servo/font-kit)
- [Core-foundation](https://github.com/servo/core-foundation-rs)
- [Smol](https://github.com/smol-rs/smol)
