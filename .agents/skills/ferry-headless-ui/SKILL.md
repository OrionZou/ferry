---
name: ferry-headless-ui
description: Run Ferry on Linux under Xvfb with a throwaway profile to check UI changes, take screenshots or drive it with xdotool, without touching the user's desktop, account or installed Ferry. Use for visual checks, screenshots for README/release page, and reproducing UI bugs.
---

# Checking Ferry's UI headlessly (Linux)

## Isolation rules (read first)

A test instance shares more with the user's real Ferry than its XDG directories:

- **Account**: credentials come from the system keyring, so a test instance is signed in as the
  user. Each throwaway profile gets a new device id and registers it in the account's device list
  after ~10 s, and refreshing the session token can sign the real installation out.
  **Cut the instance off the network** unless the test needs the account:
  `HTTPS_PROXY=http://127.0.0.1:9 HTTP_PROXY=http://127.0.0.1:9 ALL_PROXY=http://127.0.0.1:9`
  (and the lower-case forms), with `NO_PROXY`/`no_proxy` unset. If a test must be online, tell the
  user beforehand and remove the device rows it created afterwards (with their approval).
- **D-Bus**: release builds hand their launch to an already running Ferry over the session bus
  and exit 0 silently. Set `DBUS_SESSION_BUS_ADDRESS=unix:path=/nonexistent/bus`.
- **Display**: use Xvfb, never the user's display; unset `WAYLAND_DISPLAY`.

## Setup

Xvfb and xdotool may not be installed and there may be no sudo. Unpack them locally instead:

```bash
mkdir -p ~/.local/xvfb && cd ~/.local/xvfb
apt-get download xvfb xdotool libxdo3 && for f in *.deb; do dpkg -x "$f" .; done
export PATH=$HOME/.local/xvfb/usr/bin:$PATH LD_LIBRARY_PATH=$HOME/.local/xvfb/usr/lib/x86_64-linux-gnu
```

`import` (ImageMagick) takes screenshots.

## Run

```bash
T=$(mktemp -d)   # throwaway profile
mkdir -p $T/{config,data,state,cache}/ferry
Xvfb :99 -screen 0 1440x900x24 &
env -u WAYLAND_DISPLAY -u NO_PROXY -u no_proxy DISPLAY=:99 \
  XDG_CONFIG_HOME=$T/config XDG_DATA_HOME=$T/data XDG_STATE_HOME=$T/state XDG_CACHE_HOME=$T/cache \
  DBUS_SESSION_BUS_ADDRESS=unix:path=/nonexistent/bus \
  HTTPS_PROXY=http://127.0.0.1:9 HTTP_PROXY=http://127.0.0.1:9 ALL_PROXY=http://127.0.0.1:9 \
  https_proxy=http://127.0.0.1:9 http_proxy=http://127.0.0.1:9 all_proxy=http://127.0.0.1:9 \
  target/debug/ferry > $T/ferry.log 2>&1 &
sleep 15; DISPLAY=:99 import -window root /tmp/shot.png
```

- Debug build: `cargo build -j 3 -p warp --bin ferry --config 'profile.dev.package.warp.debug=0'`
  (the full debug info of the `warp` crate needs too much memory). A release package can be run
  from `ferry-*.AppImage --appimage-extract` → `squashfs-root/AppRun`.
- Settings go in `$XDG_CONFIG_HOME/ferry/settings.toml` and hot-reload, e.g.
  `appearance.language = "simplified_chinese"` or `"english"`,
  `[appearance.themes] theme = "light"` (snake_case ids, see `resources/settings_schema.json`
  of a package).
- Deep links: pass them as the **first launch's** argument (a second `ferry ferry://...` opens
  another window), e.g. `ferry://settings/remote_sessions`.
- Debug builds read `FERRY_DEVICE_GRAPH_SAMPLE=<json>` for sample device-graph data.
- The database is `$XDG_STATE_HOME/ferry/warp.sqlite`; close the window (not kill) to have state
  saved.

## Driving it

- With no window manager, focus first or key events are ignored:
  `xdotool search --name Ferry | head -1` → `xdotool windowfocus <id>`.
- Click empty terminal area to focus the input editor before typing.
- `xdotool type` drops CJK characters; set such text through settings or files instead.
- After connecting to a remote host, wait ~10 s before pressing Return.
- Clicks are coordinates: take a screenshot first and measure. Text length changes with the
  language (an English hint can wrap and shift everything below it).

## Screenshots for the README / release page

1440x900, a demo directory and demo hosts only. Avoid commands that reveal the machine: `ls -l`
(user names), `cat` on files (shows an "edit in Ferry" banner), prompts with real host names.
Touch `~/.hushlogin` in containers to drop MOTD noise. Videos: a static ffmpeg is available via
`uv tool run --from imageio-ffmpeg` (x11grab, drawtext, libx264).

## Clean up

Kill Xvfb and the instance (put `pkill -f` patterns in a script file: a pattern that also matches
the calling shell's command line kills that shell), delete `$T`.
