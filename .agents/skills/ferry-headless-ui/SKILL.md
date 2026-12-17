---
name: ferry-headless-ui
description: Run Ferry on Linux under Xvfb with a throwaway profile and HOME to check UI changes, take screenshots or drive it with xdotool, without touching the user's desktop, account, sessions or installed Ferry. Use for visual checks, screenshots for README/release page, and reproducing UI bugs. Also covers checking the UI on a Windows desktop over SSH with a separate data profile.
---

# Checking Ferry's UI headlessly (Linux)

## Isolation rules (read first)

A test instance shares far more with the user's real Ferry than its XDG directories. Isolate all
of these, every time:

- **HOME.** Ferry reads `~/.ferry` (ssh_config, quick commands, clipboard) and talks to the
  user's ferry-remote daemon through `~/.ferry-remote/`. With the real HOME, the Remote sessions
  settings page lists the user's **real sessions with working "End" buttons** and its controls
  write the real `~/.ferry-remote/config.toml`, and new tabs run the user's shell with their rc
  files. Use a throwaway HOME.
- **D-Bus.** Release builds hand their launch to an already running Ferry over the session bus and
  exit 0 silently. Cutting D-Bus also cuts the keyring (Secret Service), so the instance starts
  **signed out**, which is what you want: with the keyring reachable it would be signed in as the
  user, register a new device in their account, could rotate their session token, and was seen
  trying to clear the stored login. Set `DBUS_SESSION_BUS_ADDRESS=unix:path=/nonexistent/bus`.
  Only if a test truly needs the account: ask the user first, and remove the device rows it creates
  afterwards (with their approval).
- **Network.** Point every proxy variable at a closed port so nothing leaves the machine
  (update checks, Supabase): `http://127.0.0.1:9`, upper and lower case, and unset `NO_PROXY`.
- **Display.** Use your own Xvfb, never the user's display; unset `WAYLAND_DISPLAY`. Other agents
  may run Xvfb too: pick a free display number (the Run block does).
- **Runtime directory.** Give the instance its own `XDG_RUNTIME_DIR` (mode 700), so nothing it
  publishes there (local-control discovery records) sits next to the user's real Ferry.

## Setup

Xvfb and xdotool may not be installed and there is usually no sudo. Unpack them once into
`~/.local/xvfb` (kept for reuse):

```bash
X=$HOME/.local/xvfb
if [ ! -x $X/usr/bin/Xvfb ]; then
  mkdir -p $X && (cd $X && apt-get download xvfb xdotool libxdo3 && for f in *.deb; do dpkg -x "$f" .; done)
fi
xbin() { env PATH=$X/usr/bin:$PATH LD_LIBRARY_PATH=$X/usr/lib/x86_64-linux-gnu "$@"; }
```

Use `xbin xdotool ...` so `LD_LIBRARY_PATH` only applies to those tools, not to Ferry. Start Xvfb
with `env` instead (as below): `xbin` is a shell function, so `xbin Xvfb ... &` records the PID of
a subshell and cleanup would leave Xvfb running. Screenshots: `import` (ImageMagick); if it's missing, `xwd -root | convert xwd:- out.png`
or ask the user.

## What to run

- Code you changed: a debug build, `cargo build -j 3 -p warp --bin ferry --config
  'profile.dev.package.warp.debug=0'` (full debug info of the `warp` crate needs too much memory),
  then `APP=$PWD/target/debug/ferry`.
- A release package, no build needed: after creating `$T` (first line of Run, below), extract the
  AppImage inside it,
  `(cd $T && /path/to/ferry-<v>-x86_64.AppImage --appimage-extract >/dev/null)`, then
  `APP=$T/squashfs-root/AppRun`. Its settings schema is
  `$T/squashfs-root/opt/ferry/resources/settings_schema.json`.

## Run

