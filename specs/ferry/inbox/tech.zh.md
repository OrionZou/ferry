# 收件箱 — 技术规格

英文版（以英文版为准）：[tech.md](tech.md)

约定编号指 [product.zh.md](product.zh.md) 里的编号。

## 现状

| 位置 | 可以借用的东西 |
|---|---|
| `crates/ferry_remote/src/clipboard.rs` | 反方向的实现：`sync_to_host` 另开一条 SSH 在主机上运行 `ferry-remote clipboard-sync`，用行协议传文件；`is_valid_name` |
| `crates/ferry_remote/src/client.rs` | `Transport`（`sync_clipboard`）、`Client::sync_clipboard` / `clipboard_synced`：在会话旁边后台传输，用 `running`/`again` 标记，结果以 `Event` 回到客户端主循环 |
| `crates/ferry_remote/src/daemon.rs` | `serve_connection`（每个连接一个 `Request`）、`serve_attach`、`Subscriber`、`Wake`、`StreamSender::handle`、`agreed_features` |
| `crates/ferry_remote/src/udp_server.rs`、`datagram.rs` | UDP 通道：`Event::Wake`；`ServerPacket` 的标志位（服务端标志的第 5–7 位空着） |
| `crates/ferry_remote/src/protocol.rs` | `Request`、`ServerMessage`、`feature`、`ClientIdentity`；协议号 3，扩展靠 `AttachRequest.features` 协商 |
| `crates/ferry_remote/src/visitors.rs`、`identity.rs` | `~/.ferry-remote/clients.json`：谁连过（设备 id、主机名、app）；`FERRY_DEVICE_ID` |
| `crates/ferry_remote/src/pty.rs`、`pty_windows.rs` | 会话的 shell 带 `FERRY_REMOTE_SESSION` |
| `app/src/terminal/remote_clipboard.rs` | `FERRY_CLIPBOARD_DIR`，在 `local_tty/unix.rs` 和 `local_tty/windows/environment.rs` 里和 `FERRY_DEVICE_ID` 一起设给 Ferry 的终端 |
| `app/src/workspace/view.rs` | `add_configurable_right_side_tab_bar_controls`、`render_avatar_button`，用户菜单用 `SavePosition`（`USER_AVATAR_BUTTON_POSITION_ID`）定位的浮层 |
| `app/src/workspace/toast_stack.rs` | `ToastStack::add_ephemeral_toast` |

## 方案

### 总览

```mermaid
sequenceDiagram
    participant A as Agent（主机）
    participant S as ferry-remote send
    participant D as daemon
    participant C as 客户端（在 Ferry 里）
    participant F as outbox-fetch（主机，单独的 ssh）
    participant I as Ferry 的 Inbox 模型
    A->>S: send report.pdf
    S->>D: Receivers{session}
    D-->>S: 连着的能接收的设备
    S->>S: 放进 ~/.ferry-remote/outbox/<id>/（data + item.json）
    S->>D: OutboxChanged{devices}
    D-->>C: OutboxChanged（SSH 流）/ outbox 计数（UDP）
    C->>F: ssh … outbox-fetch
    F-->>C: 给这台设备的项，然后是数据
    C->>C: 校验，存进 ~/.ferry/inbox/<主机>/<会话>/，追加 index.jsonl
    C->>F: GOT <id> → 主机记下已收到
    I->>I: 轮询 index.jsonl，角标 + 提示
```

daemon 只负责“敲门”：告诉连着的目标客户端有东西在等。文件不经过 daemon，也不走会话的通道，而是像剪贴板文件一样另开一条
SSH 连接传（约定 16）。

### 主机上的存储（`crates/ferry_remote/src/outbox.rs`，新增）

```
~/.ferry-remote/outbox/
  <id>/                 id：16 位随机十六进制
    item.json           Item（见下）
    data                内容（文件夹时是 tar 包）
    got-<设备>          空文件：<设备> 已收到
  .<id>.part/           send 正在排队；不会被取走
```

```rust
struct Item {
    version: u32,          // 1
    id: String,
    name: String,          // 已改成能用的名字（约定 4）
    size: u64,
    sha256: String,        // 十六进制
    note: Option<String>,  // 最多 500 个字符
    session: Option<String>,
    created_unix: u64,
    directory: bool,       // data 是文件夹的 tar 包
    targets: Vec<String>,  // 设备 id
}
```

