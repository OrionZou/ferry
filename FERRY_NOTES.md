# Ferry 开发笔记

Ferry（渡）是从 Warp 精简出来的自用终端：删掉了 AI，账号和会话共享改用自建的 Supabase，界面有中英文，另外加了远程主机面板、ferry-ssh-worker 和快捷命令。本文记录到 2026-12-01 为止做过的事、各部分在代码里的位置，以及踩过的坑。

- 代码分支：本地 `slim/strip-ai-auth-i18n`，推送到私有仓库 `OrionZou/warp-slim` 的 `main`。
- 后端：独立仓库 `OrionZou/warp-slim-backend`（本地 `../warp-slim-backend`），存放 Supabase 的迁移、邮件模板和配置。
- 不要推送到 `origin`，它是上游 `warpdotdev/warp`。

---

## 1. 做了什么

| 阶段 | 内容 | 主要提交 |
|---|---|---|
| 账号与共享 | 账号改为 Supabase 邮箱+密码；会话共享改走 Supabase Realtime，由共享方的客户端做主 | `9371015c` `f33260036` `4b1e429f` `f6051463` |
| 删除 AI | 删除 AI 模块、只给 AI 用的 crate、工具面板（扳手、网格两个按钮）、Agent 管理和 Agent 信箱 | `347a7d1e` `db3242d4` `ae1e359a` `0231c233` |
| 中文化 | 界面全部翻译为简体中文；中文输入法输入的邮箱也能识别 | `2d95f2ce` `83ab174d` |
| 断开 Warp 服务 | 正式版不再访问 Warp 的更新和遥测服务 | `6e98ca0c` |
| 打包 | Linux `.deb` / AppImage，macOS `.app` / `.dmg`（ad-hoc 签名），版本号按构建顺序排序 | `4a0695e0` `a44afb1c` |
| 品牌 | 改名 Ferry：二进制、包名、`dev.ferry.Ferry`、`ferry://`、`~/.ferry`；标签页默认竖排在左侧 | `24ad020a` `2e5d61bc` |
| 远程主机面板 | 列出 `~/.ferry/ssh_config` 里的主机和账号下的其他设备，可以检查、连接 | `5e5ad405` |
| ferry-ssh-worker | 自研的断线可续、会话常驻的远程终端，替代 mosh + zellij（详见第 3 节） | `9de6f9f5` … `c5c24cdc` |
| 共享链接 | 共享链接改为网址 https://ferry-share-hhr.pages.dev/shared_session/… | `630572d9` `90bbf77b` |
| 快捷命令 | 用短命令代替长命令，按主机区分，配置在 `~/.ferry/quick_commands.toml` | `cdd6e3a5` |
| 细节 | 远程会话的连接状态灯；注册邮箱已存在时给出提示 | `f14b7f53` `3240f48a` |
| Windows | Windows 能重新编译；安装包换成 Ferry 品牌并有中文界面；worker 客户端支持 Windows | `0f75fb58` `19192cc3` `e7dec6d7` `6322dcb3` 等 |
| Windows 远程主机 | ferry-ssh-worker 0.4.0：Windows 也能当被连接的远程主机（ConPTY 会话、断线续传、自动安装），见 3、4.5 节 | 本次提交 |

发布（都是私有仓库里的 prerelease）：
- `v0.1.0-cdd6e3a5`：Linux `.deb` / AppImage，macOS arm64 `.dmg`
- `v0.1.0-6322dcb3`：Windows x64 安装包

---

## 2. 代码在哪里

