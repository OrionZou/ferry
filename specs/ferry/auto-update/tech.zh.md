# 自动更新 —— 技术规格

英文版（以英文版为准）：[tech.md](tech.md)

> 补写的规格，对应提交 `0c8759da`（改为从 GitHub 发布更新）、`2fee346f`（检查重试 3 次）、`6b1143b4`（Windows 退出时安装）
> 以及 `script/ferry_release`。约定编号指 [product.zh.md](product.zh.md)。

## 现状

Ferry 沿用上游 Warp 的更新状态机（`app/src/autoupdate/mod.rs`），只替换了“版本从哪来、包叫什么、怎么比较版本”三处，
都以 `Channel::Oss`（Ferry 的渠道）为条件，上游其他渠道的逻辑保留不动。

| 文件 | 作用 |
|---|---|
| `app/src/autoupdate/ferry_releases.rs` | `REPOSITORY`、`fetch_latest_stable`（含重试）、`version_key` / `is_newer`、`assets_url` |
| `app/src/autoupdate/mod.rs` | `AutoupdateState`（轮询、排队、状态机）、`fetch_version`、`download_update`、`apply_update`、`apply_pending_update`、`spawn_child_if_necessary`、`release_assets_directory_url` |
| `app/src/autoupdate/mac.rs` | `dmg_name`、`download_and_extract_binary`、`verify_code_signature`、`apply_update`（交换 `.app`）、`relaunch` |
| `app/src/autoupdate/windows.rs` | `installer_file_name`、`download_update_and_cleanup`、`run_installer`（`relaunch` / `install_on_quit`） |
| `app/src/autoupdate/linux.rs` | `UpdateMethod::detect`、`appimage::download_update_and_cleanup`、`deb::download` / `deb::install_command`、`PackageManager::update_command` |
| `app/src/bin/oss.rs` | Ferry 的 `ChannelConfig`：`autoupdate_config` 的 `releases_base_url` 和 `show_autoupdate_menu_items: true` |
| `crates/warp_features/src/lib.rs` | `RELEASE_FLAGS` 含 `FeatureFlag::Autoupdate`：所有 `release_bundle` 构建都打开更新 |
| `crates/warp_core/src/channel/state.rs` | `ChannelState::app_version()` = 编译期的 `option_env!("GIT_RELEASE_TAG")` |
| `app/src/lib.rs` | 退出钩子：`on_should_terminate_app` 调 `apply_pending_update`，终止时调 `spawn_child_if_necessary` |
| `app/src/root_view.rs` | `start_autoupdate_polling`：引导结束后才调用 `AutoupdateState::start_polling` |

注意：`app/Cargo.toml` 里还有一个上游的 `autoupdate` cargo feature（Sparkle 时代的），Ferry 不用它，
`script/macos/bundle` 和 `script/linux/bundle` 对 OSS 渠道禁止/不启用的是这个 cargo feature，不是运行时的 `FeatureFlag::Autoupdate`。

## 方案

### 检查流程

```mermaid
flowchart TD
  A[start_polling: 引导结束后] --> B[poll_for_update 每 10 分钟入队 Poll]
  W[窗口变为活跃] --> D[入队 DailyCheck]
  M[手动检查] --> E[入队 ManualCheck]
  B & D & E --> Q[request_queue: 同时只执行一个]
  Q --> F[fetch_version: Channel::Oss -> ferry_releases::fetch_latest_stable]
  F -->|3 次都失败| N[NoUpdateAvailable, 静默]
  F --> S[should_update]
  S -->|app_version 为 None / 相同 / 不更新| N
  S -->|已下载同版本| R[UpdateReady]
  S -->|CanDownload| G[download_update: 各平台]
  G -->|Yes| R
  G -->|NeedsAuthorization| U[UnableToUpdateToNewVersion 横幅]
  G -->|Err| N
```

- **轮询**：`AUTOUPDATE_POLL = 10 min`（`mod.rs`）。`DailyCheck` 只在当天还没有成功的“每日检查”时才执行；对 Ferry 来说
  每日检查和普通检查请求的是同一个接口，区别只在是否执行（约定 2）。
- **排队**：`should_start_update_check` 在 `CheckingForUpdate` / `DownloadingUpdate` / `UpdatedPendingRestart` 时不启动新的检查，
  请求留在队列里，`on_check_complete` 末尾再 `try_execute_request`（约定 4）。