- `send` 一边算哈希一边把文件复制（或用 `tar` crate 打包，`follow_symlinks(false)`）到 `.<id>.part/data`，写 `item.json`，
  再把 `.<id>.part` 改名为 `<id>`：一项要么完整出现，要么不出现（约定 2）。
- 限额（约定 6）：`MAX_ITEM_BYTES = 20 MiB`，`MAX_QUEUE_BYTES = 50 MiB`（等待中各项 `data` 的总和）。所有路径都先放好、检查
  完，才把任何一项改名就位；任何一个被拒，就删掉全部暂存。文件夹打包进暂存目录，包超过上限就停下并拒绝。
- `usable_name(name)`（约定 4）：符合 `clipboard::is_valid_name` 的名字原样保留，其余修正。
- 设备 id 只有符合 `[A-Za-z0-9_-]{1,64}` 才用在文件名里；不符合的设备不能接收。
- 清理（`outbox::prune`），由 `send`、`outbox`、`outbox-fetch` 和 daemon 的空闲循环调用：删掉所有目标都有 `got-*` 标记的
  项、超过 7 天的项（约定 14）、超过一小时的 `.part` 目录。删除时的竞争无害（忽略错误）。
- 几个 `send` 同时进行时可能稍微超出队列上限；可以接受。

### 选择目标

- `ClientIdentity` 增加 `inbox: bool`（`#[serde(default)]`）：客户端在 Ferry 里运行、且设了 `FERRY_INBOX_DIR` 和
  `FERRY_DEVICE_ID` 时为真。`Visitor` 增加 `inbox: bool` 和 `sessions: Vec<(String, u64)>`（最近连过的 20 个会话及时间）；
  `visitors::record` 增加会话名参数。
- daemon 套接字上的新请求（和 `List` 一样，每个连接一个）：
  - `Request::Receivers { session: Option<String> }` → `ServerMessage::Receivers(Vec<String>)`：同意了 `inbox` 并连着该会话
    （`None` 时为任意会话）的订阅者的设备 id；UDP 订阅者只算 30 秒内有消息的（和 daemon 判断客户端是否连着的标准一致）。
  - `Request::OutboxChanged { devices: Vec<String> }` → 给这些订阅者发 `Wake::Outbox`；用 `Receivers` 回答被唤醒的设备。
- `send` 用纯函数 `outbox::choose_targets(visitors, attached, session, to)` 决定目标（约定 10–13）：有 `--to` 就在能接收的
  访客里匹配；否则用 `attached`；否则用 `sessions` 里这个会话时间最新的访客；否则用最近出现的能接收的访客；否则报错。
- `send` 不启动 daemon。daemon 没在运行（没有会话），或者是遇到不认识的请求就断开连接的老 daemon 时，`attached` 为空、
  不唤醒任何人；这一项在下次连上时取走。

### 敲门（协议）

- 新特性 `feature::INBOX = "inbox"`。客户端有收件箱文件夹和设备 id 时才请求；daemon 总是同意。同意后订阅者记下客户端的
  设备 id（`Subscriber::receiver`）。
- `Wake::Outbox` 只发给 `receiver` 在 `OutboxChanged` 设备列表里的订阅者。
- SSH 流：`StreamSender::handle` 写一条 `ServerMessage::OutboxChanged`（kind 112，空负载）。
- UDP：通道维护 `outbox_generation: u64`，`Wake::Outbox` 时加一。通道同意了 `inbox` 时，每个服务端包都带上它（服务端标志
  `HAS_OUTBOX = 1 << 5`，退出字段之后一个 varint），加一后即使没有输出也很快发一个包。丢包不会丢掉敲门：客户端看到计数变大
  就行动。没有这个特性时，线上的字节完全不变。
- 客户端取件的时机：同意了 `inbox` 的连接刚建立时；收到 `OutboxChanged` 或计数变大时；取件失败后，连着期间 30 秒后再试，
  每次翻倍，最长 5 分钟（约定 16）。取件不重叠（和剪贴板一样用 `running`/`again`）。

### 取件（主机上的 `ferry-remote outbox-fetch`）

在 SSH 连接的 stdin/stdout 上的行协议；元数据行用 JSON，名字和说明可以包含任何字符。

```
C: HELLO {"device":"<id>"}
H: ITEM {Item}            （零或多行：目标包含这台设备、且没有它的 got- 标记的等待项）
H: END
C: GET <id>
H: DATA <size>\n<bytes>
C: GOT <id>               （保存并校验之后）
H: OK
   … 重复 GET/GOT …
C: BYE
```

