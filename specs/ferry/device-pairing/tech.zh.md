# 设备配对 —— 技术规格

英文版（以英文版为准）：[tech.md](tech.md)

本文是补写的，描述已合入的实现。约定编号指 [product.zh.md](product.zh.md)。

## 现状

| 位置 | 内容 |
|---|---|
| `crates/remote_hosts/src/pairing.rs` | 平台无关的逻辑：`PairingRequest`、`key_body`、`install_key`、`remove_key`、`fingerprint`、`host_key_fingerprints` |
| `app/src/remote_hosts/pairing.rs` | 电脑端单例模型 `DevicePairings`：轮询、回答、解除 |
| `app/src/workspace/pairing_dialog.rs` | 应用内对话框 `PairingDialog` |
| `app/src/workspace/view.rs` | `build_pairing_dialog`：订阅 `DevicePairingsEvent`，发系统通知、聚焦对话框；渲染时有 `pending()` 就叠加对话框 |
| `app/src/lib.rs` | 启动时 `add_singleton_model(DevicePairings::new)` |
| `crates/session_relay/src/backend.rs` | `Backend::device_pairings`（查询）、`Backend::update_device_pairing`（PATCH）、`checked_uuid` |
| `ios/Ferry/Sources/Model/Supabase.swift` | `requestPairing`、`pairingState`、`cancelPairing`、`requestUnpair` |
| `ios/Ferry/Sources/Model/AppModel.swift` | `requestPairing`（生成确认码）、`pairingApproved`、`unpair`、`installKey(on:password:)`、`connect`、`trustNewHostKey` |
| `ios/Ferry/Sources/Model/Hosts.swift` | `HostStore`：每台主机的可信指纹、配对记录、`pairedTargets` |
| `ios/Ferry/Sources/Views/PairingView.swift` | `PairingView`（配对页）、`PasswordPairingView`（密码页） |
| `ios/Ferry/Sources/Views/SessionsView.swift` | 认证失败时弹配对/密码页；“主机密钥变了”失败页；解除配对菜单 |
| `ios/FerryCore/src/ssh.rs` | `HostKeyCheck`（握手时校验指纹）、`SshLink::install_key_with_password` |
| 后端仓库 `supabase/migrations/*_device_pairings.sql` | 表、RLS、触发器（不在本仓库） |

## 方案

### 数据模型：`device_pairings` 表

一行就是一个配对请求，也是这次配对此后的记录（解除时还用它）。

| 列 | 谁写 | 说明 |
|---|---|---|
| `id` | 服务器 | uuid，也是 `authorized_keys` 注释里的 `ferry-pairing:<id>` |
| `user_id` | 服务器（默认当前用户） | 行属于哪个账号 |
| `target_device_id` | 手机 | 目标电脑在 `devices` 表里的 id，等于电脑数据目录里 `device_id` 文件的内容 |
| `requester_name` | 手机 | 显示给电脑端用户的名字（“iPhone (<手机名>)”），1–100 字符 |
| `requester_kind` | 服务器默认 | 目前只允许 `ios`，客户端不读 |
| `public_key` | 手机 | OpenSSH 公钥行，类型限五种，长度 20–2000 |
| `code` | 手机 | `^[0-9]{4}$` |
| `status` | 双方 | `pending` / `approved` / `denied` / `revoke_requested` / `revoked` |
| `username` | 电脑 | 批准时回写的本机登录名（`device::local_username`：`USER`/`LOGNAME`/`USERNAME`） |
| `host_keys` | 电脑 | 批准时回写的 SHA256 指纹数组，最多 8 个 |
| `created_at` / `expires_at` | 服务器 | 插入时触发器强制设为 `now()` / `now() + 10 分钟` |
| `decided_at` | 服务器 | 状态变化时触发器写入 |

状态流转（实际由 RLS 允许本账号做任意更新，流转靠客户端遵守）：

```mermaid
stateDiagram-v2
    [*] --> pending: 手机 POST
    pending --> [*]: 手机取消（DELETE ... status=eq.pending）
    pending --> approved: 电脑“允许”且写入成功
    pending --> denied: 电脑“拒绝”或写入失败
    approved --> revoke_requested: 手机“解除配对”
    revoke_requested --> revoked: 电脑删掉对应行
```

后端约束（来自迁移，客户端依赖它们，约定 4、5、6）：RLS 只允许本账号 select/insert/update/delete 自己的行，插入时 `status` 必须是 `pending`；
`before insert or update` 触发器在更新时把 `id`、`user_id`、`target_device_id`、`requester_name`、`requester_kind`、`public_key`、`code`、
`created_at`、`expires_at` 还原成旧值，在插入时重设时间并限制每账号 50 个 `pending`。过期不由数据库改状态，由读取方按 `expires_at` 过滤。

