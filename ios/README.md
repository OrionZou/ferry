# Ferry for iPhone

Attaches to the ferry-remote sessions on your hosts from an iPhone: the same persistent,
reconnecting sessions Ferry opens from its Remote hosts panel, over SSH first and then UDP, so
they survive network changes and the app being suspended.

- `FerryCore/` — Rust core (its own cargo workspace): SSH with russh, this device's key,
  host checks, and `ferry_remote::client::Session`, exposed to Swift with UniFFI.
  `cargo run --example e2e -- run HOST PORT USER KEYFILE` checks it against a real host.
  Session sharing (`src/share/`) reuses the desktop's `session_relay`;
  `cargo run --example share_e2e -- HOST PORT USER KEYFILE` checks it with two accounts.
- `Ferry/` — the SwiftUI app (`project.yml` for XcodeGen), terminal by SwiftTerm.
- `scripts/` — `build-core` (Rust → `Ferry/Core/FerryCoreFFI.xcframework` + Swift bindings),
  `build-app` (Xcode project + build), `sync-to-mac` (copy sources to the Mac's checkout).

## Building (on a Mac with Xcode)

```sh
rustup target add aarch64-apple-ios aarch64-apple-ios-sim   # in the checkout
brew install xcodegen
ios/scripts/build-core
ios/scripts/build-app --sim <simulator id>     # or open ios/Ferry/Ferry.xcodeproj
```

## On an iPhone (free Apple account)

1. Xcode → Settings → Accounts: add your Apple ID (a free "Personal Team" is fine).
2. Connect the iPhone by cable once, trust the Mac, and turn on Developer Mode on the iPhone
   (Settings → Privacy & Security).
3. Open `ios/Ferry/Ferry.xcodeproj`, select the Ferry target → Signing & Capabilities → Team:
   your Personal Team. If the bundle id is taken, change `dev.ferry.FerryMobile` to something
   of your own.
4. Pick the iPhone as the run destination and Run. On the iPhone, trust the developer in
   Settings → General → VPN & Device Management.

Free signing expires after 7 days: run it from Xcode again to renew.

## Hosts

A host needs ferry-remote (a desktop Ferry connecting to it once installs it) and the iPhone's
public key in `~/.ssh/authorized_keys` (Settings in the app has a copyable install command).
Signed in with the Ferry account, the app lists the account's other Ferry installations
(Supabase `devices`), trying their LAN addresses first, then Tailscale ones.

## Sharing sessions

As in the desktop app, with a Ferry account: the person button in a session's bar shares it
(a link that opens in Ferry or the browser; anyone with it can watch, and you choose who may
type), and the button at the top left of the home screen opens a link someone shared, as does
a `ferry://shared_session/<id>` link. Sharing pauses while the app is in the background.
