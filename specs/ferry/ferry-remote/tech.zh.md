# ferry-remote —— 技术规格

英文版（以英文版为准）：[tech.md](tech.md)

（补写的规格，对应 `crates/ferry_remote` 0.5.10，协议号 3。约定编号见 [product.zh.md](product.zh.md)。）

## 现状

### 组成

| 部分 | 位置 | 作用 |
|---|---|---|
| 命令行 | `crates/ferry_remote/src/main.rs`（`cli::run`） | 解析参数，分派到客户端、`proxy`、`daemon`、`list`/`status`/`config set`/`restart-daemon`/`kill`/`history`/`clipboard`/`clipboard-sync`/`send`/`devices`/`outbox`/`outbox-fetch`/`protocol-version`/`open-udp`/`install` |
| 客户端 | `client.rs`（`Client`、`attach`） | 连接、重连、输入重发、输出续传、UDP 切换、提示、剪贴板同步；`Transport`/`Frontend` 两个接口让 iPhone 客户端（`ios/FerryCore`）复用同一逻辑 |
| 本地终端 | `local.rs`（`SshTransport`、`TerminalFrontend`）、`terminal.rs` | 用系统 `ssh` 开连接；原始模式、尺寸、Windows 控制台读写；`link_state_sequence` 向 Ferry 报连接状态 |
| 远端检查与安装 | `remote.rs`（`bootstrap_command`、`probe`、`parse_probe`、`ensure_worker`、`install`、`worker_command`、`run_to_completion`） | 一次 ssh 完成检查 + 启动 proxy；Windows 检查用 `powershell -EncodedCommand` |
| proxy | `proxy.rs`（`connect_or_start_daemon`、`replace_outdated_daemon`、`detach`） | ssh 在远端运行它；启动守护进程（必要时替换旧版），把 ssh 通道和守护进程的套接字双向转发 |
| 守护进程 | `daemon.rs`（`run`、`serve_connection`、`session_for`、`serve_attach`、`send_stream`、`pump_output`、`wait_for_exit`、`kill_session`、`reclaim_detached`、`exit_when_idle`、`ClientSizes`） | 持有会话的 PTY 和输出日志，服务接入、列表、历史、结束会话 |
| 本机通信 | `ipc.rs` | Unix：`run-v3/daemon.sock`（0700 目录）；Windows：只听回环的 TCP 端口，端口和随机密钥写在 `run-v3/daemon.port`，连接先发密钥，守护进程回 1 字节确认 |
| PTY | `pty.rs`（Unix，登录 shell）、`pty_windows.rs` + `conpty.rs`（ConPTY，作业对象，自带的 Windows Terminal 版 conpty） | 启动 shell，`FERRY_REMOTE_SESSION` 写入会话环境 |
| 输出日志 | `output_log.rs`（`OutputLog`） | 环形保留最近 N MB，按绝对字节偏移读；记住被丢弃部分的状态序列；保存时打码（`secret_redact`，回扫 4 KB） |
| 历史清理 | `history.rs`（`clean`、`render_drawn`） | 供 `ferry-remote history` 使用 |
| shell 集成 | `integration.rs`（`Shell`、`write_startup`、`Tracker`） | 内嵌 `app/assets/bundled/bootstrap/` 的脚本，按版本写到运行目录；跟踪集成消息供接管 |
| UDP | `datagram.rs`（包格式、加密、`RttEstimator`）、`udp_server.rs`（`UdpServer`、`Channel`）、`udp_client.rs`（`UdpLink`） | 见“传输” |
| Ctrl-C 跳过 | `skip.rs`（`plan`、`is_interrupt`） | 见约定 19 |
| 预测回显 | `screen.rs`（屏幕模型）、`predict.rs`（`Predictor`） | 见约定 21 |
| 防火墙 | `firewall.rs` | `udp-blocked` 记录、`open-udp` 脚本（ufw/firewalld/iptables/macOS/Windows） |
| 剪贴板 | `clipboard.rs`（`take_requests`、`sync_to_host`、`run_sync_server`、`host_paths`） | 见约定 40–42 |
| 身份与来访 | `identity.rs`（`client_identity`、`hash_machine_id`）、`visitors.rs`（`record`） | 见约定 43 |
| 主机设置 | `config.rs`（`Config`、`load`、`parse`、`to_toml`） | 自写的简单 TOML 解析（worker 不引入 toml 库） |
| 包追踪 | `trace.rs` | 客户端 `FERRY_REMOTE_TRACE=文件`；远端在 `run-v3/` 下建 `trace` 文件，守护进程写 `trace.log` |