### 电脑端：轮询与对话框

`DevicePairings`（`SingletonEntity`）持有 `device_id`（`load_or_create_device_id`）、家目录、当前显示的 `pending`、本次运行已显示过的 `seen: HashSet<id>`、`polling` 标志。

- `schedule_poll`：启动后 15 秒第一次，之后每 `POLL_INTERVAL`（6 秒）调用 `poll`。上一次请求未返回时跳过（`polling`）。
- `poll`：`relay_access(ctx)` 为 `None`（未登录或不是 Supabase 凭据）时什么也不做（约定 11、27）。否则调
  `Backend::device_pairings(device_id, ["pending", "revoke_requested"], now)`：
  `GET /rest/v1/device_pairings?select=id,requester_name,public_key,code,status,expires_at&target_device_id=eq.<id>&status=in.(...)&order=created_at.asc&limit=20`，
  再在客户端去掉 `expires_at <= now` 的 `pending` 行（约定 4）。`device_id` 先经 `checked_uuid` 校验，防止拼进查询串。
- `on_requests`：
  1. 每个 `revoke_requested` 行调 `revoke`（约定 26）。
  2. 当前显示的请求不再以 `pending` 出现在结果里 → 清空并发 `Answered`（约定 14）。
  3. 没有显示中的请求时，取第一个不在 `seen` 里的 `pending`，放进 `seen`，发 `Requested`（约定 13、15）。
- `answer(allow)`：取走 `pending` 并发 `Answered`；允许时 `pairing::install_key`，成功回写
  `{status: approved, username, host_keys: host_key_fingerprints()}`，失败回写 `{status: denied}` 并 `log::warn`（约定 16、17）。
- `revoke(id)`：`pairing::remove_key`，出错就返回（保持 `revoke_requested`，下次轮询重试）；否则回写 `{status: revoked}`。
- `send_update`：`PATCH /rest/v1/device_pairings?id=eq.<id>`；失败只记日志，不重试。

`Workspace::build_pairing_dialog` 订阅模型：`Requested` 时发 `UserNotification`（标题“{name} wants to connect to this computer”，正文“Code: {code}”，失败只记 info 日志）
并聚焦对话框。`Workspace` 的 render 在 `pending().is_some()` 时把 `PairingDialog` 作为居中覆盖层叠上；对话框直接从单例读请求，
所以每个窗口显示的是同一个请求（约定 18）。对话框只有“允许 / 拒绝”，按钮分发 `PairingDialogAction::Answer(bool)`；
`MouseStateHandle` 在 `PairingDialog::new` 里创建一次。文字都走 `i18n::tr`。

### authorized_keys 的编辑（`crates/remote_hosts/src/pairing.rs`）

- `key_body(public_key)`：取前两个空白分隔的词，第一个必须是五种类型之一、第二个必须能 base64 解码且非空，返回“类型 数据”。
  带选项的行（第一个词不是类型）返回 `None`，所以不会把 `command=`、`from=` 之类的选项写进去（约定 19）。
- `install_key(home, id, public_key)`：`line_for` 生成 `"<类型> <数据> ferry-pairing:<id>"`；`create_dir_all(~/.ssh)` 并设 700；
  读现有文件（不存在当空）；任何一行包含 `key_body` 就直接返回 `Ok`（约定 20）；否则必要时补换行，追加新行，`write_keys`。
- `remove_key(home, id)`：去掉“按空白切分后有一个词恰好等于 `ferry-pairing:<id>`”的行（精确匹配，`ferry-pairing:12` 不会误删 `ferry-pairing:123`），
  其他行原样按顺序拼回；没有删掉任何行时返回 `Ok(false)` 且不写文件（约定 21、26）。
- `write_keys`：写 `authorized_keys.ferry-tmp`，设 600，`rename` 覆盖（约定 22）。`set_mode` 在非 Unix 上是空操作。

### 指纹收集

`fingerprint(line)` 对公钥行第二个词 base64 解码后做 SHA-256，输出 `SHA256:<无填充 base64>`，与 `ssh-keygen -l` 和 russh 的
`key.fingerprint(HashAlg::Sha256)` 一致。`host_key_fingerprints()` 读 `/etc/ssh/ssh_host_*_key.pub`，排序、去重、最多 8 个（与表约束一致）。
目录不存在或读不到（例如 Windows）时返回空列表，手机就退回“首次信任”（约定 23）。

### iOS 端

