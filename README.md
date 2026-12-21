# Oxide

A file explorer for Windows 11, written in Rust. It looks and works like
Windows File Explorer.

```powershell
cargo run --release
cargo run --release -- "C:\Windows"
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

## Stability

- Every window is its own process.
- If a window crashes after running for 10 seconds, its tabs reopen in a new one.
- App extensions run in their own host process when they offer one.
- State and `oxide.log` are in `%LOCALAPPDATA%\Oxide`.

`OXIDE_DATA_DIR` moves that folder and `OXIDE_THEME=dark|light` overrides the
theme; both are meant for testing.

What was taken from the real Explorer, and what differs, is in
[docs/evidence.md](docs/evidence.md).
