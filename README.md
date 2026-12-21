# zemterm

*[Svenska](README.sv.md)*

A fast tabbed terminal for Linux, written in Rust. A single binary without Qt or GTK: only libc
is linked in, and X11/Wayland are loaded at run time.

- Tabs that can be dragged, renamed and moved to other windows, with titles like Konsole's
  ("directory : program") that scripts can set
- Remote tabs over ssh, with the host's tmux sessions in the menu
- Tab groups: a saved set of tabs with commands, e.g. ssh sessions that should always be up
- `--connect`: a window whose tabs all run on another computer and stay there, like tmux,
  when the window is closed or the connection is lost
- Pictures and files pasted or dropped into Claude Code and Codex, also on another computer
- Speech to text through a Whisper server, corrected by an LLM
- Red tabs while a program runs as root
- Konsole's color schemes, light or dark menus that follow the desktop
- English or Swedish (Settings → Language)

## Installing

### Debian and Ubuntu

On Debian 12 or later and Ubuntu 22.04 or later (x86_64), download the `.deb` file from
[Releases](https://github.com/OlleHall/zemterm/releases) and install it:

```sh
sudo apt install ./zemterm_*_amd64.deb
```

The package has zemterm, the agent for `--connect`, `zemtermwrap` and the menu entry.
`packaging/deb.sh` builds it from the release binaries.

### From source

zemterm needs Rust 1.88 or later.

```sh
cargo build --release
install -Dm755 target/release/zemterm ~/.local/bin/zemterm
install -Dm644 packaging/zemterm.desktop ~/.local/share/applications/zemterm.desktop
install -Dm755 packaging/zemtermwrap ~/.local/bin/zemtermwrap
```

The agent for `--connect` (see below) is built statically, so that it works on other Linux
computers, and is installed next to zemterm:

```sh
rustup target add x86_64-unknown-linux-musl     # once
cargo build --release -p zemterm-agent --target x86_64-unknown-linux-musl
install -Dm755 target/x86_64-unknown-linux-musl/release/zemterm-agent ~/.local/bin/zemterm-agent
```

```
zemterm [--workdir DIR] [--connect HOST] [--group NAME] [-e COMMAND [ARGUMENTS...]]
zemterm [--workdir DIR] --start-profile NAME
```

## The context menu

- Copy / Paste / Select All
- New Tab, New Window
- [Save Start Profile…](#start-profiles)
- **Font and Size**: Bigger, Smaller, Set Size…, Default Size, quick choices of size and font,
  Choose Font… (a searchable list with a preview), Save as Default
- **Character Encoding**: UTF-8 and ISO-8859-x, Windows-125x, KOI8, Shift_JIS, EUC-JP, GBK/GB18030,
  Big5, EUC-KR, IBM437/850 and more, grouped by region. Applies to the tab.
- Rename Tab, move tabs, Move Tab to New Window, Clear Scrollback and Reset, Full Screen
- **Settings…**: default font, size, encoding, shell, scrollback, tab bar (always shown/when
  needed/never, at the top/bottom), appearance, language, scrollbar. Saved and used at startup.

Right-clicking the tab bar gives the tab menu (where the tab bar can also be moved to the
bottom/top).

Font changes from the menu or shortcuts apply to the current tab. The *default* is what is set
in Settings (or with "Save as Default") and is used for new tabs and at startup.

## Shortcuts

| Function | Key |
|---|---|
| New tab / new window | Ctrl+Shift+T / Ctrl+Shift+N |
| Close tab / close window | Ctrl+Shift+W / Ctrl+Shift+Q |
| Next / previous tab | Shift+Right, Ctrl+PgDown / Shift+Left, Ctrl+PgUp |
| Move tab left / right | Ctrl+Shift+Left / Ctrl+Shift+Right |
| Go to tab 1–9 | Alt+1 … Alt+9 |
| Move tab to new window | Ctrl+Shift+L |
| Rename tab | Ctrl+Alt+S |
| Copy / paste (a picture is pasted as a file, see --connect) | Ctrl+Shift+C / Ctrl+Shift+V |
| Paste selection | Shift+Insert, middle click |
| Select all | Ctrl+Shift+A |
| Bigger / smaller / default size | Ctrl++ / Ctrl+- / Ctrl+0 (also Ctrl+mouse wheel) |
| Set font size | Ctrl+Alt+F |
| Scroll a line / page | Shift+Up/Down, Shift+PgUp/PgDown |
| Scroll to the top / bottom | Ctrl+Shift+Home / Ctrl+Shift+End |
| Clear scrollback and reset | Ctrl+Shift+K |
| Settings | Ctrl+Shift+, |
| Voice mode on/off | Ctrl+Shift+M (changed under Settings → Speech to Text) |
| Full screen | Ctrl+Shift+F11 |
| Show the menu | Menu key |

When the font size changes, the new size is shown for a moment in the middle of the terminal.
Tabs can also be dragged with the mouse, closed with a middle click and renamed with a double
click. A double click on empty space in the tab bar opens a new tab.

Double-click anywhere in a link such as `https://www.zemware.se` to select the entire
address, even across wrapped lines. Middle-click to paste it or press Ctrl+Shift+C to copy it.

## Tab titles from scripts

A tab is automatically called "directory : program". A program can set the tab's name with the
same escape sequence Konsole uses (OSC 30), and an empty title goes back to the automatic one:

```sh
printf '\033]30;%s\007' "server" > /dev/tty   # the tab is called "server"
printf '\033]30;\007' > /dev/tty             # back to the automatic title
```

`zemtermwrap` (in `packaging/`) does this around a command, like `konsolewrap`, and works in both
zemterm and Konsole:

```sh
if [ "$KONSOLE_DBUS_SERVICE" ] || [ "$TERM_PROGRAM" = zemterm ]; then
        alias ssh='zemtermwrap -s ssh'     # the tab is named after the server
        alias sudo='zemtermwrap sudo'      # the tab is called "sudo ..."
fi
```

A name you set yourself with "Rename Tab" comes back when the command is done.

Titles that programs set with OSC 0/2 (e.g. "root@server: ~" from the shell on the other side of
ssh) go away when your own shell is back in the foreground, even if the connection was broken.
Titles that the shell itself sets stay.

## Remote tabs (ssh and tmux)

The arrow next to + in the tab bar (or a right click on +) and "New Remote Tab" in the context
menu list the hosts under Settings → Remote Connections. Each host has a submenu:

- **Log In with ssh**: a new tab running `ssh host`.
- **tmux: name**: a new tab running `ssh -t host tmux attach-session -t =name`.
- **New tmux Session**: a new tab with `tmux new-session` on the host.

The tmux sessions are fetched when the host's submenu opens, with
`ssh -o BatchMode=yes host tmux list-sessions`. So the login has to work without a password (a key
or ssh-agent). Otherwise the menu shows the error, but "Log In with ssh" still works.

The tab closes when ssh ends normally (logging out or detaching from tmux). If the connection
fails or breaks (ssh exits with code 255, or an error right at the start), the tab stays with the
error: Enter connects again, Esc closes it.

The hosts are saved in the configuration file:

```toml
[[remote]]
name = "janeway"          # name in the menu (empty = the destination)
host = "root@janeway"     # ssh destination
ssh_args = "-p 2222"      # extra ssh options, separated by spaces
```

## Tab groups

Right click → **Open Tab Group** (also in the menu at + and in the tab bar's menu) opens a group of
tabs in the window, e.g. ssh sessions to some devices that should always be up. Each tab can have a
name, a command and a directory. The command is typed into the tab's shell once the shell has
started, as if you typed it yourself: when it ends (e.g. when the ssh connection breaks) you are
left in the shell and run it again with arrow up and Enter. The name from the group goes before
titles that programs set (e.g. an ssh wrapper); "Rename Tab" replaces it.

The groups are edited under Open Tab Group → Manage Tab Groups…. **Save Tabs as Group…** makes a new
group of the window's tabs: their names, directories and what runs in them.

If the group has several ssh tabs and the ssh key is not unlocked yet (as after a reboot), only the
first ssh tab asks for the passphrase. The others wait and connect once the key is in the ssh agent,
so the passphrase is typed once. Enter in a waiting tab connects it right away, and if the first
one is aborted (wrong passphrase, Ctrl+C) the others connect and ask themselves. zemterm asks the
agent that ssh in the tab uses (`SSH_AUTH_SOCK` of the ssh process, also when the shell's startup
files set it), and waits only when ssh adds keys to the agent (`AddKeysToAgent`, see `ssh -G`).

`zemterm --group=Devices` opens a new window with only the group's tabs, e.g. from KDE's autostart
so that they are up right after a reboot.

A `--connect` window has tab groups of its own, saved in the host's profile (see below), and does
not inherit the local ones; the local ones are not shown there and the host's are not shown
locally. `zemterm --connect=janeway --group=Logs` opens janeway's group Logs and runs the tabs there.

```toml
[[group]]
name = "Devices"

[[group.tab]]
name = "Router"
command = "ssh admin@10.0.0.1"

[[group.tab]]
name = "Switch"
command = "ssh admin@10.0.0.2"
dir = "~/logs"                # empty = the home directory
```

Autostart in KDE, e.g. `~/.config/autostart/zemterm-devices.desktop`:

```ini
[Desktop Entry]
Type=Application
Name=zemterm: Devices
Exec=zemterm --group=Devices
Icon=utilities-terminal
```

## Start profiles

To start with a 2×2 grid, open the first window with `zemterm --group=Devices`.
Use **Ctrl+Shift+N** three times to add windows to the same instance. Add three
tabs to each new window with **Ctrl+Shift+T** and arrange the windows. Right-click
the terminal or tab bar, choose **Save Start Profile…** and enter `standard`.
Confirm a second time to replace an existing profile.

```sh
zemterm --start-profile standard
```

Each launch opens a new set of windows. The profile stores the screen, relative
position and size, active tab and tab layout. Intact tab groups are stored by name
and follow changes to the group. Manually opened SSH sessions also qualify if the
entire window matches exactly one saved SSH group in order. Other tabs open as
fresh shells. Running programs and scrollback are never saved.

Profiles are stored in `~/.config/zemterm/start-profiles/`. In each `[[window]]`,
`rect = [0.0, 0.0, 0.5, 0.5]` is the top left quarter. Use `tabs = ["Devices"]`
for a group or `tabs = [4]` for four shells. The shortcut action is `save_start_profile`.
Start profiles are local and cannot be combined with `--connect`, `--group` or `-e`.

Window placement works on X11 and KDE Plasma 6 Wayland. On KDE it uses a temporary
KWin script and needs `python3-dbus` and `python3-gi`. It includes visible windows of
this instance on the current virtual desktop and leaves space for panels. Other
Wayland desktops control placement themselves and cannot save layouts.

## A window on another computer (--connect)

`zemterm --connect=janeway` opens a window where all tabs run on janeway, as if zemterm had been
started there, while the window, the fonts, the clipboard and the microphone are local (so voice
mode works too). New tabs, new windows and remote tabs start on janeway, and the tab titles
("directory : program"), red root tabs and new tabs in the same directory work as usual. The window
title ends with "zemterm @ janeway".

HOST is a name under Settings → Remote Connections (its ssh options are then used too) or an ssh
destination like `root@192.0.2.10`. The remote menu also has "New Window" under each host.

All tabs go through a single ssh connection to `zemterm-agent` on the host. The agent is copied
there automatically, to `~/.local/zemterm/`, the first time and whenever it has changed. It exists
for x86_64; on other computers (e.g. routers) the tabs run plain ssh instead, with fewer features.
The login happens without a terminal, so it has to work with a key or ssh-agent, or with a
password dialog through `SSH_ASKPASS` (ksshaskpass in KDE).

### The tabs stay on the host

The tabs live on on the host when the window is closed, when the connection breaks or when the
computer you sit at dies, much like in tmux: the next `zemterm --connect=janeway`, from any
computer, opens the windows again with the same tabs, the same screen and the same scrollback, and
programs like Claude Code have kept working in the meantime. With `-e`, the command opens
in its own window alongside the restored windows.

`zemterm --connect=janeway --group=Logs` opens **one window**. If the same group is
detached, zemterm resumes its tabs and running programs without repeating the startup
commands. Other windows remain available under **Windows on janeway** next to the new
tab button. If the group has changed, is already displayed or cannot be identified,
zemterm opens fresh tabs.

Zemterm remembers the group's terminal IDs in `~/.cache/zemterm/groups/` on the client.
Without that record it can recognize a group by its saved tab names and their order
if at least one tab is named and there is only one possible match.

- **Closing the window** detaches it; the tabs go on on the host. Closing a tab (Ctrl+Shift+W) or
  ending its shell removes it there too. Right click on the tab bar → "Close Window and End Its
  Tabs" ends all tabs of the window.
- **Windows on HOST** in the menu at the new tab button shows the host's windows that are not shown
  here: those that were closed, and those shown on another computer. Choosing one opens it here; if
  it was shown on another computer, it says there that the tab has moved, and Enter takes it back.
- **Broken connection:** the tabs say so, and Enter connects again to the same terminals.
- **Two computers at once** works: each has its own windows, and a new `--connect` opens only the
  windows that nobody shows. A computer that no longer answers (that died without the connection
  being closed) gives up its windows when a new one connects.
- **Rebooting the host** ends all programs. The agent saves the windows and each tab's name,
  directory and character encoding as they change. After a reboot the tabs open again with
  new shells in the same directories, and a line at the top says what ran there.
- **New version:** when a newer zemterm connects, its agent takes over from the old one without the
  tabs noticing (other connections are broken and connect again). An older zemterm can connect to
  a newer agent but does not replace it.

This is done by one server per user on the host (`zemterm-agent --server`) that starts with the
first connection and ends when the last tab is closed. It keeps a terminal emulator per tab to be
able to show the screen again. Its files are in `~/.local/zemterm/` (`server-HOSTNAME.log` if
something goes wrong). Like tmux it moves itself and the tabs out of the ssh login's cgroup into a
systemd scope of its own (`zemterm-agent-PID.scope`), so that they survive the end of the
connection also where logind kills the login's processes (`KillUserProcesses=yes`, as in KDE neon).
That needs the user's systemd to keep running, i.e. `loginctl enable-linger` or another login.
Programs in the tabs reach the ssh agent of the latest connection that forwards one
(`SSH_AUTH_SOCK` points at a link that follows it).

### Pictures and files for Claude Code and Codex

Claude Code and Codex read the picture on the clipboard themselves when you press Ctrl+V, which
does not work on another computer ("no image over SSH"). So when one of them runs in a
`--connect` tab, zemterm takes Ctrl+V: if there is a picture on the clipboard, it is copied to the
host and its path is pasted, which they read as the picture (`[Image #1]`). Without a picture,
Ctrl+V goes through as usual.

Ctrl+Shift+V does the same in all tabs and programs when the clipboard has a picture but no text;
in a local tab it is saved locally. A file dropped on a `--connect` tab is copied to the host as
well (at most 48 MB, not directories) and gets its path there instead of the local one.

The files are saved in `~/.cache/zemterm/files/` where the shell runs, readable only by you.
Zemterm and the agent remove files older than a day at startup, when saving another file
and every ten minutes while running. With plain ssh tabs (without `--connect`) zemterm cannot copy there.

### A profile per host

Settings made in such a window are saved in `~/.config/zemterm/hosts/janeway.toml`, and only what
differs from the usual settings. If you change, say, the font size or the color scheme, it applies
only to janeway, while everything else follows the usual settings. If nothing differs there is no
file. The tab groups, however, are the host's own and do not inherit the local ones; they are in
the profile as long as the host has any. The remote connections, voice mode and the language are
the same in all windows. Each save updates only the fields you edited. For changes to the same
field, the last save wins. Each list of remote connections or tab groups counts as one field.

### In the KDE menu

Save e.g. as `~/.local/share/applications/zemterm-janeway.desktop`:

```ini
[Desktop Entry]
Type=Application
Name=zemterm @ janeway
Exec=zemterm --connect=janeway
Icon=utilities-terminal
Terminal=false
Categories=System;TerminalEmulator;
```

## Speech to text

The microphone at the right end of the tab bar, Ctrl+Shift+M or "Voice Mode" in the context menu
turns voice mode on. The tab bar turns green (also when it is otherwise hidden), and what you say
is typed into the active tab of the window that last had focus when you pause for about a second.
The text and optional Enter go to that tab even if you switch tabs before transcription finishes.
Closing the tab discards the result. Voice mode also works in ssh and tmux. The microphone
turns red while you speak and orange while the text is transcribed.

Each utterance is sent to a Whisper server, and the text is then corrected by an LLM with an
OpenAI-compatible chat completions API: characters that are read out become characters ("h t t p s
colon slash slash" becomes `https://`, "dash dash release" becomes `--release`), commands are
spelled right and a command gets no final period. Ordinary text is left as it is. Without an LLM
URL, Whisper's text is pasted directly, and the server is then asked to handle spoken symbols
itself. The LLM's instructions follow the language of zemterm (`src/dictation_prompt_en.txt`,
`src/dictation_prompt_sv.txt`).

The Whisper server gets the recording as a WAV file in the multipart field `file` (plus
`response_format=json`) and answers with JSON that has the text in `text`.

The text is pasted like a normal paste, without Enter, unless "Press Enter automatically after
pasting" is checked. The next utterance is added after a space, until you type something yourself.

Settings → Speech to Text… (or a right click on the microphone):

- **Whisper URL**, **LLM URL** and **LLM model**. Only `http://` is supported.
- **Record over SSH**: when zemterm runs on another computer than the one you sit at (e.g. with
  X forwarding), the sound is recorded there with `ssh host arecord …`. The login must work without
  a password. Empty means this computer.
- **Audio device (ALSA)**: the device for `arecord`, usually `default`.
- **Speech threshold**: how loud the sound must be to count as speech. Raise it if background noise
  is taken for speech.
- **Shortcut**: click and press a new combination (Backspace removes it).

```toml
[voice]
whisper_url = "http://192.168.1.20:4488/transcribe"
llm_url = "http://192.168.1.20:8001/v1/chat/completions"
llm_model = "my-model"
ssh_host = "me@desktop"        # record on another computer, empty = here
audio_device = "default"
threshold = 500
auto_enter = false
shortcut = "Ctrl+Shift+M"

[colors]
voice_bar = "#1f7a4d"          # the tab bar's color in voice mode
```

## Root tabs

A tab turns red when the program in the foreground runs as root, e.g. after `su`, `sudo -i` or
during `sudo command`, and goes back when you leave root. zemterm checks every second which user
the foreground process has (through `/proc`), so it works without changes to the shell.

Logging in as root on other machines is recognized from the ssh command line: `ssh root@server`,
`ssh -l root server`, `ssh -o User=root server` and `ssh ssh://root@server`. Users that are only
set in `~/.ssh/config`, or `sudo`/`su` on the other machine, are not seen.
Turned off under Settings → "Red tab when it runs as root".

## Configuration

`~/.config/zemterm/zemterm.toml` (created when you save in Settings). Besides what is in the
dialog, single colors, the cursor shape, the window size and shortcuts can be set:

```toml
language = "sv"               # "en" (English) or "sv" (Swedish)
tab_bar_position = "bottom"   # "top" or "bottom"
ui_theme = "system"           # "system", "light" or "dark"
highlight_root = true         # red tab while it runs as root

[colors]
root_tab = "#c0392b"          # the color of root tabs

[[keybindings]]
keys = "Ctrl+T"
action = "new_tab"

[[keybindings]]
keys = "Shift+Left"
action = "none"               # remove a default binding
```

All actions are listed in the comment at the top of the configuration file.

`ui_theme` controls the tab bar, the menus and the dialogs (Settings → Appearance). `system`
follows the desktop's color scheme: KDE's `kdeglobals` (the colors are taken from there), otherwise
GTK's dark/light setting. If you change the color scheme in KDE, zemterm updates the next time the
window gets focus. The terminal's own colors are set separately under `[colors]`.

## Color schemes

Settings → Color scheme has the same schemes as Konsole ships with (Breeze, Solarized, White on
Black and more) plus Breeze with an all black background. The chosen scheme is written under
`[colors]`, so the colors can then be adjusted by hand; the list then shows "Custom colors". The
selection color and the color of root tabs are kept when you change scheme.

Your own Konsole schemes (`.colorscheme`) in `~/.local/share/konsole/` or `~/.local/share/zemterm/`
are added at the end of the list.

## Tests

Run `cargo test --workspace --locked` for unit tests. Run `cargo build --workspace --locked`
followed by `python3 tests/gui.py` to test the windows and agent together on a separate X11
display. The tests simulate ssh and microphone input. They require Linux, Python 3, Xvfb, xauth,
xwininfo, xclip, libXtst and a monospace font.

## Structure

| File | Contents |
|---|---|
| `main.rs` | event loop and application state |
| `tabs.rs`, `groups.rs`, `connect.rs` | windows, tabs, tab groups and reconnection |
| `commands.rs`, `mouse.rs`, `clipboard.rs`, `menus.rs` | shortcuts, mouse, clipboard and menu contents |
| `queue.rs` | bounded write queues for terminals and agent connections |
| `window.rs` | layout, rendering of the grid, tab bar, scrollbar |
| `session.rs`, `pty.rs` | shell process, PTY, reader/writer threads |
| `encoding.rs` | conversion between the PTY and UTF-8 |
| `font.rs` | font lookup (fontdb), rasterizing (swash), fallback fonts, glyph cache |
| `boxdraw.rs` | box drawing, block characters and powerline drawn exactly per cell |
| `menu.rs`, `dialog.rs`, `dialog/` | popup menus and dialogs |
| `lang.rs` | the language of the interface: every text in English and Swedish |
| `schemes.rs` | color schemes, reading Konsole's `.colorscheme` files |
| `remote.rs` | remote tabs: ssh commands, fetching tmux sessions, menus |
| `agent.rs`, `proto.rs` | `--connect`: the connection to the agent, installing it, the protocol |
| `upload.rs`, `inbox.rs` | pictures on the clipboard and dropped files are saved where the shell runs and pasted as a path |
| `screen.rs` | a terminal's screen, scrollback and modes as bytes, to show it again |
| `agent/` | `zemterm-agent`: the server that runs the terminals on the host and reads /proc there, and what ssh starts |
| `dictation.rs`, `voice.rs`, `http.rs` | voice mode: recording, speech detection, Whisper and LLM correction (the instructions in `dictation_prompt_*.txt`) |
| `actions.rs`, `input.rs` | shortcuts, key and mouse encoding (xterm) |

The terminal emulation (VT parser, grid, scrollback, selection) comes from `alacritty_terminal`.

## License

zemterm is licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT license ([LICENSE-MIT](LICENSE-MIT))

at your option. Unless you explicitly state otherwise, any contribution you submit for inclusion
in zemterm, as defined in the Apache-2.0 license, is licensed as above, without any additional
terms or conditions.