| 功能 | 位置 |
|---|---|
| Supabase 登录 | `crates/warp_server_client/src/auth/supabase.rs`。项目地址可用 `WARP_SUPABASE_URL` / `WARP_SUPABASE_KEY` 覆盖 |
| 会话共享传输 | `crates/session_relay`：`host.rs` 是共享方，`realtime.rs` 是 Realtime 连接；端到端测试在 `examples/e2e.rs` |
| 共享 UI 接入 | `app/src/terminal/shared_session/{sharer,viewer}/network.rs` |
| 远程主机逻辑 | `crates/remote_hosts`：`command.rs` 拼接命令和转义，`probe.rs` 检查主机，`device.rs` 上报本机信息 |
| 远程主机 UI | `app/src/remote_hosts/` |
| ferry-ssh-worker | `crates/ferry_ssh_worker`（客户端、守护进程、PTY、协议、历史输出） |
| worker 接入终端 | `app/src/terminal/warpify/settings.rs` 中的 `is_ferry_ssh_worker_attach` |
| 快捷命令 | `app/src/quick_commands/` |
| 图标源文件 | `app/channels/oss/icon/source/`（`ferry-icon.svg` 和生成脚本） |
| Linux 打包 | `script/linux/build_slim_packages` |
| macOS 打包 | `script/macos/bundle --channel oss --adhoc` |
| Windows 打包 | `script/windows/bundle.ps1 -CHANNEL oss`，安装脚本是 `windows-installer.iss` |
| 各平台 worker | `script/build_ferry_ssh_worker_binaries` |

Cargo 内部的渠道名仍然叫 `Oss`。界面上提到 Warp 自家服务（Warp Drive、文档、隐私政策等）的文字特意保留了 "Warp"。

---

## 3. ferry-ssh-worker 设计要点

- **目标**：像 mosh 一样在弱网下不断线，像 zellij 一样会话一直留在远程，但显示用的是 Ferry 自己的终端（blocks），而不是另一套 TUI。它是一个独立的命令行程序，Warp 或普通终端也能直接用 `ferry-ssh-worker host session` 连接。
- **结构**：
  - 客户端通过 `ssh` 连到远程，在远程运行 `ferry-ssh-worker proxy`。
  - proxy 连接每个用户各自的守护进程，地址在 `~/.ferry-ssh-worker/run-v3/`：Unix 上是套接字 `daemon.sock`；Windows 上是只监听本机的 TCP 端口，端口号和随机密钥写在 `daemon.port`，连接时先发密钥，守护进程回一个字节确认（`ipc.rs`）。
  - 守护进程持有 PTY，所以 ssh 断了 shell 也不会退出。
- **断线续传**：按字节偏移续传输出，客户端会重发对方还没确认收到的输入。重新连接时，用 `history --before-attach` 补上之前的输出。
- **会话管理**：
  - `--list --json --batch` 列出会话；`--kill` 结束会话；`--install` 在远程没有 worker 时自动安装。
  - 安装包里的 `ferry-ssh-worker-binaries/<platform>/` 带有 Linux x86_64/aarch64（静态 musl）、macOS arm64/x86_64 和 Windows x86_64（`windows-x86_64/ferry-ssh-worker.exe`，静态链接 C 运行库）的 worker。
  - macOS 版只能在 Mac 上编译，Windows 版只能在 Windows 上编译；打其他平台的包时通过 `FERRY_SSH_WORKER_EXTRA_BINARIES` 传入。
- **断开连接**：按 `Ctrl-^` 再按 `.`。
- **Windows 客户端**（`terminal.rs` 的 `win` 模块）：
  - 原始模式用 `ENABLE_VIRTUAL_TERMINAL_INPUT/PROCESSING`。
  - 输出用 `WriteConsoleW`，不完整的 UTF-8 字节先缓存下来，凑齐再写。
  - 输入用 `ReadConsoleW` 转成 UTF-8，跨两次读取的代理对要拼接起来。
  - 窗口大小靠轮询获得。
- **Windows 远程主机**（0.4.0 起）：
  - 检查主机时先用 `sh` 的脚本；没有输出且 ssh 不是以 255 退出时，再用 `powershell -EncodedCommand` 跑一份 Windows 版检查，报告 `os=Windows`、`arch=AMD64`、sshd 的默认 shell（`HKLM\SOFTWARE\OpenSSH\DefaultShell`，默认 `cmd.exe`）。
  - 在远程执行的命令按 sshd 的 shell 拼写（`remote::worker_command`）：cmd 写成 `"路径" proxy`（sshd 自己会包成 `cmd.exe /c "…"`，不要再加一层引号）；PowerShell 写成 `& '路径' proxy`。
  - 会话用 ConPTY（`pty_windows.rs`）；shell 是 `$FERRY_SSH_WORKER_SHELL`、PATH 里的 `pwsh.exe` 或 Windows PowerShell。每个会话的进程放在一个作业对象里：结束会话就结束整个作业，作业里还有别的进程就算"运行中"。
  - 守护进程用 `CREATE_BREAKAWAY_FROM_JOB` 脱离 sshd 的作业，否则连接一断就被杀掉（orion-win11 上 sshd 的作业允许脱离）。
  - 守护进程启动时调用 `SetConsoleCtrlHandler(NULL, FALSE)`：sshd 启动的命令处在新的进程组里，Ctrl-C 被关闭，并会一路继承给会话里的程序。不调用的话，在会话里按 Ctrl-C 停不下程序（已实测）。
  - Ferry 连接 Windows 会话时不做 Ferry 的 shell 集成（没有命令块），因为上游 Warp 的 PowerShell 子 shell 集成还是 `todo!()`（`bootstrap.rs`，PLAT-750），直接用会崩溃。