```bash
T=$(mktemp -d /tmp/ferry-ui.XXXX)           # scratch: Xvfb, profiles, logs, screenshots
for n in $(seq 90 99); do [ -e /tmp/.X11-unix/X$n ] || { D=:$n; break; }; done
env PATH=$X/usr/bin:$PATH LD_LIBRARY_PATH=$X/usr/lib/x86_64-linux-gnu \
  Xvfb $D -screen 0 1440x900x24 > $T/xvfb.log 2>&1 & echo $! > $T/xvfb.pid

# One profile, with its own HOME, per launch. LANG: english or simplified_chinese.
launch() {   # launch NAME LANG [FERRY ARGS...]
  local R=$T/$1 lang=$2 P=http://127.0.0.1:9; shift 2
  mkdir -p $R/home $R/config/ferry $R/data $R/state $R/cache $R/run && chmod 700 $R/run
  # snake_case ids, see settings_schema.json
  printf '[appearance]\nlanguage = "%s"\n[appearance.themes]\ntheme = "light"\n' $lang \
    > $R/config/ferry/settings.toml
  env -u WAYLAND_DISPLAY -u NO_PROXY -u no_proxy DISPLAY=$D HOME=$R/home XDG_RUNTIME_DIR=$R/run \
    XDG_CONFIG_HOME=$R/config XDG_DATA_HOME=$R/data XDG_STATE_HOME=$R/state XDG_CACHE_HOME=$R/cache \
    DBUS_SESSION_BUS_ADDRESS=unix:path=/nonexistent/bus \
    HTTPS_PROXY=$P HTTP_PROXY=$P ALL_PROXY=$P https_proxy=$P http_proxy=$P all_proxy=$P \
    $APP "$@" > $R/stdout.log 2>&1 & echo $! > $R/ferry.pid
}
shoot() {    # shoot FILE: wait for the window, size it, take a screenshot
  sleep 15
  local W=$(xbin env DISPLAY=$D xdotool search --class ferry | head -1)
  xbin env DISPLAY=$D xdotool windowsize $W 1440 900 windowmove $W 0 0
  sleep 1; DISPLAY=$D import -window root "$1"
}
stop() {     # stop NAME: end that instance and its children
  pkill -P $(cat $T/$1/ferry.pid); kill $(cat $T/$1/ferry.pid)
}

launch en english ferry://settings/remote_sessions; shoot $T/settings-en.png; stop en
launch zh simplified_chinese ferry://settings/remote_sessions; shoot $T/settings-zh.png; stop zh
```

- **Write settings before launching.** Theme changes hot-reload, but a language change only
  partly does (pages already open stay in the old language): use one profile per language, as
  above.
- **Deep links** go in the first launch's arguments (a second `ferry ferry://...` opens another
  window): `ferry://settings/remote_sessions`, etc.
- The window opens at 1280x800 with no window manager: resize it as above before screenshots.
- Logs: Ferry's own log is `$XDG_STATE_HOME/ferry/ferry.log`; stdout has little. Expected and
  harmless here: `vulkan: No DRI3 support`, `Failed to acquire default Secret Service collection`,
  `Unable to read/clear user from secure storage`, `Failed to forward startup args: unknown dbus
  error`, `Failed to initialize org.freedesktop.Application D-Bus service`, a Wayland clipboard
  warning, and `Connection refused` from update checks (that one shows the network is cut).
- Debug builds read `FERRY_DEVICE_GRAPH_SAMPLE=<json>` for sample device-graph data.
- State is saved to `$XDG_STATE_HOME/ferry/warp.sqlite` when the window is closed
  (`xdotool windowclose`), not when the process is killed; a killed instance restores its previous
  tabs on the next launch from the same profile. Use a fresh profile per screenshot set if that
  matters.

## Driving it

