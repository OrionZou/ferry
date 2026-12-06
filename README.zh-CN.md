<p align="center">
  <img src="app/channels/oss/icon/source/ferry-icon.svg" width="128" alt="Ferry logo" />
</p>

<h1 align="center">Ferry（渡）</h1>

<p align="center">
  <a href="README.zh-CN.md"><img alt="简体中文" src="https://img.shields.io/badge/%E7%AE%80%E4%BD%93%E4%B8%AD%E6%96%87-%E5%BD%93%E5%89%8D-1B3A5C?style=for-the-badge" /></a>
  <a href="README.md"><img alt="English" src="https://img.shields.io/badge/English-%E5%88%87%E6%8D%A2-3FD1C7?style=for-the-badge" /></a>
</p>

<p align="center">
  <a href="https://github.com/OrionZou/ferry/releases/latest">下载</a>
  ·
  <a href="#功能">功能</a>
  ·
  <a href="#弱网实验">弱网实验</a>
  ·
  <a href="#基于-warp-修改">基于 Warp 修改</a>
  ·
  <a href="#许可证">许可证</a>
</p>

Ferry 是一个跨平台终端，基于开源的 [Warp](https://github.com/warpdotdev/warp) 修改而来。它去掉了 AI 相关的功能，保留 Warp 的现代终端体验（命令块、输入编辑器、补全等），并加强了连接远程主机的体验：断线后能续上的远程会话、在弱网下也能用。

支持 Linux、macOS（Apple 芯片）和 Windows，界面有简体中文和英文。

<p align="center">
  <img src="assets/readme/screenshot-zh.png" width="900" alt="Ferry 界面截图：左侧是设备面板，右侧是远程主机上的终端命令块" />
</p>

## 功能

- **设备面板**：列出 `~/.ferry/ssh_config` 里的主机，以及同一账号下的其他设备，可以检查状态、一键连接。
- **ferry-remote**：自研的远程终端会话，像 mosh 一样不怕断线，像 zellij 一样让会话一直留在远程。
  - 断线或换网络后自动重连，并从断开的地方续上输出；关掉 Ferry 再打开，会话也还在。
  - 在弱网下走加密的 UDP（端口 60001–61000），有输入预测和丢包重传。UDP 不通时自动退回 SSH，并可以一键放行远端防火墙。
  - 远程主机可以是 Linux、macOS 或 Windows。第一次连接时会自动安装 worker，之后跟着 Ferry 的版本自动升级。
  - 也能单独当命令行工具用：`ferry-remote <主机> <会话名>`。
  - 与 mosh 的弱网对比见下面的[弱网实验](#弱网实验)。
- **会话共享**：通过链接把正在运行的终端会话分享给别人查看。对方不装 Ferry 也行，用 Ferry 账号登录后直接在浏览器里实时观看（只读）。
- **快捷命令**：用短命令代替常用的长命令，可以按主机区分，配置在 `~/.ferry/quick_commands.toml`。
- **自动更新**：Ferry 会定期检查本仓库的稳定版。有新版就在后台下载，然后提示重启；不重启的话，退出时自动装上。

## 弱网实验

在同样的模拟网络（局域网、弱 4G、差 Wi-Fi，用 `tc netem` 整形）下，把 ferry-remote 和 mosh 1.4.0 放在一起比。ferry-remote 0.5.7，2026-12-04。

<p align="center">
  <a href="docs/ferry-remote-weaknet.md"><img src="docs/images/weaknet/readme-summary-zh.png" width="900" alt="差 Wi-Fi 下 ferry-remote 与 mosh：按键往返 108 对 120 ms，换网络后恢复 0.16 对 3.05 秒，断网 5 秒后恢复 0.13 对 0.11 秒，断网 30 秒后恢复 1.36 对 0.16 秒，空闲流量 4.5 对 6.8 KiB，5000 行输出保留 5000 对 28 行" /></a>
</p>

| | ferry-remote（UDP） | mosh |
|---|:---:|:---:|
| 打字手感（弱网下预测回显） | **< 1 ms** · 局域网 1.3 ms | < 1 ms · 局域网 10.5 ms |
| 按键往返，弱 4G / 差 Wi-Fi | **305 / 108 ms** | 317 / 120 ms |
| 换网络后恢复 | **0.1–0.4 秒** | 0.2–3.3 秒 |
| 断网 5 秒后恢复 | 0.1–0.3 秒 | 0.1–0.3 秒 |
| 弱网下断网 30 秒以上后恢复 | 0.9–1.8 秒 | **0.2–0.7 秒** |
| 杀掉客户端后会话还在 | **9 / 9** | 0 / 9 |
| 5000 行输出保留的行数 | **5000** | 28 |

均为中位数，加粗的是更好的一方。ferry-remote 只有一处落后于 mosh：弱网下断网 30 秒以上，恢复要慢约 1 秒，这是下一步要改的。UDP 被挡、只能走 SSH 时，打字手感一样，但断网后要 0.7–11 秒恢复。

**[查看完整实验报告 →](docs/ferry-remote-weaknet.md)**：实验方法、全部九项测试、图表，以及怎样用 `script/weaknet_bench/run` 复现。

## 下载安装

在 [Releases](https://github.com/OrionZou/ferry/releases) 页面下载：

| 平台 | 安装包 |
|---|---|
| Linux x86_64 | `ferry_<版本>_amd64.deb`，或免安装的 `ferry-<版本>-x86_64.AppImage` |
| macOS（Apple 芯片） | `Ferry-<版本>-arm64.dmg` |
| Windows x64 | `Ferry-<版本>-x64-Setup.exe` |

没有勾选 prerelease 的发布是稳定版，自动更新只会更新到稳定版。

macOS 的安装包只做了 ad-hoc 签名，第一次打开时如果系统拦截，请在"系统设置 → 隐私与安全性"里选择仍要打开。

## 基于 Warp 修改

Ferry 由 [warpdotdev/warp](https://github.com/warpdotdev/warp) 的开源代码修改而来，保留了上游截至 2026-06-25（提交 `6d1ac1dd7`）的完整提交历史，之后的提交是 Ferry 自己的改动。主要改动：

- 删除了 AI 模块、Agent 相关功能和工具面板。
- 账号改用自建的 Supabase（邮箱 + 密码），会话共享改走 Supabase Realtime。
- 不再访问 Warp 的更新和遥测服务；更新改为从本仓库的 GitHub Releases 获取。
- 新增设备面板、ferry-remote、快捷命令，界面翻译为简体中文。
- 产品名、图标、包名和应用标识改为 Ferry（`dev.ferry.Ferry`）。

Ferry 不是 Warp 官方产品，与 Warp（Denver Technologies, Inc.）没有隶属关系。界面里提到 Warp 自家服务（如 Warp Drive、文档）的地方仍然保留了 Warp 的名字。

## 从源码构建

```bash
./script/bootstrap   # 安装各平台的依赖
./script/run         # 编译并运行 Ferry
./script/presubmit   # 格式检查、clippy 和测试
```

编码规范、测试和各平台的说明见 [AGENTS.md](AGENTS.md)。

## 许可证

与上游 Warp 相同：

- UI 框架（`warpui_core` 和 `warpui` 两个 crate）使用 [MIT 许可证](LICENSE-MIT)。
- 其余代码使用 [AGPL v3](LICENSE-AGPL)。Ferry 的改动同样以 AGPL v3 开源。

原版权声明见各许可证文件。

## 致谢

感谢 Warp 团队开源了 Warp 的客户端代码。Warp 列出的一些开源依赖，Ferry 同样受益于它们：

- [Tokio](https://github.com/tokio-rs/tokio)
- [NuShell](https://github.com/nushell/nushell)
- [Fig Completion Specs](https://github.com/withfig/autocomplete)
- [Warp Server Framework](https://github.com/seanmonstar/warp)
- [Alacritty](https://github.com/alacritty/alacritty)
- [Hyper HTTP library](https://github.com/hyperium/hyper)
- [FontKit](https://github.com/servo/font-kit)
- [Core-foundation](https://github.com/servo/core-foundation-rs)
- [Smol](https://github.com/smol-rs/smol)