---

## 4. 重要经验

### 4.1 改代码

- **删除符号前先用 LSP 查引用。** 删 AI 时，按名字批量删除的脚本两次误删了其他枚举里同名的成员。改用 rust-analyzer 的 findReferences / incomingCalls 确认后再删。
- **用独立开关控制功能，不要借用登录状态。** AI 用 `AISettings::AI_AVAILABLE` 关闭；账号和共享代码要保留。
- **只在某个平台编译的代码要到那个平台上编一次。** Linux 上 clippy 全绿，到 Windows 仍可能有 `cfg(windows)` 代码引用已删除的函数，比如 `clear_selections`。改动涉及 `cfg(...)` 时，要在对应平台上至少跑一次 `cargo check`。
- **拼 shell 命令要分清是哪种 shell。** 本机命令在 Windows 上由 PowerShell 执行：
  - 带引号的程序路径前要加 `& `。
  - 单引号转义写成 `''`，不是 `'\''`。
  - 路径里的反斜杠要换成正斜杠。

  在远程 POSIX 主机上执行的部分仍用 POSIX 转义。实现见 `remote_hosts::command` 里的 `Shell`。
- 遵守 AGENTS.md：提交前运行 `./script/format`，并通过 `cargo clippy -p warp -p remote_hosts -p ferry_ssh_worker --all-targets --tests -- -D warnings`。

### 4.2 Linux 编译机

- protoc 不在系统路径里，用 `PROTOC=$HOME/.local/protoc/bin/protoc`。
- 编译 `warp` 这个 crate 峰值内存约 9 GB，earlyoom 会把 rustc 杀掉。出现 `signal: 15, SIGTERM` 就是这个原因，不是代码错误。
  - 用 `-j 3` 编译，可以再加 `--config 'profile.dev.package.warp.debug=0'`。
  - 同一时间只跑一个 cargo 进程。
- `cargo test -p warp --lib` 在这台机器上编不出来，内存不够。小 crate 的测试正常。
- 不碰桌面也能检查 UI：用 `apt-get download` 加 `dpkg -x` 解压出 Xvfb 和 xdotool，配合 `DISPLAY=:99` 和临时的 `XDG_*_HOME` 运行。
- 不要在命令行里写 `pkill -f <pattern>`：如果 pattern 也出现在当前命令里，会把自己的 shell 一起杀掉。要用就写进脚本文件。

### 4.3 Windows 编译机（orion-win11）

- **连接**：
  - 局域网 `ssh orion-win11`。前提是 Wi-Fi 设为"专用网络"，因为 sshd 的防火墙规则只对专用网络生效。
  - 局域网不通时用 Tailscale：`orion-win11.taileb9023.ts.net`。
- **输出与命令**：
  - 输出是 GBK 编码，要接 `| iconv -f gbk`。
  - PowerShell 脚本用 `-EncodedCommand`（UTF-16LE 再 base64）传，并设置 `$ProgressPreference='SilentlyContinue'`，否则输出会被 CLIXML 进度信息刷屏。
  - 不要把错误也过滤掉，否则失败了也看不出来。
  - `Try` 是 PowerShell 的保留字，不能用作函数名。
- **SSH 会话里的限制**：
  - winget 会报"拒绝访问"，改用安装程序自带的静默参数。
  - 运行时间很短的 `ssh -tt` 命令会丢失输出（ConPTY 的问题）。