- Find the window by class, not name (the title is the active tab's name):
  `xdotool search --class ferry`. With no window manager, `xdotool windowfocus $W` before typing,
  or key events are ignored.
- Click empty terminal area to focus the input editor before typing.
- `xdotool type` drops CJK characters; put such text in settings or files instead.
- Clicks are coordinates: take a screenshot first and measure. Layout shifts with the language
  (an English hint can wrap and push everything below it down).

## Screenshots for the README / release page

1440x900, throwaway HOME with a demo directory and demo hosts only (fill `$T/home/.ferry/ssh_config`
with made-up hosts; for remote sessions use the `ferry-remote-e2e` Docker fixture). Avoid commands
that reveal the machine: `ls -l` (user names), `cat` on files (shows an "edit in Ferry" banner),
prompts with real host names. Touch `$T/home/.hushlogin` and `~/.hushlogin` in containers to drop
MOTD noise. Look at every screenshot before using it. Videos: a static ffmpeg is available via
`uv tool run --from imageio-ffmpeg` (x11grab, drawtext, libx264).

## On a Windows desktop

Windows has no Xvfb. A test Ferry has to show its window on the desktop of a user who is logged
on (and not at the lock screen), and a program started from SSH cannot open a window there.
**Ask the user first**: a window appears on their screen, and the mouse is clicked and keys are
typed there for a few minutes.

Isolation, all of it, every time:

- **A debug build with `WARP_DATA_PROFILE=<name>`.** It keeps its settings in `~\.ferry-<name>`,
  its data and login in `%LOCALAPPDATA%\ferry\Ferry-<name>` and `%APPDATA%\ferry\Ferry-<name>`,
  and so starts signed out. Release builds ignore the variable and use the user's real profile
  and account: never start one for a test on a machine that has Ferry installed.
- **Hosts.** Write `~\.ferry-<name>\ssh_config` before the first start, with the test hosts
  only. When the file is missing Ferry writes its template, which includes the user's
  `~/.ssh/config`: the devices panel would list the user's real hosts and check them.
- **Network.** The helper below points every proxy variable at a closed port.

Build in a worktree of its own (`git worktree add`), not in the user's checkout:
`cargo build -p warp --bin ferry` and `cargo build -p ferry_remote` (Ferry runs the
`ferry-remote.exe` next to `ferry.exe`). When `CARGO_TARGET_DIR` points at another checkout's
build to save time, create `<worktree>\target\debug` first: `app/build.rs` copies `conpty.dll`
there.

`windows/ui-agent.ps1` runs on the desktop, starts Ferry and carries out commands: clicks,
typing, and screenshots of Ferry's window only. `windows/wui` sends the commands from here.

```bash
export WIN_HOST=<ssh destination> WIN_DIR=ferry-uitest        # a folder in the Windows home
W=.agents/skills/ferry-headless-ui/windows
ssh $WIN_HOST "mkdir %USERPROFILE%\\$WIN_DIR"
scp $W/ui-agent.ps1 $WIN_HOST:$WIN_DIR/
# /IT: in that user's desktop session. LIMITED: not elevated, like a program the user starts.
ssh $WIN_HOST 'schtasks /Create /TN FerryUiTest /SC ONCE /ST 23:59 /IT /RU <user> /RL LIMITED /F /TR "powershell.exe -NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File C:\Users\<user>\ferry-uitest\ui-agent.ps1 -Ferry C:\path\to\target\debug\ferry.exe -Profile uitest" & schtasks /Run /TN FerryUiTest'
$W/wui info launch 'wait 14000' win 'place 40 40 1800 1140'
GET=start WUI_OUT=$T $W/wui 'shot start'                       # look at it and measure, then
$W/wui 'click 296 78' 'wait 1500' 'text work' 'key enter'
$W/wui kill quit                                               # when done
```

- Positions are real pixels from the window's top left corner; on a display scaled to 150%,
  Ferry's 1200x760 window is 1800x1140 of them. Take a screenshot and measure, as on Linux.
- Clicks and keys only ever reach that Ferry: the helper refuses to click where another window
  is, and to type while another window is in front (click into Ferry first). Text goes as
  Unicode input, which a Chinese input method that is switched on leaves alone.
- For what a click opens outside Ferry (Explorer, an editor): `snap` before the click, then
  `newwin` names the new windows, which shows what opened, and `newwin close` closes them.
- A notice is gone after 4 seconds, and a `wui` call takes a second or two. Put the wait and
  the click on the notice in one call, started together with whatever makes the notice appear.
- Ferry's log is `%LOCALAPPDATA%\ferry\Ferry-<name>\data\logs\ferry.log` (`ferry.log.old.0`
  once Ferry has been started again); stdout and stderr stay empty.
- **Stop Ferry with the helper's `kill`, not with `taskkill`.** Ferry's crash-recovery process
  takes a killed Ferry for a crashed one and starts it again, and the shells of the tabs (in a
  remote tab, with `ferry-remote.exe` and `ssh.exe`) stay behind with no window.
- **A debug build closes a remote session's tab right after it attaches**: the thread that
  reads the tab's output panics on a debug assertion (`Grid received input but did not receive
  Reset Grid OSC`, in `app/src/terminal/model/grid/ansi_handler.rs`), which ends the programs in
  the tab, while the tab goes on showing "connected". Release builds do not have the assertion.
  Until that is fixed, take the `debug_assert!` out in the test worktree only.
- `ssh -tt` to Windows does not run the command it is given when nothing is on its stdin, so
  nothing can be started in a terminal that way.
- Windows PowerShell's `Set-Content -Encoding UTF8` writes a byte-order mark, and JSON readers
  such as ferry-remote's refuse the file then. To change a JSON file there, write it here and
  `scp` it.

For a remote session, let the Windows machine reach the Docker host of the `ferry-remote-e2e`
skill (see "Windows as the client" there).

Clean up: `wui kill quit`, `schtasks /Delete /TN FerryUiTest /F`, delete the helper's folder,
`~\.ferry-<name>` and both `Ferry-<name>` folders, remove the worktree, and check that no
`ferry.exe`, `ferry-remote.exe` or shell that Ferry started is left (their command lines contain
`_warpOriginalPrompt`; `Get-CimInstance Win32_Process` shows command lines).

## Clean up

```bash
for r in $T/*/ferry.pid; do pkill -P $(cat $r); kill $(cat $r); done 2>/dev/null   # instances still running
kill $(cat $T/xvfb.pid); sleep 1; ls /tmp/.X${D#:}-lock 2>/dev/null   # must print nothing
# never `pkill -f` a pattern that also matches your own shell's command line: it kills the shell
```

Then copy out what you need to keep (screenshots) and delete `$T`. Leave `~/.local/xvfb` for reuse.