Ferry 一侧：

- `crates/remote_hosts/src/command.rs`：`validate_session_name`、`worker_list_args`（`--list --json --batch [--install]`）、
  `worker_kill_args`、`worker_attach_command`、`remote_history_command`；`probe.rs`：解析 `--list --json` 的输出和 ssh 错误分类。
- `app/src/remote_hosts/mod.rs`：`RemoteHosts` 模型，`check_host`（60 秒超时）、`session_attach`（决定是“接管/初始化”还是
  “普通终端”、要不要事后跑 history）、`worker_path`（安装包里与 app 同目录的 `ferry-remote`）；`view.rs` 是面板。
- `app/src/terminal/warpify/settings.rs` 的 `is_ferry_remote_attach`：识别终端里运行的是“接入会话”的命令（排除
  `--list`、`install`、`history` 等），据此把它当子 shell 处理（`app/src/terminal/view.rs` 中等链路接通后再初始化、
  接管时清掉 ssh 块、不弹 Warpify 横幅）。
- `app/src/terminal/model/ansi`：解析 `OSC 6973`（`link=up|down|off`、`adopt=ID[;running]`），驱动窗格顶部状态栏和接管。
- `app/src/terminal/view.rs`：`reattach_remote_session` / `try_remote_reattach`（约定 32）、`is_attached_or_attaching_to`
  （约定 27）、`paste_files_into_remote_session`；快照字段 `terminal_panes.remote_session`（`app/src/persistence/sqlite.rs`）。
- `app/src/terminal/remote_clipboard.rs`、`remote_clipboard_sync.rs`：本机剪贴板文件夹和账号间同步。
- `app/src/settings/remote_sessions.rs`（客户端设置）、`app/src/settings_view/remote_sessions_page.rs`（设置页，主机设置通过本机
  `ferry-remote status` / `config set` / `restart-daemon` 读写）。
- Ferry 启动的 shell 带 `FERRY_TERMINAL=1` 和 `FERRY_DEVICE_ID`（`app/src/terminal/local_tty/`）。

## 方案

### 数据流

```mermaid
sequenceDiagram
    participant C as 客户端 (ferry-remote)
    participant S as ssh / sshd
    participant P as proxy (远端)
    participant D as 守护进程 (远端)
    C->>S: ssh DEST '<bootstrap 脚本>'
    S->>P: 找到同版本 worker：echo FSW-PROXY; exec proxy
    P->>D: 连接 run-v3（必要时启动/替换守护进程）
    C->>D: Hello{version:3, Attach{session, client_id, resume_output_offset, features, client}}
    D-->>C: Attached{output_offset, input_received, features, udp?, integration?}
    D-->>C: Output{offset, data} ...
    C->>D: Input{offset, data} / Resize / Ping / OutputAck
    Note over C,D: 有 udp 提供时：UDP 收到回包后关掉 ssh
```

没找到同版本 worker 时 bootstrap 打印完检查结果就结束（`FSW-PROBE … FSW-SESSIONS … FSW-END`），客户端按
`parse_probe` 的结果走 `ensure_worker`（安装/升级）再开第二条 ssh 运行 proxy。没有任何输出且 ssh 不是以 255 退出时
说明不是 POSIX 主机，改跑 Windows 检查。远端命令按 sshd 的 shell 拼写（`worker_command`：cmd 写 `"路径" proxy`，
PowerShell 写 `& '路径' proxy`）。

### 帧与消息（`protocol.rs`）