- **发起**：`SessionsView.load` 连接失败且错误是 `AuthFailed` 时，本次进入只自动弹一次：目标是账号设备（`target.source == .device` 且
  `model.device(for:)` 找得到）弹 `PairingView`，否则弹 `PasswordPairingView`（约定 7、28）。
- **请求**：`AppModel.requestPairing` 用 `String(format: "%04d", Int.random(in: 0...9999))` 生成码，`Supabase.requestPairing` 以
  `POST device_pairings?select=id` 插入并取回 id（约定 1、3）。
- **等待**：`PairingView.run` 每 2 秒 `GET device_pairings?select=status,username,host_keys&id=eq.<id>`，本地 10 分钟截止；
  `approved` → `AppModel.pairingApproved`：非空 `host_keys` 覆盖 `HostStore.setHostKeys`，保存 `Pairing { id, username }`，标记已配对，丢弃旧连接；
  `denied` → 失败页（约定 8、10、23）。取消时 `DELETE device_pairings?id=eq.<id>&status=eq.pending`（约定 9）；等待中 `interactiveDismissDisabled`。
- **主机密钥校验**：`HostConfig.expected_host_keys` 来自 `HostStore.hostKeys`（新键 `hostKeyLists`，兼容旧的单个 `hostKeys`）。
  `HostKeyCheck::check_server_key` 在列表为空或包含该指纹时接受，并记下看到的指纹；握手失败且看到的指纹不在列表里时报
  `HOST_KEY_CHANGED`，映射成 `FerryError::HostKeyChanged`。证书形式的主机密钥直接拒绝。`connect` 成功且列表为空时记住看到的指纹；
  `trustNewHostKey` 清空列表（约定 24）。
- **解除**：`AppModel.unpair` 有配对记录时 `PATCH ... {status: revoke_requested}`（错误忽略），然后清本地记录（约定 25）。
- **密码方式**：`AppModel.installKey(on:password:)` 依次尝试主机地址；`FerryHost::install_key_with_password` → `SshLink::install_key_with_password`：
  先 `handshake`（含主机密钥校验），再 `authenticate_password`，失败报 `PASSWORD_REJECTED`；成功后在一个 exec 通道里跑
  `umask 077; mkdir -p ~/.ssh && touch ~/.ssh/authorized_keys && (grep -qF <类型 数据> ... || printf '%s\n' <整行> >> ...) && chmod 700 ~/.ssh && chmod 600 ...`，
  参数经 `remote::quote`。密码只作为函数参数传入，Swift 侧成功后清空 `@State`，不写 Keychain 或 UserDefaults（约定 29、30）。
- **重新生成密钥**：`makeKey` 调 `HostStore.forgetPairings`，清 `pairedTargets` 和 `pairings`，不发解除请求（约定 32）。

### 安全考虑

- **谁能写请求**：只有登录了同一账号的客户端（RLS：`user_id = auth.uid()`）。别的账号既看不到也写不进本账号的请求，所以电脑只会看到本账号设备发出的请求。
- **什么挡住陌生人的公钥**：(1) 账号隔离——陌生人需要先拿到本账号的登录凭据；(2) 电脑前的人必须点“允许”，电脑不会自动放行；
  (3) 确认码让用户确认弹窗里的请求就是自己手里这台手机发的，而不是同时到来的另一个请求。确认码存在账号可读的表里，
  拿到账号凭据的攻击者也能看到它，所以它防的是“误点了别人的请求”，不防“攻击者在用户眼前伪造同一个码”——最终靠用户只在自己刚发起配对时点允许。
- 写入的行不带任何 `authorized_keys` 选项，即使请求里的公钥被篡改，也只能是一把普通公钥；类型和 base64 在客户端和数据库两处校验。
- 电脑在 `remove_key` 里只删带本请求 id 的行，不会因为解除请求删掉用户自己加的密钥。
- 解除不需要电脑端确认：最坏情况是拿到账号凭据的人把手机的访问撤掉，不会扩大访问。
- 手机信任的指纹来自本账号的电脑经由后端回传，后端（或拿到账号凭据的人）可以回写假指纹；这只能让手机连到冒充的主机，
  而冒充主机拿不到手机私钥。指纹为空时退回首次信任。
- 密码方式在主机密钥校验通过后才发送密码；第一次连接（没有记录）是首次信任，存在被中间人截获密码的风险，与普通 `ssh` 首次连接相同。

## 测试与验证

单元测试在 `crates/remote_hosts/src/pairing_tests.rs`（`cargo nextest run -p remote_hosts pairing`）。