客户端（`Transport::fetch_outbox`，和 `sync_clipboard` 一样在命令行的 SSH 传输里实现；iPhone 的传输保持默认的报错）用
`-T -o BatchMode=yes -o ConnectTimeout=15` 运行 `worker_command(worker, ["outbox-fetch"])`。

### 保存（`crates/ferry_remote/src/inbox.rs`，新增；客户端使用）

- `FERRY_INBOX_DIR` 指定收件箱文件夹。主机一级用 `SshTarget::destination`，改成能当一级路径的名字；会话一级用这一项的会话，
  或 `(no session)`（会话名不能含括号，所以不会撞名）。
- 数据边写进 `<收件箱>/.partial-<id>` 边算哈希；大小或 SHA-256 对不上就删掉，这次取件算失败（约定 17）。否则改名为
  `<收件箱>/<主机>/<会话>/` 下第一个空闲的 `名字`、`名字 (1).扩展名`……（约定 19），Unix 上权限为 `0644`（约定 20）。
- 然后在 `<收件箱>/index.jsonl` 追加一行（`O_APPEND`，一次 `write`）：
  `{"id","path","name","size","host","session","note","sent_unix","received_unix"}`，`path` 是用 `/` 的相对路径。
- 保存前，客户端先看 `index.jsonl` 里是否已有这个 id（上次的 `GOT` 丢了）；有的话不再保存、直接发 `GOT`，所以一项永远不会
  被存两次。

### Ferry（`app/src/inbox/`，新增）

- `FERRY_INBOX_DIR` 和 `FERRY_CLIPBOARD_DIR` 一起设给 Ferry 的终端（Unix 和 Windows 的环境变量代码），指向
  `<数据目录>/inbox`。
- 单例模型 `Inbox`：启动时读 `index.jsonl`，之后每 2 秒检查一次长度或修改时间，变了就重读；只保留文件还在的项，按新到旧
  排列（约定 22）。`seen_unix` 存在 `<收件箱>/.seen`；未读 = `received_unix > seen_unix` 的项（约定 21）。发出
  `InboxEvent::Changed`，以及首次读取之后新出现的项的 `InboxEvent::Arrived(entries)`。方法：`mark_all_read`、
  `delete(id)`（删除文件）、`open(id)`、`reveal(id)`、`open_folder()`。
- 标题栏：在 `add_configurable_right_side_tab_bar_controls` 里紧挨头像之前画一个收件箱图标按钮，带未读角标，位置保存为
  `workspace:inbox_button`；`WorkspaceAction::ToggleInbox` 在按钮下方打开 `InboxView` 浮层（和用户菜单一样），并调用
  `mark_all_read`。按 Escape 或失去焦点时关闭。
- `InboxView` 每行：名字、大小、`主机 / 会话`、相对时间、说明；悬停时显示打开 / 在文件夹中显示 / 删除按钮；顶部有“打开
  文件夹”按钮；空状态显示 `ferry-remote send` 命令。文字都经过 `i18n::tr` 并有中文翻译（约定 24）。
- 收到 `Arrived` 时，当前活动窗口（没有时为最后使用的窗口）的工作区添加一条临时提示，写明文件名（或数量）和 `主机 / 会话`，点击时派发
  `ToggleInbox`（约定 23）。

### 命令行

`main.rs` 在 `cli::run` 和用法说明里加入 `send`、`devices`、`outbox` 和 `outbox-fetch`（主机端）。`send` 从
`FERRY_REMOTE_SESSION` 读会话。退出码：0 已排队/已送达，1 错误，2 用法错误，3 `--wait` 超时。

agent 常把命令放在沙箱里运行，沙箱不让写项目以外的地方、也不让连本机的服务（Codex 默认如此）。这时 `send` 写不了 outbox，
`devices` 问不了 daemon。两者都以 1 退出，并说明可能是沙箱所致、应在沙箱外运行这条命令（`outbox::SANDBOX_HINT`）：错误里
不提这一点，agent 只能猜；`devices` 只凭 `clients.json` 回答的话，会把每台设备都显示成没连着。在会话里 daemon 一定在运行，
所以连不上就算被挡住了，除非它能回答 `Info` 却回答不了 `Receivers`（老 daemon）。

### 找到命令（约定 27）

`pty.rs` / `pty_windows.rs` 启动会话的 shell 时，`PATH` 设为 worker 所在目录（取自 `current_exe`）加上 daemon 自己的
`PATH`，`FERRY_REMOTE_BIN` 设为 worker 的路径（`outbox::session_path`、`outbox::worker_bin`）。