- 帧：4 字节小端长度 + 1 字节类型 + 负载；最大 4 MB，输出按 64 KB 分块。`Input`/`Output` 负载是 8 字节小端偏移 + 原始字节，
  其他是 JSON（`OutputAck`、`Skipped`、`EchoAck` 为定长二进制）。
- 请求：`Attach`、`List`、`History{session, max_bytes, before_attach}`、`Kill`、`Info`（老守护进程不认 `Info`，会直接断开）。
- 偏移：输出按会话的绝对字节偏移；输入按“每个 client_id 的字节数”。守护进程的 `Session::write_input` 丢掉已收到的部分，
  并在 `input_received` 锁内写入，所以 ssh 与 UDP 同时送来的同一段输入只写一次（约定 12）。`client_id` 每个客户端进程随机生成一次。
- 能力协商：`AttachRequest.features` ⊆ {`flow`, `skip`, `echo`, `udp`, `integration`, `focus`}，守护进程按 `agreed_features`
  回答支持的子集；`udp` 在没有 UDP 服务器时去掉。协议号仍是 3，新字段都带 `#[serde(default)]`，老对端能解析。
- `flow`：客户端每 50 ms 或每 16 KB 回 `OutputAck`；ssh 上未确认的输出窗口为 0.5 秒能送达的量，至少 32 KB。
- 续传：`resume_output_offset` 有值时从那里续传；没有时按 `history_bytes` 回放（或按集成接管的起点），`fresh_attach_offset`
  记下新接入的位置供 `history --before-attach`。请求的位置已被日志丢弃时 `truncated = true`，从最早还在处开始。

### 传输

**ssh**：`local.rs` 的 `SshTransport` 用 `ServerAliveInterval=3`、`ServerAliveCountMax=3`；第一次连接 `ConnectTimeout=5`，
之后 10。客户端 3 秒 ping，10 秒静默算断，重连间隔 0.5 秒起加倍至 10 秒；正在连的尝试 20 秒没接上就放弃。

**UDP**（`datagram.rs`）：

- 包：`通道号 u32 LE | 序号 48 位 LE | ChaCha20-Poly1305(正文) + 16 字节标签`，10 字节包头也参与认证；nonce = 方向 + 序号，
  双方各自编号，不重用 nonce。包最大 1200 字节，段负载最多 1080 字节，输入最多 1000 字节/包。
- 建立：守护进程在 `Attached.udp` 里给出端口、通道号、32 字节密钥（base64，经 ssh 传）。端口默认取 60001–61000 中第一个空闲的
  （`UdpServer::start`）。客户端 5 秒内没收到合法回包就放弃 UDP（`UDP_SETUP_LIMIT`）并记为被挡（`firewall::note_blocked`）。
- 地址迁移：守护进程只让序号比已见过的更大的合法包改变回复地址；客户端每 100 ms 检查出口地址，变了换 socket，
  无回应时每 10 秒换一次 socket（防 NAT 忘记映射）。
- 可靠性：输出按 `[start, end)` 段发送，客户端乱序重组、去重，最多 16 个 SACK 区间；段先 deflate（变小才用）。
  RTO = srtt + 4·rttvar，夹在 40 ms–1 s，不做指数退避。拥塞窗口 4–4096 包（初始 16），按最近几个 RTT 的最小值判断排队，
  发包按 RTT/窗口平滑。
- 断网恢复：客户端静默时前 10 分钟每 100 ms 探测、之后每秒；守护进程在客户端静默的前 2 秒每 100 ms 主动补发，之后只回应
  客户端（避免 ARP 重试把恢复拖到秒级）；静默 700 ms 以上后一听到客户端，就把未确认的输出立即全部重发。
- 静默（`UdpLink::silence`；1.5 秒后的提示、10 秒后的换 socket、15 秒后的 ssh 兜底都按它算）：客户端发了问、在 RTO 内没得到回答时开始，或者从连续到来（间隔小于
  0.5 秒）的输出停了好几个间隔时的最后一个包开始；收到任何包就结束。要求回复的包和带输入的包都算发问；3 秒没听到任何东西、也没发过问时，发一次心跳。空闲链路上
  不从“最后听到的包”算静默：那样会把等下一次心跳的时间也算进去，心跳的回答晚几十毫秒就立刻提示。
