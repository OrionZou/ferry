# Packaging the OSS build for macOS

This fork ships a single macOS channel, `oss`: binary `warp-oss`, app
`WarpOss.app`, bundle id `dev.warp.WarpOss`, URL scheme `warposs://`.

## Build

From the repository root, on a Mac with Xcode (plus the Metal toolchain),
`protoc`, `cargo-bundle`, `cargo-about` and `create-dmg` installed (see
`script/macos/bootstrap`):

```bash
CARGO_BUILD_JOBS=6 ./script/macos/bundle --channel oss --arch aarch64 --adhoc
```

- `--arch aarch64` builds an Apple Silicon binary only. Drop it to build a
  universal (arm64 + x86_64) binary; that needs the `x86_64-apple-darwin`
  target and roughly twice the build time.
- `--adhoc` (alias `--no-sign`) is for builds without an Apple Developer ID
  certificate. It ad-hoc signs the app (`codesign --force --deep -s -`), skips
  keychain setup and notarization, and builds the DMG without Finder
  scripting, so it works over SSH. Without it, the script tries Warp's own
  Developer ID signing and notarization, which needs Warp's credentials.
- `CARGO_BUILD_JOBS` limits parallelism. The `release-lto` (ThinLTO) profile
  needs a lot of memory; 6 jobs fit on a 16 GB machine.
- The profile is `release-lto`. The script also builds the
  `generate_settings_schema` helper with the same profile.

Output, under `target/release-lto/bundle/osx/`: `WarpOss.app`,
`WarpOss.dmg` (or `WarpOss-<suffix>.dmg` with `--dmg-name-suffix <suffix>`)
and the `warp-oss.dSYM` debug symbols. The DMG has a plain layout (app plus
an Applications link) because ad-hoc builds skip the Finder styling step.

To rebuild only the bundle from an existing binary, add `--skip-build`.

## What the app contains

- `Contents/MacOS/warp-oss`: the terminal (features
  `release_bundle,extern_plist,gui`).
- `Contents/PlugIns/WarpDockTilePlugin.docktileplugin`: the Dock icon plugin.
- `Contents/Resources`: `WarpOss.icns`, `bin/warp-oss` CLI wrapper,
  `THIRD_PARTY_LICENSES.txt`, `settings_schema.json`.
- `Contents/Info.plist`: bundle id, `warposs` URL scheme, document types,
  Services menu entries, and the `NS*UsageDescription` strings that macOS
  shows when a program running in the terminal asks for Apple Events,
  camera, microphone, contacts, calendars, location, photos, the Desktop,
  Documents and Downloads folders, removable and network volumes, Bluetooth
  or the local network. Version is
  `CFBundleShortVersionString` = crate version, `CFBundleVersion` =
  `<crate version>.<git commit count>`, and `GitCommit` = short sha. The
  copyright line says it is a community build, not an official Warp product.

There is no `Contents/Frameworks` directory.

## Deliberately removed from the OSS bundle

- **Crash reporting**: no `cocoa_sentry`/`crash_reporting` features and no
  embedded `Sentry.framework`. The script fails if these features are
  requested for `oss` and deletes any Sentry or Sparkle framework it finds.
- **Auto-update**: no `autoupdate` feature and no update framework. The OSS
  channel has no autoupdate or telemetry configuration.
- **AI**: the AI module and its crates are gone from the source tree. The
  `SUPPORTS_CHAT_GPT_WORK_WITH_APPS` Info.plist key is not added.
- **Warp's signing and notarization**: no Developer ID signature, so Gatekeeper
  treats the app as coming from an unidentified developer.

## Opening an ad-hoc-signed app

The first time, macOS says the app is from an unidentified developer (or
"cannot be verified"). Either right-click the app in Finder and choose
**Open** (on newer macOS: try to open it once, then go to System Settings >
Privacy & Security and click **Open Anyway**), or remove the quarantine flag:

```bash
xattr -dr com.apple.quarantine /Applications/WarpOss.app
```

Copies built and run on the same Mac are not quarantined. A copy downloaded
or AirDropped to another Mac is quarantined and needs the same step there. An
ad-hoc signature has no identity, so every rebuild counts as a new app for
Keychain access and privacy permissions: macOS may ask again for access to
items the previous build stored.

Because the app has no Developer ID team, macOS asks for "App Management"
permission whenever it writes into its own bundle. The app only does that
when you pick a custom app icon in Settings (or reset one). At startup it
skips the write unless a custom icon is set.