| 约定 | 验证方式 |
|---|---|
| 1 | 手动：手动添加的主机认证失败时出现的是密码页而不是配对页；`AppModel.requestPairing` 对非账号设备抛错 |
| 2、5、6 | 后端迁移的约束和触发器；手动：用 REST 改 `public_key`/`code` 后读回不变 |
| 3 | 手动：配对页和电脑弹窗的码一致；代码检查 `%04d` |
| 4 | 手动：发起后不处理，10 分钟后手机提示超时、电脑弹窗消失（`Backend::device_pairings` 的过期过滤，无单元测试） |
| 7、8、10 | 手动（真机或模拟器）：未配对的账号设备进入主机页 → 配对页；电脑点拒绝 → “没有允许”，重试出新码 |
| 9、14 | 手动：等待时点取消，电脑弹窗在下一次检查（≤ 6 秒）消失 |
| 11、27 | 手动：电脑未登录时发起，手机一直等待；登录后 10 分钟内仍会弹出 |
| 12、18 | 手动：电脑弹系统通知和对话框，多窗口同时显示并同时关闭 |
| 13、15 | 手动：连发两个请求，回答第一个后出现第二个；重启 Ferry 后未回答的请求重新弹出 |
| 16 | 手动：拒绝后 `authorized_keys` 未改变 |
| 17 | 手动：允许后手机能连上，表里有 `username` 和 `host_keys`；把 `~/.ssh` 设为不可写再允许 → `denied` |
| 19 | `remote_hosts::pairing::tests::key_body_keeps_type_and_data_only` |
| 20、21 | `remote_hosts::pairing::tests::installs_once_and_removes_by_id` |
| 22 | `remote_hosts::pairing::tests::creates_ssh_dir_and_file`；600 权限在 `installs_once_and_removes_by_id` 里检查（仅 Unix）；700 目录权限手动 |
| 23 | `remote_hosts::pairing::tests::fingerprints_match_ssh_keygen`；手动：配对后对照 `ssh-keygen -lf /etc/ssh/ssh_host_*_key.pub` |
| 24 | 手动：配对后换掉主机密钥（或指向另一台机器），手机显示“主机密钥变了”，点信任后可连 |
| 25、26 | `installs_once_and_removes_by_id`（按 id 删除、只删一行）；手动：手机解除后 ≤ 6 秒那一行消失、状态为 `revoked` |
| 28–30 | `ios/FerryCore` 下 `cargo run --example e2e -- password HOST PORT USER PASSWORD`（错误密码、装两次、再用公钥登录）；手动：密码页 |
| 31 | 手动：手动主机“忘掉访问”后主机上那行仍在 |
| 32 | 手动：设置里重新生成密钥后，主机页重新出现配对/密码页 |

## 风险与后续

- **写入失败报成 `denied`**：用户分不清拒绝和出错。后续可以加 `error` 字段或单独状态。
- **回写失败不重试**：`send_update` 失败只记日志，且请求已进 `seen`，本次运行不会再弹；若是“允许”，公钥已经写进去但手机仍在等，直到超时。
  另外对话框打开时退出登录，`answer` 仍会写入公钥，但因为没有 `relay_access` 回写不出去。
- **过期竞争**：用户在过期后、下一次轮询前点“允许”，数据库不检查 `expires_at`，公钥照写、状态照改，但手机已停止等待，
  手机没有配对记录，之后无法从手机撤销这一行。可以在 PATCH 里加 `expires_at=gt.now` 条件，或在 `answer` 前比对过期时间。
- **幂等跳过导致的孤儿行**：公钥已存在时 `install_key` 不追加，新请求 id 不在文件里；之后用新 id 解除删不掉旧行（例如先用密码方式加过、或旧配对的行还在）。
  可以在已存在时把那一行的注释改成新 id，或记录“这次没有新写入”。
- **多窗口重复通知**：每个 `Workspace` 各自订阅并发送系统通知，开了多个窗口时可能收到多条同样的通知。
- **Windows**：主机密钥不在 `/etc/ssh`，指纹为空，手机退回首次信任；管理员账户的 OpenSSH 读 `administrators_authorized_keys`，配对写入的文件可能不生效；`set_mode` 不设 ACL。
- **撤销覆盖不全**：重新生成密钥、删除 App、手机丢失时不会发出解除请求，旧公钥留在电脑上；电脑端也没有已配对设备列表。后续考虑电脑端列表和撤销入口。
- **解除请求发送失败被忽略**：手机离线时 `requestUnpair` 失败，本地记录已清，电脑上那行不会被删。可以在本地保留待发送的解除请求。
- **`username` 回传后未使用**：手机保存了 `Pairing.username`，但连接用户名仍取设备上报或连接设置里的值。
- **密码方式依赖 POSIX shell**：主机没有 `sh`/`grep`/`chmod`（如 Windows 默认 shell）时失败。