- 丢包时重复：估计丢包率 > 1% 或 60 秒内丢过包时，按键包 15 ms 后各再发一次；中断键总是重发。对方故意重复的包不回确认。
- 守护进程不认识通道（重启过）时回一个明文的特殊包（序号 = 最大值），客户端立即走 ssh 重接。通道最多 256 个，
  从未接通的 2 分钟回收，静默的 7 天回收；会话结束后再告知 30 秒。
- 回退：UDP 已建立后若静默 15 秒，客户端另起 ssh（`SSH_FALLBACK_AFTER`，加倍到 120 秒）。

### 守护进程与会话

- 启动：proxy 拿 `run-v3/daemon.lock` 文件锁，只有一个 proxy 启动守护进程；Unix 用 `setsid` 脱离 ssh，Windows 用
  `DETACHED_PROCESS | CREATE_BREAKAWAY_FROM_JOB`（不建新进程组），并在守护进程里 `SetConsoleCtrlHandler(NULL, FALSE)` 恢复 Ctrl-C。
  5 秒内没监听上就报错（指向 `daemon.log`）。
- 输出：`pump_output` 读 PTY → `OutputLog::push` → 唤醒各订阅者；有在线且落后 > 1 MB 的 `flow` 客户端时暂停读 PTY，
  中断键后 2 秒不暂停（约定 20）。
- 尺寸：`ClientSizes` 记录每个 client_id 最后报告的尺寸；`resize` 立即生效，`write_input` 在写入前把尺寸改回打字者的
  （约定 24）。UDP 上的 `focus` 计数增大时视为一次尺寸报告（约定 25）。新接入繁忙会话时行数先减一再恢复，触发重绘（约定 26）。
- 结束：`wait_for_exit` 等 shell 退出，200 ms 后关闭终端，把日志移入“已结束会话”（32 个、7 天）。`kill_session` 先挂断
  （Windows 结束作业），每轮等 3 秒，两轮后报错。`reclaim_detached` 每 5 秒检查一次无人连接的会话。
- 集成接管：`integration::Tracker` 观察输出里的 `InitShell`/`Bootstrapped`/`Precmd`/`Preexec`（bash/zsh/fish 是 DCS，PowerShell
  是 OSC，因为 ConPTY 丢 DCS）。Ferry 新接入时回 `IntegrationReplay{session_id, replay, running}`，客户端先写
  `OSC 6973;adopt=ID[;running]` 再写 replay，输出从运行中命令的起点或末尾开始。
- 版本替换：proxy 用 `Info` 问守护进程版本，旧于自己且没有运行中会话时结束它再启动新的（`replace_outdated_daemon`）；
  有会话的旧守护进程保留。

### 远端存储位置（`~` 在 Windows 上是 `%USERPROFILE%`）

| 路径 | 内容 |
|---|---|
| `~/.ferry-remote/`（0700） | worker 的根目录 |
| `~/.ferry-remote/bin/ferry-remote[.exe]` | 安装的 worker；上传时先写 `.upload.<pid>` 再改名。Windows 上旧版改名为 `*.<pid>.old`，之后删除 |
| `~/.ferry-remote/bin/conpty-<版本>/` | Windows：自带的 `conpty.dll` 和 `<arch>/OpenConsole.exe`，每个版本写一次 |
| `~/.ferry-remote/run-v3/`（0700） | 本协议版本的守护进程：`daemon.sock` 或 `daemon.port`、`daemon.lock`、`daemon.log`、`trace`/`trace.log`、`integration-{bash,fish,pwsh}-<版本>.*` 和 `integration-zsh-<版本>/` |
| `~/.ferry-remote/config.toml` | 主机设置（约定 48），由 `config set` 或手工编辑 |
| `~/.ferry-remote/clients.json` | 来访记录（约定 43） |
| `~/.ferry-remote/clipboard/` | 剪贴板镜像（约定 40–42） |
| `~/.ferry-remote/outbox/` | 用 `send` 发给 Ferry、等待取走的文件（见[收件箱规格](../inbox/tech.zh.md)） |
| 客户端本机 `~/.ferry-remote/udp-blocked` | UDP 被挡的主机及“已问过”标记（约定 22） |