- **取版本**：`fetch_latest_stable` 请求 `https://api.github.com/repos/OrionZou/ferry/releases/latest`，
  `User-Agent: Ferry`，无令牌，单次超时 `FETCH_CHANNEL_VERSIONS_TIMEOUT`（60 秒）；`ATTEMPTS = 3`，`RETRY_DELAY = 5 s`。
  再次确认 `!draft && !prerelease`，去掉 tag 的 `v`，`version_key` 解析不了就报错（约定 5、6、8）。
  HTTP 客户端是 `server_api.http_client()`（reqwest，生产配置不调用 `no_proxy`，因此读取代理环境变量，约定 7）。
- **比较**：`is_current_version_ahead_of_latest_version` 先用 `ferry_releases::is_newer`；两边都是 Ferry 格式时
  按 `(major, minor, patch, commits)` 比较，`+` 后第一个 `.` 之前是提交数，其余（`g<sha>`、`.dirty`）忽略（约定 9、10）。
  任一边不是 Ferry 格式时退回上游的 `ParsedVersion`；也解析不了就得到 `Err`，`should_update` 只在 `Ok(true)` 时拒绝，
  于是会继续更新（约定 11）。字符串完全相同时直接判定“已是最新”。
- **下载**：`download_update` 先检查 `app_version()`，再按平台分派；成功后记录 `downloaded_update`，同版本不再下载（约定 14）。

### 各平台

**macOS**（`mac.rs`）
1. `needs_authorization`：`.app` 和父目录可写且能 `fchown` 才继续，否则 `NeedsAuthorization`（约定 19）。
2. `dmg_name` 对 `Oss` 固定返回 `Ferry-<版本>-arm64.dmg`（不看 CPU），URL 由 `release_assets_directory_url` →
   `ferry_releases::assets_url` 拼出：`https://github.com/OrionZou/ferry/releases/download/v<版本，+ 转义为 %2B>/<文件名>`。
3. `download_dmg` 流式写到 `cache_dir/autoupdate/<update_id>/`，超时 `DMG_TIMEOUT_S = 600`；`hdiutil attach -readonly -autofsck`
   挂载，复制出 `Ferry(<版本>).app`，卸载。
4. `verify_code_signature`：`codesign -v`，非 `Oss` 渠道才追加 Warp 团队 ID 的要求，所以 ad hoc 或自签名都通过（约定 18）。
5. 安装推迟到重启或退出：`finalize_update` → `apply_update_async` → `apply_update` 用 `renamex_np(RENAME_SWAP)` 原子交换
   新旧 `.app`，旧的可执行文件挪到 state 目录（下次启动 `remove_old_executable` 删除），状态变为 `UpdatedPendingRestart`。
   `relaunch` 用一个 `sh` 等当前进程退出后 `open -n` 新的 bundle。
6. “手动更新”按钮：`manually_download_version` 打开 dmg 的下载地址（只有 macOS 实现了）。

**Windows**（`windows.rs`）
1. `installer_file_name`：`Oss` 且 x86_64 时为 `Ferry-<版本>-x64-Setup.exe`，其他架构返回错误（下载失败，静默）。
2. 下载到系统临时目录，文件名固定（`rand_bytes(0)`，后缀含版本）；已存在且非空就复用，不重新下载；超时 600 秒。
3. `run_installer`：`/SP- /SILENT /NOCANCEL /NORESTART /LOG=<日志目录>/warp_update.log /update=1 /NOCLOSEAPPLICATIONS /DIR=<安装目录>`，
   退出时安装（`install_on_quit`）再加 `/norelaunch=1`。安装脚本 `script/windows/windows-installer.iss` 的
   `ShouldLaunchAfterInstall` 读这个参数；`/update=1` 时安装程序自己轮询单实例互斥量等 Ferry 退出（约定 20）。
4. 时机：用户选“更新并重启”→ `RelaunchModel::request_relaunch` → 终止时 `spawn_child_if_necessary` 调 `relaunch`；
   用户直接退出 → `apply_pending_update` 把状态置为 `Updating` → `spawn_child_if_necessary` 看到 `Updating` 调 `install_on_quit`。
5. 下次启动时 `check_and_report_update_errors` 读安装日志（Ferry 不带遥测和 Sentry，实际只改名日志文件）。