- **同步代码**：
  - 用 `git push win`，远程仓库设置了 `receive.denyCurrentBranch updateInstead`。
  - receivepack/uploadpack 要包一层 `powershell -NoProfile -Command`，因为 cmd 会弄乱带引号的路径。
  - LFS 用 `--skip-smudge`。
  - Windows 上正在编译时不要推送。
- **访问 GitHub**：Windows 直连 GitHub 会被重置连接。代理只在单条 ssh 命令里通过 `set "HTTPS_PROXY=..."` 临时传入，不写进 Windows 的配置，也不要在输出里显示出来。
- **打包**（完整编译约 15 分钟；只改了安装脚本时加 `-SKIP_BUILD_BINARY`）：
  ```
  set FERRY_SSH_WORKER_EXTRA_BINARIES=C:\Users\zgy12\ferry-worker-binaries & powershell -NoProfile -ExecutionPolicy Bypass -File script\windows\bundle.ps1 -CHANNEL oss -RELEASE_TAG 0.1.0+N.gSHA
  ```
  需要 cargo-about 0.8.4，输出文件是 `script\windows\Output\FerrySetup.exe`。
- **Inno Setup 的坑**：`environment.iss` 的末尾是 `[Code]` 段。在 `#include` 和 `[Setup]` 之间，只能写预处理指令；`;` 注释会被当成 Pascal 代码，报 "'BEGIN' expected"。注释要写在 `#include` 之前。
- **远程安装和启动**：
  - 静默安装：`/VERYSILENT /SUPPRESSMSGBOXES /NORESTART /CURRENTUSER /TASKS="desktopicon,addToPath"`。安装程序最后会在 SSH 的后台会话（session 0）里启动 Ferry，这个窗口看不见，也会让 `Start-Process -Wait` 一直卡住。
  - 要在用户桌面上打开程序，用 `schtasks /Create ... /IT /RL LIMITED` 建一个一次性任务，`/Run` 运行后再删掉。
  - `Register-ScheduledTask` 在 SSH 会话里会静默失败，不要用。

### 4.4 Win32-OpenSSH 的管道问题

`ssh.exe` 在没有真实控制台时（无 pty 的会话，或者像 Ferry 界面那样用 `CREATE_NO_WINDOW` 启动），只要 stdout 是管道，就永远不会退出。stderr 是管道没有影响；stdout 指向文件时正常。

所以 `ferry_ssh_worker::remote::run_to_completion` 在 Windows 上把 stdout 重定向到临时文件，结束后读回来再删掉。远程主机面板的"检查"和"结束会话"都依赖这个函数。以后新增一次性调用 ssh 的地方，也要用它。

### 4.5 Windows 当远程主机的坑

- **PowerShell 会自己读重定向的 stdin。** 用 `[Console]::OpenStandardInput()` 读二进制时，读到 135168 字节后就卡住（同样的数据用 Git 的 `cat.exe` 能完整收到）。所以 Windows 上安装 worker 时，发送的是 76 字符一行的 base64，PowerShell 通过 `$input` 读进来再解码。
- **系统的 ConPTY 会改写输出。** 它会把 shell 的输出重新绘制，未知的 DCS/OSC 序列虽然能透传，但会排到周围文字之前；`PSEUDOCONSOLE_PASSTHROUGH_MODE`（0x8）在这台 Win11 上没有效果。影响：`history` 的起止标记失去作用，多次重连同一个 Windows 会话时，之前的输出可能重复显示。
- **Ctrl-C 会清空控制台的输入缓冲区。** 测试里按 Ctrl-C 后要等提示符出来再输入，否则输入会丢。
- **同版本的 worker 不会自动更新。** 测试新代码时，要先停掉远程的守护进程、删掉 `~/.ferry-ssh-worker/bin/ferry-ssh-worker.exe` 再安装。运行中的 exe 不能覆盖，但可以改名，安装脚本就是先把旧的改名为 `.old`。
- **Unix 套接字路径不能太长**（`SUN_LEN`），用假 HOME 测试时要用短路径。

### 4.6 Mac 编译机（macmini-m6）