### 版本与升级

- `ferry-remote protocol-version` 输出 `<协议号> <版本>`。检查脚本依次找 `~/.ferry-remote/bin/ferry-remote`、PATH、
  `/opt/ferry/ferry-remote`、macOS 的 `Ferry.app`，取第一个协议号相同的。
- `bootstrap_command` 只在 `"<协议号> <版本>"` 完全相同时直接 `exec proxy`；否则 `ensure_worker`：有兼容 worker 且不是
  “更旧且本机有对应平台的二进制”时直接用，否则安装。`is_older_version` 按 `major.minor.patch` 数字比较。
- 本机找各平台 worker 的顺序（`local_binary_for`）：平台相同时用自己；否则 `$FERRY_REMOTE_BINARIES`、同目录的
  `ferry-remote-binaries/<os>-<arch>/`、macOS 的 `../Resources/ferry-remote-binaries/`。打包由 `script/build_ferry_remote_binaries`
  生成；macOS 和 Windows 的 worker 只能在各自系统上编译，打其他平台的包时通过 `FERRY_REMOTE_EXTRA_BINARIES` 传入。
- Windows 上传：PowerShell 会自己读重定向的 stdin（二进制读到约 132 KB 卡住），所以发 76 字符一行的 base64，由 `$input` 读入；
  安装脚本以 `exit 0` 结束，避免删不掉 `.old` 时被误报失败。
- Ferry 面板检查时传 `--install` 由设置 `AutoInstallRemoteWorker` 决定；接入路径（`SshTransport::prepare_worker`）总是
  `ensure_worker`。

## 测试与验证

单元测试：`cargo nextest run -p ferry_remote -p remote_hosts`，app 侧的用 `-p warp` 加过滤。手动验证用一次性的 Docker SSH 主机
（仓库里 `ferry-remote-e2e` 技能的 fixture），弱网用 `script/weaknet_bench/run`（T0–T8，见 `docs/ferry-remote-weaknet.md`）。
下表中 `fr::` 是 `ferry_remote::` 的缩写。