**Linux**（`linux.rs`）
- `UpdateMethod::detect`：有 `APPIMAGE` 环境变量 → `AppImage(path)`；否则用 `dpkg-query` 等检测 `ferry` 包 →
  `PackageManager`；都不是 → `Unknown`（`NeedsAuthorization`）。
- AppImage：`ferry-<版本>-<std::env::consts::ARCH>.AppImage`，整个响应读进内存写到临时文件，复制原文件权限，`mv` 覆盖原路径，
  都在下载阶段完成（约定 21）。`apply_update` 返回 `ReadyForRelaunch::Yes`，`relaunch` 直接执行新的 AppImage。
- deb：只处理 `Apt` 且 `target_arch = "x86_64"`，否则 `NeedsAuthorization`。文件 `ferry_<版本>_amd64.deb`，
  下载到 `cache_dir/updates/`（先写 `.part` 再改名，已有完整文件就复用，删掉目录里其他文件），路径存在 `deb::DOWNLOADED`。
  `apply_update` 新开标签页（`Workspace::add_tab_for_assisted_autoupdate`），shell 启动后把
  `sudo apt install -y '<路径>' && warp_finish_update <update_id>` 填入输入框；shell 集成的 `warp_finish_update` 发回
  `FinishUpdate` 事件，`app/src/terminal/view.rs` 核对 update_id 后 `initiate_relaunch_for_update`（约定 22）。
- 退出时：`apply_pending_update` 在 Linux 上什么也不装（AppImage 已替换，deb 需要用户操作）。

### 资产命名契约

| 平台 | 资产文件名 | 谁构建 | 客户端里的位置 |
|---|---|---|---|
| macOS arm64 | `Ferry-<版本>-arm64.dmg` | macOS 构建机：`script/macos/bundle --channel oss --arch aarch64 --local-identity <证书> --release-tag <版本>`，产物 `Ferry.dmg`，collect 阶段改名 | `mac.rs` `dmg_name` |
| Windows x64 | `Ferry-<版本>-x64-Setup.exe` | Windows 构建机：`script/windows/bundle.ps1 -CHANNEL oss -RELEASE_TAG <版本>`，产物 `FerrySetup.exe`，collect 阶段改名 | `windows.rs` `installer_file_name` |
| Linux x86_64 AppImage | `ferry-<版本>-x86_64.AppImage` | 运行发布脚本的 Linux x86_64 主机：`script/linux/build_slim_packages` | `linux.rs` `appimage::download_update_and_cleanup` |
| Linux aarch64 AppImage | `ferry-<版本>-aarch64.AppImage` | aarch64 Linux 构建机：`build_slim_packages --appimage-only` | 同上 |
| Linux x86_64 deb | `ferry_<版本>_amd64.deb` | Linux x86_64 主机：`build_slim_packages`（文件名来自 `dpkg-deb`） | `linux.rs` `deb::download` |
| 校验和 | `SHA256SUMS-<版本>` | `ferry_release` collect 阶段 | 客户端不读；发布页列出 |

发布页 `site/main.js` 按后缀匹配（`-arm64.dmg`、`-x64-Setup.exe`、`_amd64.deb`、`.AppImage`、`SHA256SUMS`），改名时两边一起改。

### 版本写入

- 运行时版本 = 编译期环境变量 `GIT_RELEASE_TAG`（`ChannelState::app_version`），没有就是 `None`，不更新（约定 1）。
- `script/ferry_release` 计算 `VERSION=0.1.0+$(git rev-list --count SHA).g$(git rev-parse --short=8 SHA)`，不带 `v`，
  分别传给：Linux `PACKAGE_VERSION` 和 `GIT_RELEASE_TAG`；aarch64 `PACKAGE_VERSION`（`build_slim_packages` 由它导出
  `GIT_RELEASE_TAG`）；macOS `--release-tag`；Windows `-RELEASE_TAG`（`bundle.ps1` 设 `$env:GIT_RELEASE_TAG`，
  同时作为 Inno Setup 的 `MyAppVersion`；`app/build.rs` 的 `embed_resource_file` 以 `rerun-if-env-changed` 重新生成 exe 版本资源）。
- 单独运行 `build_slim_packages` 时自己算版本，工作区有改动就加 `.dirty`；`script/linux/bundle` 对 oss 渠道在未设置时
  也把 `PACKAGE_VERSION` 导出为 `GIT_RELEASE_TAG`。
