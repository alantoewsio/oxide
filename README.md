# Oxide

A file explorer for Windows 11, written in Rust. It looks and works like
Windows File Explorer, and has a text and Markdown editor whose documents
open as tabs beside folders.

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
| `doc.rs`, `text.rs` | Editor tabs (RichEdit), encodings, line endings, Markdown styling |
| `spell.rs` | Suggestions and autocorrect from the Windows spell checker |
| `prefs.rs`, `settings.rs` | Settings page (Editor, File browsing) and Oxide's own settings file |
| `assoc.rs` | File type registration, default-app check, New Tab verb, hand-over to a running window, web search |

## Editor and settings

```powershell
oxide.exe notes.txt          # opens in a tab of the newest window (Settings: Opening files)
oxide.exe --tab notes.md     # always a tab of the newest window
oxide.exe --new-window --new # a window with an empty document
oxide.exe --settings         # the settings page
oxide.exe --register         # register for .txt, .md and the rest, for this user (HKCU)
oxide.exe --unregister
oxide.exe --assoc-report     # handlers Windows lists, written to assoc-report.txt
```

- Registered types: .txt .log .ini .inf .ps1 .psd1 .psm1 .scp .wtx .md
  .markdown. Any other file opens through "Open in new tab" in the file
  menu; files that don't look like text are asked about first.
- After each new build Oxide refreshes its registration once and, if another
  app opens .txt or .md, offers Windows' Default apps page. It never writes
  the UserChoice keys.
- "New Tab" is the first entry of the classic context menu ("Show more
  options") for registered types. Windows 11's compact menu and the
  "Open with" submenu can't be given that entry by an unpackaged app: the
  compact menu takes only packaged `IExplorerCommand` handlers, and
  "Open with" lists one entry per program, in an order Windows decides.
- Unsaved work is kept in `docs\` in the data folder every second. With
  "Continue previous session" a new window brings back what closed or crashed
  windows left.
- "Search the web" and "Define" use the default browser's own engine
  (Firefox `-search`, Chromium browsers `"? words"`), or the engine chosen in
  Settings.
- Settings live in `settings.txt` in the data folder. File browsing settings
  are Oxide's own; Explorer's settings are never read or written. Those the
  hosted view can use (hidden and protected files, single click, check boxes,
  full path in the title, opening folders in a new window, start folder,
  resetting folder views) take effect; the others are kept and say so.

## Stability

- Every window is its own process.
- If a window crashes after running for 10 seconds, its tabs reopen in a new one.
- App extensions run in their own host process when they offer one.
- State and `oxide.log` are in `%LOCALAPPDATA%\Oxide`.

`OXIDE_DATA_DIR` moves that folder and `OXIDE_THEME=dark|light` overrides the
theme; both are meant for testing.

What was taken from the real Explorer, and what differs, is in
[docs/evidence.md](docs/evidence.md).