| 约定 | 验证方式 |
|---|---|
| 1 | `remote_hosts::command::tests::session_names`；手动：新名字建会话、已有名字接回 |
| 2 | 弱网基准 T7（杀客户端后接回）；手动：断开 ssh / 杀客户端后接回，程序仍在运行 |
| 3 | `fr::remote::tests::reads_the_configured_remote_command`、`fr::remote::tests::ssh_commands_leave_out_the_configured_remote_command`；手动：`--cwd` 不存在的目录 |
| 4 | 手动：`Ctrl-^ .` 断开、`Ctrl-^ Ctrl-^` |
| 5 | 手动：`exit` 后列表显示已结束，再接入看到旧输出和 `session started again` |
| 6 | 手动：接入后在另一端 `kill` 会话，断网再恢复，客户端报会话已结束 |
| 7 | `remote_hosts::command::tests::kill_args`；手动：面板“结束会话”、结束不存在的会话 |
| 8 | 手动：`FERRY_REMOTE_RECLAIM_AFTER_SECS=30` 启动守护进程，断开后等待；无会话 60 秒后守护进程退出 |
| 9 | `fr::remote::tests::reads_a_probe_with_a_worker_and_sessions`、`fr::remote::tests::reads_a_probe_without_a_worker`、`fr::remote::tests::probe_script_has_no_single_quotes`；`FERRY_REMOTE_TRACE` 确认同版本时只有一条 ssh |
| 10 | 弱网基准 T0；手动：错误密钥（立即失败）、拔网线后连接（重试提示） |
| 11 | `remote_hosts::command::tests::worker_commands_for_an_alias`（`--no-udp`）、`fr::config::tests::ports_off_turns_udp_off`；手动：远端挡 UDP 时留在 ssh |
| 12 | `fr::udp_client::tests::puts_segments_back_in_order`、`fr::udp_client::tests::drops_what_it_already_has`、`fr::datagram::tests::bodies_round_trip`、`fr::protocol::tests::messages_round_trip`；弱网基准 T3（断网期间的按键恰好到达一次） |
| 13 | 弱网基准 T3（UDP 组） |
| 14 | `fr::datagram::tests::sealed_packets_open_only_with_the_key_and_direction`；弱网基准 T4 |
| 15 | `fr::datagram::tests::unknown_channel_replies_are_recognised`；手动：连着时 `restart-daemon`/杀守护进程 |
| 16 | 弱网基准 T3/T4（仅 SSH 组） |
| 17 | `fr::terminal::tests::link_state_sequences_are_private_oscs`、`warp::terminal::model::ansi::tests::parse_ferry_remote_link_state`；`fr::udp_client::tests`（`a_heartbeat_answered_a_little_late_is_not_silence`、`silence_counts_from_the_question_that_got_no_answer`、`silence_lasts_until_something_arrives`、`output_that_stops_short_is_silence_from_its_last_packet`）；手动：Ferry 里断网看状态栏，普通终端看提示行（空闲时和连续输出时，在 Docker 主机上用 `netem loss 100%`），以及 Mac 客户端和差网络下把会话空闲几分钟：不提示 |
| 18 | `fr::udp_client::tests::a_repeat_just_after_the_ack_is_not_acknowledged_again`；弱网基准 T1/T2（P3/P4） |
| 19 | `fr::skip::tests::little_output_is_not_skipped`、`fr::skip::tests::skips_to_a_line_near_the_end`、`fr::skip::tests::keeps_state_but_not_drawing`、`fr::skip::tests::notices_the_alternate_screen`、`fr::skip::tests::never_cuts_inside_a_sequence`、`fr::skip::tests::interrupt_keys`、`fr::skip::tests::skips_what_the_log_dropped_keeping_its_state`、`fr::udp_server::tests::small_skips_are_one_segment`、`fr::udp_server::tests::large_skips_are_split_in_order`、`fr::udp_client::tests::skips_count_as_one_piece`；弱网基准 T5 |
| 20 | 弱网基准 T8（5000 行完整）；手动：`yes` 刷屏时 Ctrl-C 能停 |
| 21 | `fr::predict::tests::shows_predictions_once_one_was_right`、`fr::predict::tests::takes_back_wrong_predictions`、`fr::predict::tests::does_not_predict_without_reason`、`fr::screen::tests::*`；弱网基准 T1 |
| 22 | `fr::firewall::tests::reads_the_result_line`、`fr::firewall::tests::the_relay_shows_prompts_and_keeps_results_back`、`fr::firewall::tests::the_scripts_have_no_single_quotes_where_the_shell_would_see_them`；手动：Docker 主机开 ufw |
| 23 | 手动：两个终端接同一会话，互相看到输入输出；列表的已连接数 |
| 24 | `fr::daemon::tests::reported_size_is_taken`、`fr::daemon::tests::typing_client_gets_its_size_back`、`fr::daemon::tests::client_without_a_size_changes_nothing` |
| 25 | 手动：iPhone 客户端切到前台 |
| 26 | 手动：会话里开 `htop`/`vim`，从另一端新接入 |
| 27 | 手动：面板里连续点同一会话两次 |
| 28 | `fr::output_log::tests::keeps_the_most_recent_bytes`、`fr::output_log::tests::reads_ranges`、`fr::output_log::tests::remembers_state_changes_of_dropped_output`、`fr::config::tests::reads_every_setting` |
| 29 | 手动：`--history 0` 与默认值对比；输出超过保留量后新接入 |
| 30 | `fr::history::tests::*`（如 `drops_shell_integration_hooks`、`drops_full_screen_programs`、`drops_earlier_history_and_setup_lines`、`drops_questions_to_the_terminal`、`output_drawn_from_the_top_after_each_reset_is_put_together`）、`fr::screen::tests::output_drawn_by_position_renders_as_text`、`remote_hosts::command::tests::history_command` |
| 31 | `fr::output_log::tests::masks_secrets_as_output_is_kept`、`fr::output_log::tests::masks_secrets_split_between_reads`、`fr::output_log::tests::keeps_offsets_when_masking_after_eviction`、`fr::output_log::tests::keeps_secrets_without_a_redactor`、`fr::config::tests::redacts_output_unless_turned_off` |
| 32 | `warp::persistence::sqlite::tests::test_sqlite_round_trips_tab_groups`（`remote_session` 快照）；手动：重启 Ferry（主机在线/离线/会话已删/标签页有输入） |
| 33 | `fr::remote::tests::platform_keys`、`fr::remote::tests::windows_platform_keys`、`fr::remote::tests::platforms`、`fr::remote::tests::binaries_for_other_platforms_come_from_the_binaries_dir`；手动：全新 Docker 主机接入 |
| 34 | `fr::protocol::tests::versions`、`remote_hosts::probe::tests::a_host_without_a_usable_worker_cannot_connect`；手动：远端放旧版/新版 worker 后接入 |
| 35 | `remote_hosts::command::tests::worker_commands_for_an_alias`（`--install`）；手动：关掉设置后检查主机 |
| 36 | `fr::protocol::tests::attach_messages_from_older_peers_still_parse`；手动：旧守护进程有会话时用新版接入，会话保留；无会话时被替换（`ferry-remote status`） |
| 37 | `fr::integration::tests::bash_zsh_and_fish_are_supported`、`fr::integration::tests::the_script_is_put_together_as_ferry_does`、`fr::integration::tests::the_zsh_and_fish_scripts_are_put_together_as_ferry_does`、`fr::integration::tests::the_powershell_startup_says_who_it_is_then_loads_the_integration`、`fr::integration::tests::startup_files_are_written_once_per_version` |
| 38 | `fr::integration::tests::follows_the_shell_through_its_messages`、`fr::integration::tests::messages_split_across_reads_are_found`、`fr::integration::tests::powershell_messages_are_followed_too`、`fr::integration::tests::an_idle_shell_is_replayed_with_its_prompt`、`fr::integration::tests::other_terminals_get_the_output_without_the_messages`、`warp::terminal::warpify::settings::tests::ferry_remote_attach_opens_a_subshell`；手动：Ferry 在运行 `claude` 等程序时接入 |
| 39 | `fr::history::tests::drops_the_echoed_setup_script`、`fr::history::tests::drops_what_the_setup_printed_until_it_is_complete`；手动：在普通终端（不是 Ferry）里建会话，再从 Ferry 接入（shell 空闲 / 有程序在跑） |
| 40 | `warp::terminal::remote_clipboard::tests::text_pastes_as_text`、`warp::terminal::remote_clipboard::tests::an_image_goes_into_the_folder_once`、`warp::terminal::remote_clipboard::tests::names_can_be_typed_unquoted`、`fr::clipboard::tests::types_the_paths_on_the_host`、`fr::clipboard::tests::takes_ferry_requests_out_of_the_input` |
| 41 | 手动：shell 空闲时和 `cat` 运行时各粘贴一张图 |
| 42 | `warp::terminal::remote_clipboard::tests::too_large_files_are_refused`、`warp::terminal::remote_clipboard::tests::the_least_recently_used_go_first`、`fr::clipboard::tests::mirrors_the_folder_and_sends_only_what_changed`、`fr::clipboard::tests::only_plain_names_are_clipboard_files` |
| 43 | `fr::visitors::tests::the_same_visitor_is_updated_not_added_again`、`fr::visitors::tests::visitors_are_told_apart_by_installation_machine_or_host`、`fr::visitors::tests::old_visitors_are_forgotten`、`fr::identity::tests::hashes_are_stable_short_and_hide_the_id`、`warp::remote_hosts::tests::visitors_become_rows_of_this_device` |
| 44 | `fr::remote::tests::reads_a_windows_probe`、`fr::remote::tests::worker_commands_for_each_remote_shell`、`fr::remote::tests::powershell_commands_show_no_progress`、`remote_hosts::command::tests::powershell_commands_run_quoted_programs_with_the_call_operator`；手动：Windows 主机 |
| 45 | 手动（Windows 主机）：断开后接回、Ctrl-C 停 `ping -t`、命令块顺序、结束会话后无残留进程 |
| 46 | 手动（Windows 主机）：守护进程有会话时升级 worker，安装成功且新连接用新版 |
| 47 | 手动：`max_sessions = 1` 后建第二个会话 |
| 48 | `fr::config::tests::defaults_when_empty`、`fr::config::tests::reads_every_setting`、`fr::config::tests::round_trips_its_own_text`、`fr::config::tests::bad_values_keep_their_defaults`、`fr::config::tests::ports_off_turns_udp_off`、`fr::cli::tests::sessions_table_lines_up`（二进制内） |
| 49 | `remote_hosts::probe::tests::ssh_errors_are_classified`、`remote_hosts::probe::tests::output_that_is_not_a_listing_is_unexpected`；手动：连不存在的主机 |
| 50 | `fr::client::tests::*`（`OutputHold`：`releases_once_output_pauses`、`releases_after_the_limit_while_output_keeps_coming`）；手动：在无头 Ferry 里，从另一种尺寸的终端连到一个会话，会话里的程序收到 SIGWINCH 就重印约 1 MB 宽字符、带颜色的文字，链路 50 毫秒 / 8 Mbit/s：截图先是空白，然后直接是末尾，中间没有滚动 |