- 仓库在 `/Volumes/ssd-mac-os/repos/warp`，环境变量在 `/Volumes/ssd-mac-os/repos/warp-env.sh`，Rust 装在这块 SSD 上。
- 用 `git push mac` 同步代码。
- 打包用 `script/macos/bundle --channel oss --adhoc`。安装包没有公证，第一次打开要右键 →「打开」。
- 不要用 AppleScript / System Events。

### 4.7 Supabase 与网络

- 项目是 `warp-slim`（ref `wlfkskwxqdxycbqtrrny`）。同一组织下的另一个项目属于用户本人，不要碰。
- 在后端仓库根目录运行 `npx supabase ... --remote`，否则会连到本地的 Docker。
- 数据库密码和 SMTP 账号在 `~/.config/warp-slim/supabase.env`，执行 `config push` 前先 source 这个文件。任何密钥都不要打印出来。
- 邮件走 QQ 邮箱的 SMTP（Supabase 自带的邮件服务只能发给组织成员）。验证码 6 位，发送上限 20 封/小时。
- Supabase 的 token 不能发给 warp-server。
- 本机代理偶尔返回 `CONNECT tunnel failed, response 503`，GitHub 和 Supabase 都会遇到。重试即可，不是服务端的问题。

### 4.8 测试方法

- **端到端测试要真的跑一遍**：会话共享用 `session_relay/examples/e2e.rs` 和两个真实的 app 实例测试；worker 在 Linux 和 Mac 之间互连，还从 Windows 连到 Linux 测试了一整套流程（连接、中文、cwd、终端尺寸、断开、列表、带历史重连、退出、结束会话）。
- 解析 ConPTY 的输出前，先去掉 CSI/OSC 转义序列和 `\r`。
- **转发 SSH agent**：Windows 自带的 ssh 不能使用转发过来的 agent。测试时，可以在 Linux 上临时启动一个只监听 127.0.0.1、只认一把临时密钥的 sshd，再用 `ssh -R` 反向隧道让 Windows 连回来。测完关掉并删除这把密钥，系统的 sshd 和 `authorized_keys` 都不要动。
- 测试会话起专门的名字（如 `wintest*`），不要碰用户自己的会话。

### 4.9 协作约定

- **SSH 主机密钥**：不替用户自动信任，由用户自己确认。
- **sudo**：只通过临时的 `SUDO_ASKPASS` 脚本使用，用完立即删除，也不显示密码。
- **推送**：只推到 `github`、`mac`、`win`。不推 `origin`，也不想办法绕过被禁用的 GitHub Actions。
- **敏感信息**：凭据（Supabase、Cloudflare、代理）和用户邮箱都不写进仓库、日志或对外的请求。
- **测试账号**：凭据不写进用户的系统钥匙串。

---

## 5. 已知问题与待办

- **Windows**：
  - 本机命令只按 PowerShell 的语法拼接。默认 shell 改成 Git Bash 或 WSL 时，含空格的路径会出错。
  - 不上报设备地址（`local_addresses` 在非 unix 平台返回空）。
  - 用正式版配置编译时，`warpui_core` 有几处未使用代码的警告；安装脚本里有两个 Inno Setup 的"已过时"提示。
  - 安装包没有签名，会弹 SmartScreen 提示。
  - 静默安装结束时会在后台启动一次 Ferry，因为 `[Run]` 没有 `skipifsilent`。这与上游 Warp 的行为一致，作用是更新后自动重启。
- **Windows 远程主机**：
  - 没有 Ferry 的命令块（需要先实现 PowerShell 子 shell 的 shell 集成）。
  - 多次重连同一会话时，之前的输出可能重复显示（见 4.5）。
  - 只验证了 Linux 连 Windows；Mac 连 Windows、Windows 连 Windows 用的是同一套代码，但还没有实测。
  - ARM64 版 Windows worker 还没有编译。
- **远程主机**：
  - 从面板结束会话后，对应标签页底部会留下重叠的文字。
  - dgx-spark 上的 `test` 会话还在用旧版守护进程。
  - Warp 的 SSH 扩展会让远程主机从 app.warp.dev 下载 Warp，是否禁用还没有决定。
- **共享链接**：用户自己的域名还没配置，目前用的是 `ferry-share-hhr.pages.dev`。