### 版本

worker 版本 0.6.0（新命令和新特性）。Ferry 自带 worker，所以客户端和装到主机上的 worker 一起升级；新老混搭时照常工作，只是
没有这个功能（约定 25）。

## 测试与验证

| 约定 | 验证方式 |
|---|---|
| 1、8 | `fr::outbox::tests`（输出行）；端到端：Ferry 连着 / 没连着时发送，`--wait` 的退出码 |
| 2 | 端到端：`send` 之后改原文件，比对收到的 SHA-256 |
| 3 | `fr::outbox::tests::a_directory_is_archived_without_following_links` |
| 4、5 | `fr::outbox::tests::names_are_made_usable`、`notes_are_cut` |
| 6 | `fr::outbox::tests::too_large_items_are_refused`、`the_queue_limit_refuses_all_or_nothing`、`a_blocked_outbox_mentions_sandboxes`；真机：在 Codex 默认沙箱里运行 `send` 和 `devices` |
| 7 | 端到端：在会话外用 `ssh host ferry-remote send …` 发送 |
| 9–13 | `fr::outbox::tests::choose_targets_*`、`fr::visitors::tests`（inbox 标记、会话）；两个客户端的端到端；真机：一台 Mac 和一台 Linux 同时连着第三台主机上的同一个会话，`send` 一次两台都收到，`--to` 只有指定的那台收到 |
| 14 | `fr::outbox::tests::prune_removes_received_and_expired_items` |
| 15 | `fr::protocol::tests`、`fr::datagram::tests`（outbox 计数的编解码）；SSH 和 UDP 下的端到端 |
| 16 | 端到端：取件中途切断连接（弱网工具），检查重试、没有半截文件 |
| 17 | `fr::inbox::tests::a_mismatched_file_is_not_kept` |
| 18 | 端到端：`ferry-remote outbox --json` |
| 19、20 | `fr::inbox::tests::names_do_not_overwrite`、`saved_files_are_not_executable`、`an_item_is_saved_once` |
| 21、22 | `warp::inbox::tests`（索引解析、未读、文件缺失）；无头界面截图（空、有未读、列表），中英文各一 |
| 23 | 无头界面：收到一项后出现提示 |
| 24 | 无头界面中英文截图 |
| 25 | 端到端：新 Ferry 配老 worker，老 daemon 配新 worker |
| 26 | 真机。Windows 当主机：在会话的 PowerShell 里和普通 `ssh` 命令里 `send`，发文件夹，没有设备连着时排队。Windows 当接收方：控制台里的 Windows 客户端，以及 Windows 桌面上的 Ferry 窗口（提示、角标、列表、打开、在文件夹中显示、删除、Ferry 没运行期间发来的文件），文件名和说明用中文 |
| 27 | 端到端：在会话里不带路径输入 `ferry-remote send` |
| agent 使用 | 真机：在远程会话里用大白话让 Codex 发一个文件。默认沙箱里它如实报告没发出去以及原因；不带沙箱时它通过 `FERRY_REMOTE_BIN` 找到命令、发送、查看 `outbox` 并报告已送达；连着两台设备时它先问发给哪台，说明之后用 `--to`。没有用 Claude Code 跑（测试主机上它的登录过期了） |

## 风险与后续

- `index.jsonl` 只增不减（每项约 200 字节）；真有影响时再做压缩。
- 每次连接都要密码的主机取不了件（BatchMode），和剪贴板一样；这一项一直等着，`outbox` 显示未送达。
- worker 升级后仍在运行的老 daemon 回答不了 `Receivers`；这时发给最近的设备，它下次连上时收到。daemon 空闲时会重启。
- agent 的沙箱（Codex 的默认沙箱）会挡住发送：agent 得在沙箱外运行这条命令，交互式的 agent 会请用户批准。要走沙箱放行的
  通道，就只剩终端输出，而 agent 的工具会把它截走（见“现状”）。
- 在 Windows 上，Ferry 被强行结束（不是正常退出）时，各标签页里的 `ferry-remote` 客户端会留下来，只是没有终端了（不像
  Unix 上会被挂断）。主机因此认为设备还连着，`send` 也这么说，但要等 Ferry 再次连上才会取件；这期间文件一直排着。
- 以后可能做：经过账号送到从不连主机的设备；解开 `.tar` 项；限额做成设置。