注意：Windows 主机测新代码时，同版本 worker 不会被替换，要先结束远端守护进程并确认旧的 `ferry-remote.exe` 已删掉；Ctrl-C 会清空控制台
输入缓冲，测试里按 Ctrl-C 后要等提示符再输入；解析 ConPTY 输出前先去掉 CSI/OSC 和 `\r`。Win32-OpenSSH 的 `ssh.exe` 在 stdout 是管道且没有
控制台时不会退出，一次性 ssh 调用都要走 `remote::run_to_completion`（Windows 上 stdout 写临时文件）。

## 风险与后续

- **UDP 发送线程的切片溢出**：`udp_server.rs` 的 `Channel` 取下一段时，用 `frontier - start` 切 `data`；`start` 大于 `frontier`
  时（如跳过或日志丢弃之后）会下溢而 panic，曾在日志里出现过（`range start index 18446744073709547419`）。应改成饱和相减或在
  `start >= frontier` 时不观察，并补一个测试。
- **长时间断网恢复慢约 1 秒**、**仅 ssh 换网络 10–15 秒**：见 product.md 未决问题；前者可在 UDP 恢复时放弃进行中的 ssh 回退，
  后者可让 ssh 传输也监视出口地址。
- **协议演进**：协议号固定为 3，靠 `features` 和 `serde(default)` 兼容。不兼容的改动要升协议号，新守护进程会用新的 `run-v<N>`
  目录，旧会话留在旧守护进程上直到结束——这时 Ferry 看不到旧会话，需要在列表里提示。
- **有会话的旧守护进程不升级**：长期不结束的会话会一直跑旧版守护进程，新功能（如打码、来访记录）对它们不生效；`ferry-remote status`
  能看到版本，设置页可以提示。
- **worker 版本号**：worker 代码有改动必须升 `crates/ferry_remote/Cargo.toml` 的版本，否则已装同版本的主机不会更新。
- **`open-udp` 用默认端口**：读不到主机自定义的端口，可以改为先在远端读 `config.toml`。
- **自动安装设置只管检查**：如果要让“关掉自动安装”也阻止接入时安装，需要给 `ensure_worker` 加开关并在 `worker_attach_command` 里传。
- **重启后重连把已结束会话当存在**：`session_attach` 的 `was_set_up_before` 来自列表，列表包含已结束会话；可改为只看未结束的。
- **Windows**：ARM64 worker 未编译（`platform_key` 已支持 `windows-aarch64`）；Mac/Windows 作为客户端连 Windows 主机未实测。
