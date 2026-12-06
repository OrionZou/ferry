---
name: ferry-release
description: Cut a Ferry release - version and worker bump rules, release notes, building every platform with script/ferry_release, the draft GitHub release and publishing it. Use when asked to release, publish, ship a new version of Ferry or rebuild one platform's package.
---

# Releasing Ferry

Ferry updates itself from the latest **published, non-prerelease** GitHub release
(`app/src/autoupdate/ferry_releases.rs`, see `specs/ferry/auto-update/`). Publishing a release
therefore updates every installation within ~10 minutes. Everything up to publishing is safe to
redo; publishing is the user's call - always ask before it.

## 1. Before building

1. **Pick the commit.** Releases are built from a commit that is already on GitHub's `main`
   (`git push github main`; `origin` is upstream Warp - never push there). Ask before pushing if
   the user hasn't said to.
2. **Version** is derived, not chosen: `0.1.0+<commit count>.g<8-char sha>`. Nothing to edit.
3. **ferry-remote version.** Remote hosts only get a new worker when its version changes. If
   anything under `crates/ferry_remote/` (or what it embeds, like shell integration scripts) changed
   since the last release, bump `version` in `crates/ferry_remote/Cargo.toml` in its own commit
   before releasing. Compare with `git diff v<last version> -- crates/ferry_remote`.
4. **CI is green** on that commit (`gh run list -R <repo> --workflow "Ferry CI" -L 3`), or run
   the same checks locally: `./script/format --check`, clippy and tests of `ferry_remote`,
   `remote_hosts`, `session_relay`, `secret_redact`.
5. **Windows worker still builds**: the workers stage builds it, and it has broken before when
   client code moved between threads (`HANDLE` is not `Send`).

## 2. Release notes

Write them to a file before building (they go into the draft). Format of earlier releases
(`gh release view v<last> -R <repo>`): English first, then `---`, then the same in Chinese.

```markdown
Ferry <version>, with ferry-remote <worker version>.

## New
- **Short title.** One or two sentences on what the user can do now.

## Improvements
## Fixes
## Notes
- Hosts get ferry-remote <worker version> installed on the next connection.

---

Ferry <version>，附带 ferry-remote <worker version>。

## 新功能
## 改进
## 修复
## 说明
```

Base them on `git log v<last version>..<commit> --no-merges`; describe user-visible behaviour, not
code. Omit empty sections.

## 3. Build

`script/ferry_release` drives everything; read `script/ferry_release --help`. Build machines
and paths come from `~/.config/ferry/release.env` (not in the repository).

```bash
# Build all packages (no GitHub changes), ~25-40 minutes:
script/ferry_release --commit <sha>
# ...then upload them to a draft release:
script/ferry_release --commit <sha> --from release --release --notes /path/to/notes.md
# or both at once:
script/ferry_release --commit <sha> --release --notes /path/to/notes.md
```

- Run it in the background and wait for it; logs are in
  `target/ferry-release/<version>/logs/<stage>-<platform>.log`.
- A failed stage prints the end of its log. Fix the cause, then resume with `--from <stage>`
  (and `--platforms` to redo only some packages, e.g. `--from package --platforms windows`).
- Packages end up in `target/ferry-release/<version>/assets/` with `SHA256SUMS-<version>`.
- The local Linux packages are built in a separate worktree (`<checkout>-release`) at the exact
  commit, so uncommitted local changes never get in. Don't run other cargo builds on this
  machine meanwhile: the release-lto link needs ~9 GB and earlyoom kills rustc (`signal: 15`).

Asset names are a contract with the updater - never rename them:

| Platform | Asset |
|---|---|
| macOS arm64 | `Ferry-<v>-arm64.dmg` |
| Windows x64 | `Ferry-<v>-x64-Setup.exe` |
| Linux x86_64 | `ferry-<v>-x86_64.AppImage`, `ferry_<v>_amd64.deb` |
| Linux aarch64 | `ferry-<v>-aarch64.AppImage` |

## 4. Check, then publish

1. Install the new package on at least one machine and smoke-test it: it starts, shows the new
   version (`ferry --version` on Linux), signs in, opens a remote session (which upgrades the
   worker if its version changed).
2. Show the user the draft (`gh release view v<v> -R <repo>`) and **ask** before publishing.
3. Publish: `gh release edit v<v> -R <repo> --draft=false --latest`. This also redeploys the
   release page (`.github/workflows/ferry-site.yml`, on `release: released`).
4. Afterwards: within ~10 minutes, running Ferry installations download it and prompt to restart.

## Pitfalls seen before

- A package built from a checkout with untracked files gets a `.dirty` version; the script
  avoids this by setting `PACKAGE_VERSION`. Never upload a `.dirty` package.
- macOS: `script/macos/bundle` must get `--arch aarch64`, otherwise it builds a universal
  package and fails while merging dSYMs.
- Every package carries all five workers (linux x86_64/aarch64, darwin arm64/x86_64, windows
  x86_64). A package missing one can't set up hosts of that platform; the script checks all
  five and that each reports the expected ferry-remote version.
- A release with only some assets is live for the platforms that have them. Keep it a draft
  until every asset is uploaded.