- worker 版本独立：`crates/ferry_remote/Cargo.toml` 的 `version`，`ferry_release` 的 workers 阶段检查五个 worker 都报告这个版本。

### 发布流程（`script/ferry_release`）

在 Linux x86_64 主机上运行，通过 SSH 驱动 macOS、Windows、aarch64 Linux 构建机；配置在 `$FERRY_RELEASE_CONFIG`（不进仓库）。
阶段可用 `--from` / `--to` 续跑：

1. `check`：提交已在 GitHub 的 `main` 上；各构建机工作区干净；带 `--release` 时若 `v<版本>` 已发布（非草稿）则拒绝（约定 27）。
2. `sync`：把提交 push 到各构建机的 `main`（`receive.denyCurrentBranch=updateInstead`）并核对 HEAD。
3. `workers`：macOS 上 `script/build_ferry_remote_binaries`（Linux、macOS 的 worker），Windows 上静态 CRT 编 worker；
   核对五个文件都含 `ferry-remote <worker 版本>`。
4. `package`：把全部 worker 发给每台机器（`FERRY_REMOTE_EXTRA_BINARIES`），四个平台并行打包，每个包都带全部 worker（约定 28）。
5. `collect`：按上表的名字收集到 `target/ferry-release/<版本>/assets/`，小于 20 MB 的视为失败，生成 `SHA256SUMS-<版本>`。
6. `release`（需 `--release --notes`）：不存在就 `gh release create --draft`，存在（草稿）就更新说明并 `--clobber` 上传。
   最后打印发布命令 `gh release edit v<版本> --draft=false --latest`，由人确认后执行。

**为什么先草稿**：客户端只看 `releases/latest`，草稿不可见。如果边传边公开，晚上传的平台在这段时间里每 10 分钟下载失败一次
（约定 25），而且一旦公开就会被所有安装拿到，不能“先看看”。草稿让四台机器的产物、说明和校验和全部到齐、人工检查后再一次性生效（约定 26）。
发布后 `release: released` 触发 `.github/workflows/ferry-site.yml`，用 `gh api releases/latest` 生成 `latest.json` 并重新部署发布页（约定 30）。

### 远端 worker 升级

`crates/ferry_remote/src/remote.rs`：探测脚本读出远端 worker 的版本，`worker_outdated = protocol::is_older_version(远端, 本机 ferry-remote 的 CARGO_PKG_VERSION)`；
`can_install` 看本机 `ferry-remote-binaries/<平台>/` 里有没有对应平台的 worker。`ensure_worker` 在缺失或过旧且可安装时上传替换
（POSIX 先写临时文件再 `mv`，Windows 先把旧 exe 改名为 `.old`）。触发点：主机检查 `ferry-remote --list --install`
（`app/src/remote_hosts/mod.rs` 的 `probe`，受设置 `remote_sessions.auto_install_worker` 控制）和连接时的 `prepare_worker`。
首个 SSH 连接的 `bootstrap_command` 只在远端版本与本机**完全相同**时直接进入 proxy，否则走检查 + 安装（约定 28、29）。

## 测试与验证

