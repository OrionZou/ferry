# Linux packages for Ferry

Ferry is this fork's build of Warp's OSS channel (binary and command `ferry`,
app id `dev.ferry.Ferry`, URL scheme `ferry://`), shipped as a `.deb` and an
AppImage for x86_64. The packages are called `ferry` so they can't be mistaken for, or collide with, Warp's
official `warp-terminal*` packages.

## Building

One command, from the repository root:

```sh
script/linux/build_slim_packages
```

It builds the release binary (`release-lto` profile, ThinLTO, features
`release_bundle,gui`), runs `script/linux/bundle --channel oss --packages
deb,appimage`, and copies the results to `target/packages/`:

- `ferry_<version>_amd64.deb`
- `ferry-<version>-x86_64.AppImage`
- `SHA256SUMS-<version>`

`--skip-build` repackages an existing `target/release-lto/ferry`.

Useful environment variables:

| Variable | Default | Purpose |
| --- | --- | --- |
| `CARGO_BUILD_JOBS` | `3` | rustc parallelism; lower it if rustc is OOM-killed |
| `PROTOC` | `~/.local/protoc/bin/protoc` if present | protobuf compiler |
| `PACKAGE_VERSION` | `0.1.0+<commit count>.g<git sha>` (`.dirty` if the tree has changes) | package version; the commit count makes newer builds sort higher, so `apt` upgrades instead of refusing a "downgrade" |
| `PACKAGE_MAINTAINER` | git `user.name <user.email>` | Debian `Maintainer:` |
| `PACKAGE_HOMEPAGE` | unset (field omitted) | Debian `Homepage:` |

The version is never a Warp release tag, and no tag is compiled into the
binary (`GIT_RELEASE_TAG` stays unset), so the app behaves as an untagged build.

### Build prerequisites

- Rust toolchain from `rust-toolchain.toml`, `protoc`, and the usual build
  dependencies (`script/linux/install_build_deps`).
- `fakeroot`, `dpkg-deb` and `dpkg-shlibdeps` (packages `fakeroot`, `dpkg-dev`).
- `cargo-about` 0.8.x for the third-party license file
  (`cargo install --locked cargo-about@0.8.4`, or the release binary from
  GitHub, verified against its `.sha256`).
- `linuxdeploy` (`script/linux/install_linuxdeploy`, installs into `~/.local/bin`).
- `appimagetool` and the static AppImage runtime
  (`script/linux/install_appimagetool`, pinned versions, SHA-256 verified,
  installs into `~/.local`). Without them the AppImage is produced by
  linuxdeploy's own plugin, whose runtime needs `libfuse2` on the target machine.

No root access is needed. The tool AppImages are run with
`APPIMAGE_EXTRACT_AND_RUN=1`, so FUSE is not needed on the build machine either.

## What the packages contain

`.deb` (`ferry`):

- `/opt/ferry/ferry` – the stripped release binary
- `/opt/ferry/resources/` – `THIRD_PARTY_LICENSES.txt`, `settings_schema.json`
- `/usr/bin/ferry` – symlink to the binary (shipped as package content, so
  dpkg removes it with the package)
- `/usr/share/applications/dev.ferry.Ferry.desktop` – `Exec=ferry %U`,
  `MimeType=x-scheme-handler/ferry;`
- `/usr/share/icons/hicolor/{16,32,48,64,128,256,512}x…/apps/dev.ferry.Ferry.png`
- `/usr/share/doc/ferry/copyright` – AGPL-3.0 and MIT license texts

`postinst`/`postrm` only refresh the desktop database and the hicolor icon cache.

`Depends:` combines what `dpkg-shlibdeps` reports for the binary (libc6,
libgcc-s1, liblzma5, zlib1g) with the libraries the app `dlopen`s at runtime
(EGL, fontconfig, Wayland, X11/XCB, Xcursor, Xi, xkbcommon). `libvulkan1` and
Mesa drivers are recommended: wgpu uses Vulkan when available and falls back
to GL/EGL. `gnome-keyring` or KWallet is suggested for storing credentials in
the Secret Service. Without one (or if it doesn't answer within 5 seconds at
startup), credentials go to a fallback file in the app's state directory
(`~/.local/state/ferry/`), which is only obfuscated with a key built into
the binary, not securely encrypted.

The AppImage contains the same `/opt/ferry` tree, the desktop file and
icons, plus `liblzma.so.5`. It uses the static type2 runtime, so it runs on
Ubuntu 24.04 without `libfuse2`; where FUSE isn't usable at all, run it with
`--appimage-extract-and-run`. Desktop integration (menu entry, `ferry://`
handler) is left to tools such as AppImageLauncher or Gear Lever.

## What was removed compared to Warp's official packages

- **No apt/yum/zypper repository and no signing key.** Warp's `postinst` added
  `releases.warp.dev` as an apt source and installed Warp's package-signing key;
  `postrm --purge` removed them. Both are gone: installing or removing
  `ferry` never touches `/etc/apt`. The RPM spec no longer installs a repo
  or key either, and `bundle_rpm` no longer imports or signs with Warp's key.
- **No crash reporting:** the OSS channel is built without the
  `crash_reporting` feature (no Sentry SDK, no DSN).
- **No auto-update:** the `autoupdate` feature is not enabled, the binary has
  no update config, and the AppImage carries no update information.
- **No telemetry:** the OSS channel has no telemetry config, so telemetry is
  off regardless of settings.
- **No AI features** (removed from the source tree of this fork).
- Package name, maintainer and description no longer claim to be Warp's
  official package.

## RPM and Arch packages

`script/linux/bundle --packages rpm` / `arch` still exist but are untested in
this fork. They have not been updated for the Ferry name: they would produce
`warp-terminalferry` packages under `/opt/warpdotdev/`, with no
repository/key setup. The Arch
package still takes its version only from `--release-tag`.

## ferry-ssh-worker for remote hosts

Ferry installs `ferry-ssh-worker` on remote hosts that have none, choosing the binary for the
host's platform. `script/build_ferry_ssh_worker_binaries OUT_DIR` builds every platform the
current machine can build: static (musl) Linux binaries for x86_64 and aarch64 anywhere, and
the macOS ones only on macOS. The Linux bundle builds what it can and ships the rest of
`target/.../ferry-ssh-worker-binaries/` in `/opt/ferry/ferry-ssh-worker-binaries/`; to
include the macOS workers, build them on a Mac and pass their directory as
`FERRY_SSH_WORKER_EXTRA_BINARIES` (laid out as `<platform>/ferry-ssh-worker`, with platform
`darwin-arm64` or `darwin-x86_64`). The macOS bundle builds all four itself.
