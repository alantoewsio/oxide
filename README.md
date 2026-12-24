# Oxide

A file explorer for Windows 11, written in Rust. It looks and works like
Windows File Explorer.

```powershell
cargo run --release
cargo run --release -- "C:\Windows"
cargo run --release -- --terminal "C:\Windows"
```

## How it works

Oxide hosts the shell's own file view (`IExplorerBrowser`): the file list,
navigation pane, details and preview panes, status bar, thumbnails, drag and
drop and file operations are Windows components. Oxide itself supplies the
window, tabs, address bar, search, command bar, right-click menus, keyboard
handling, session handling and crash recovery.

| File | Purpose |
| --- | --- |
| `window.rs` | Window, tabs, navigation and command bars, keyboard, mouse |
| `tab.rs` | One hosted file view and its history |
| `context.rs` | Right-click menus and the commands behind them |
| `ext.rs` | Menu entries from other apps, each queried on its own thread |
| `menu.rs`, `gfx.rs`, `theme.rs` | Menu windows, Direct2D painting, colours |
| `search.rs` | Search text to results folder |
| `dnd.rs` | Dropping on tabs and breadcrumbs |
| `session.rs` | Saved state, log, crash recovery |
| `uia.rs` | Accessibility for the parts Oxide draws |
| `term/` | Terminal tabs: ConPTY and VT parsing (`alacritty_terminal`), Direct2D drawing, keys |
| `term/config.rs` | Windows Terminal's profiles, schemes and settings, with Oxide's layer on top |
| `term/pwsh.rs` | Installed and newest PowerShell, install and update through winget |
| `settings.rs` | The Settings tab |

## Terminal

Oxide has Windows Terminal's tabs built in. The caret beside "+" opens
Windows Terminal's dropdown: every profile, then a File Explorer tab, a text
document (Explorer's New > Text Document in the current folder, otherwise
Notepad) and Settings (Ctrl+,). "Open in Terminal" in a folder's menu, and
`cmd`, `powershell`, `pwsh`, `wsl`, `bash` or `wt` typed in the address bar,
open a terminal tab in that folder. Terminal tabs take Windows Terminal's key
bindings (Ctrl+Shift+T, Ctrl+Shift+1..9, Ctrl+Shift+C/V, Ctrl+Alt+1..9 ...).

Profiles are read the way Windows Terminal reads them: its built-in profiles,
the generated ones (PowerShell 7, WSL distributions, Visual Studio shells),
fragments, then the user's `settings.json` from the Windows Terminal package.
Oxide never writes that file. What is changed on the Settings tab goes to
`terminal.json` in Oxide's folder, which has the same layout and is laid over
it. The Settings tab's PowerShell page compares the installed PowerShell 7
with the newest release on GitHub and installs or updates it with winget in a
terminal tab.

`assets/terminal-defaults.json` holds Windows Terminal's built-in profiles and
colour schemes, from its `defaults.json` (MIT licence, Copyright (c) Microsoft
Corporation). The icons are drawn by `assets/icon.py` and
`assets/terminal_icon.py`.

## Stability

- Every window is its own process.
- If a window crashes after running for 10 seconds, its tabs reopen in a new one.
- App extensions run in their own host process when they offer one.
- State and `oxide.log` are in `%LOCALAPPDATA%\Oxide`.

`OXIDE_DATA_DIR` moves that folder and `OXIDE_THEME=dark|light` overrides the
theme; both are meant for testing.

What was taken from the real Explorer, and what differs, is in
[docs/evidence.md](docs/evidence.md).