| 约定 | 验证方式 |
|---|---|
| 1 | `autoupdate::tests::test_should_update`（无版本号时 `UpdateReady::No`）；手动：`cargo run` 的构建不出现更新菜单 |
| 2 | `autoupdate::tests::test_polling_triggered_daily_check`、`test_user_usage_triggered_daily_check`、`test_manually_triggered_daily_check`；手动：日志里每 10 分钟一条 “Checking for update on channel oss” |
| 3 | `autoupdate::tests::test_manually_triggered_daily_check`；手动：设置页点“检查更新” |
| 4 | `autoupdate::tests::test_queueing_behavior`、`test_queue_behavior_sdk_mode`、`test_cli_sdk_mode_prevents_autoupdate_polling` |
| 5、8 | 手动：建一个 prerelease 或草稿，确认已安装的 Ferry 日志里仍是旧的 latest（无单元测试，见后续） |
| 6、7 | 手动：断网或设一个不通的 `HTTPS_PROXY`，日志里出现两次 “trying again” 后放弃、界面无提示；设可用代理后下次检查成功 |
| 9、10 | `autoupdate::ferry_releases::tests::orders_by_the_semantic_version_then_the_commit_count` |
| 11 | 无测试（见未决问题） |
| 12、13 | 手动：装上一个旧版本，等待或手动检查，看设置页状态和标签栏菜单 |
| 14、15 | `autoupdate::tests::test_download_failure_allows_retry`、`test_successful_download_prevents_redownload`、`test_failed_download_preserves_previous_successful_download`、`test_successful_download_after_failure_replaces_preserved_download` |
| 16 | 手动：限速到 50 KB/s，确认 600 秒后失败、下次检查重来 |
| 17 | 手动（macOS/Windows）：有待装更新时注销，确认未安装、重新登录后再次检测到 |
| 18、19 | 手动（macOS）：装旧版 dmg，升级并重启；把 `Ferry.app` 设为只读，确认出现“无法自动更新” |
| 20 | 手动（Windows）：分别走“更新并重启”和“直接退出”，确认后者装完不启动 |
| 21 | 手动（Linux x86_64 / aarch64 各一次）：从 AppImage 运行旧版，下载完成后文件已被替换，重启即新版 |
| 22 | 手动（Ubuntu x86_64）：装旧 deb，确认新标签页预填命令，执行后自动重启 |
| 23 | 手动：直接运行解压出的二进制（无 `APPIMAGE`、未用 dpkg 安装）带版本号的构建，确认横幅 |
| 24 | `autoupdate::ferry_releases::tests::escapes_the_plus_in_asset_urls`；文件名本身无单元测试（见后续） |
| 25 | 手动：本地构建临时把 `REPOSITORY` 改成一个测试仓库，在那里公开一个缺某个平台资产的发布，确认该平台日志里每次检查下载 404、其他平台正常更新，补传后下一次检查成功 |
| 26、27 | 手动：`script/ferry_release --release` 后发布页和客户端都看不到新版本；对已发布的版本再跑 check 阶段应报错 |
| 28 | `ferry_remote` 的 `protocol::tests::versions`；端到端：用 Docker 远程主机先装旧 worker，再用新客户端连接（见 ferry-remote 的 e2e 说明） |
| 29 | `ferry_release` workers 阶段的版本核对；手动：同版本号的新 worker 不会被替换 |
| 30 | 手动：发布后查看 Actions 里 “Ferry site” 运行，`latest.json` 的 tag 为新版本 |

## 风险与后续

- **无完整性校验**：客户端不校验 `SHA256SUMS`；macOS 只要求签名有效（任何 ad hoc 签名都行），Linux/Windows 无签名校验。
  安全性完全依赖 GitHub 账号和 HTTPS。后续：下载 `SHA256SUMS-<版本>` 并核对，或用发布密钥签名。
- **Windows 复用临时文件**：已存在的非空安装程序直接复用，不校验大小或哈希；写入中途被打断会留下截断的文件，之后每次都用它安装失败。
- **整体超时**：600 秒限制的是整个下载，且 AppImage、deb、Windows 安装包都整个读进内存；慢网络下永远失败。后续：流式写盘 + 无进展超时 + 续传。
- **macOS 不检查 HTTP 状态**：`download_dmg` 没有 `error_for_status`，404 时把错误页写成 dmg，靠挂载失败报错；日志不直观。
- **Intel Mac**：`dmg_name` 对 Ferry 总是取 arm64 包；若有人在 Intel Mac 上运行带版本号的构建，会装上无法运行的 arm64 包。
- **未识别版本会更新**（约定 11）、**“手动更新”在 Linux/Windows 无动作且帮助链接指向 Warp 文档**（约定 23）：见 product.md 未决问题。
- **同提交数不同提交**：比较不看 sha，两个不同分支上提交数相同的构建被视为同一版本；发布只从 `main` 出，问题不大。
- **测试缺口**：`fetch_latest_stable` 的重试与草稿/prerelease 拒绝、各平台资产文件名（`dmg_name`、`installer_file_name`、
  AppImage/deb 名字）都没有单元测试；`test_should_update` 只用了上游格式的版本号。后续把文件名拼接抽成纯函数并加 Ferry 版本号的用例。
- **发布依赖四台机器在线**：任一构建机不可用就出不了完整发布；`--platforms` 可以先出部分平台的草稿，但不应在缺平台时公开。
