# Oxide

A file explorer for Windows 11, written in Rust. It looks and works like
Windows File Explorer, and has a text and Markdown editor whose documents
open as tabs beside folders.

```powershell
cargo run --release
cargo run --release -- "C:\Windows"
cargo run --release -- --terminal "C:\Windows"
```

## Installer

```powershell
.\installer\build.ps1
```

builds the release and `target\installer\oxide-<version>-setup.exe` with
[Inno Setup 6](https://jrsoftware.org/isinfo.php). It installs for the
current user, without administrator rights, in `%LOCALAPPDATA%\Programs\Oxide`
with a Start menu entry. The C runtime is linked in (`.cargo/config.toml`),
so nothing else is needed but `7z.dll`, which goes beside `oxide.exe` (the
build puts it there). `installer/notices.py` writes the licences of
everything built into `oxide.exe` to `THIRD-PARTY-NOTICES.txt`, which is
installed beside it with `LICENSE.txt`. Uninstalling also removes Oxide's file type
registration.

## How it works

Oxide hosts the shell's own file view (`IExplorerBrowser`): the file list,
navigation pane, details and preview panes, status bar, thumbnails, drag and
drop and file operations are Windows components. Oxide itself supplies the
window, tabs, address bar, search, command bar, right-click menus, keyboard
handling, session handling and crash recovery.

It also adds check boxes to the file list. Every item has one. It shows while
the mouse is over the item and, checked, while the item is selected: in
Details and List in the place of the icon (there the mouse must be over the
icon), in the other views in the item's top left corner. A click on it adds
just that item to the selection or takes it out, and never opens it. Windows'
list can't show such boxes, so Oxide paints them into its picture and takes
the clicks on them; all other clicks are Windows' own, except that a middle
click opens the folder under the mouse in a tab behind.

| File | Purpose |
| --- | --- |
| `window.rs` | Window, tabs, navigation and command bars, keyboard, mouse |
| `tab.rs` | One hosted file view and its history |
| `boxes/mod.rs`, `pixels.rs` | The check boxes in the file view: where they are, painting them in, clicks on them; their pixels |
| `selection.rs` | The rules of selecting, without any Windows in them |
| `context.rs` | Right-click menus and the commands behind them |
| `ext.rs` | Menu entries from other apps, each queried on its own thread |
| `menu.rs`, `gfx.rs`, `theme.rs` | Menu windows, Direct2D painting, colours |
| `search.rs` | Search text to results folder |
| `dnd.rs` | Dropping on tabs and breadcrumbs |
| `session.rs` | The windows that were open, saved and brought back; log, crash recovery |
| `leave.rs` | Closing a window or all of Oxide: the dialog and the waiting |
| `extract/mod.rs`, `sevenzip.rs` | Extracting archives: the process that does it, its record, 7-Zip's library |
| `extract/panel.rs` | The extraction panel and the progress ring |
| `update/mod.rs`, `page.rs`, `notes.rs` | Looking for a new release and installing it, the "Update Available" tab, release notes from Markdown |
| `uia.rs` | Accessibility for the parts Oxide draws |
| `doc.rs`, `text.rs` | Editor tabs (RichEdit), encodings, line endings, Markdown styling |
| `spell.rs` | Suggestions and autocorrect from the Windows spell checker |
| `prefs.rs`, `settings.rs` | The Editor and File browsing pages of the Settings tab, and Oxide's own settings file |
| `assoc.rs` | File type registration, default-app check, New Tab verb, hand-over to a running window, web search |
| `jump.rs` | The taskbar button's right-click menu |
| `term/` | Terminal tabs: ConPTY and VT parsing (`alacritty_terminal`), Direct2D drawing, keys |
| `term/keep.rs`, `run.rs` | What a terminal keeps for the next start; the programs, folder and environment of a shell |
| `term/config.rs` | Windows Terminal's profiles, schemes and settings, with Oxide's layer on top |
| `term/pwsh.rs` | Installed and newest PowerShell, install and update through winget |
| `term/page.rs` | The Settings tab: its menu and the terminal pages |
| `taskman/page.rs`, `view.rs`, `table.rs`, `perf.rs`, `dialogs.rs` | The Task Manager tab: pages, columns, menus, graphs, dialogs |
| `taskman/proc.rs`, `hw.rs`, `lists.rs`, `nt.rs` | What it shows: processes, hardware, app history, startup apps, users, services |
| `taskman/actions.rs`, `tray.rs`, `mod.rs` | What it does to them, its notification icon, sampling and the single instance |

## Extract here (smart)

Right-clicking archives offers "Extract here (smart)", after the Files app,
for .zip .msix .appx .msixbundle .appxbundle .7z .rar .tar .mcpack .mcworld
.mrpack .jar .gz and .lzh. If everything in the archive is in one folder, or
is one file, that goes beside the archive; otherwise it goes into a new folder
named after the archive. Nothing is written over: a name that is taken gets
" (2)". Extracted files keep the archive's mark of the web.

- Each archive has a process of its own (`oxide.exe --extract`), up to four
  work at once, and they go on when the window closes. Their records are in
  `extract\` in the data folder; every window shows them. Finished ones are
  cleared when Oxide starts with no other window open.
- The panel takes the place of the details pane. It opens when an extraction
  starts and closes once all are done without an error. The Details button
  brings the pane back.
- The ring left of the Details button (in the tab strip for tabs without a
  command bar) shows overall progress by size and, inside, the archive that is
  furthest. It stays while anything is listed; clicking it shows or hides the
  panel.
- The X of a running extraction cancels it. Files already extracted stay, the
  unfinished one is deleted.

`assets/7z.dll` is 7-Zip 26.00's library by Igor Pavlov (GNU LGPL, with the
unRAR restriction: `assets/7z-license.txt`).

## App icon menu

Clicking the Oxide icon in front of the first tab offers a new window of each
kind: File Explorer, Terminal (the default profile), Text document, Task
Manager and Settings. The window opens with that one tab. There is still only
one Task Manager: if a window already has it, that window comes forward.
"Exit Oxide" closes every window; all of them come back at the next start.

## Closing and starting again

Oxide starts with every window that was open when it was last closed, each
with its place and tabs. Opening a file or folder shows that as well. Every
window is a process with a file of its own in `open\` in the data folder.

- Closing one of several windows closes it for good. Closing the last window,
  or "Exit Oxide", closes Oxide, and what was open comes back.
- If there are unsaved changes, one dialog lists the files with their first
  lines and where each would be saved. Ticked files are saved; the button
  says what happens to the others: discard them, or keep them for later.
- A document without a name is offered one from its first words, in Documents.
  Without any words a name has to be chosen before it can be saved.
- Unsaved changes are written to `docs\` in the data folder every second.
  Windows shutting down, a crash or an update keep them without asking.
- If a file was changed by another program while its unsaved changes waited,
  Oxide says so and asks before it saves over the file.
- "When Oxide starts" in Settings can be set to start fresh. Unsaved changes
  come back even then.

With `OXIDE_DATA_DIR` set, Oxide keeps everything in that folder and leaves
file types and the taskbar menu alone, for tests and trials.

## Updates

An installed Oxide asks GitHub for the newest release when it starts (unless
the last answer is less than an hour old) and once a day while it runs. A new
one shows a red "Update Available" tab at the right edge in every window. It
never comes forward by itself.

- The tab shows the release's notes and the Update button, which downloads
  the installer, checks it against the SHA-256 on GitHub and runs it. Every
  window closes for that and opens again as it was. If the installer fails,
  the old version comes back and says so.
- Unsaved changes are kept without asking. If programs run in terminals, Oxide
  asks whether to end them or wait. It waits for archives being extracted.
- Closing the tab hides it in every window until Oxide starts again; "Skip
  this version" hides it until there is a newer one.
- Settings, About has the version, "Check now" and the switch for automatic
  checks.

Copies that weren't installed check only when asked to, but for
`OXIDE_UPDATE_CHECK=1`. `OXIDE_UPDATE_URL` takes the place of GitHub's address
for the newest release. Both are meant for testing. Why it works this way is
in [docs/adr/0001-updates.md](docs/adr/0001-updates.md).

## Taskbar menu

Right-clicking Oxide's taskbar button offers New files, New note, New terminal
and Task Manager. Each opens as a tab of the most recently active window, or in
a new window if none is open. The Task Manager is the exception: if a window
already has it, that window comes forward. Oxide writes the menu each time a
window opens, so it appears after the first start. The entries run:

```powershell
oxide.exe --tab oxide:home       # also oxide:note, oxide:terminal, oxide:taskmgr
oxide.exe --tab "C:\Windows"     # any folder works too
```

Windows running as administrator don't take tabs from ones that aren't.

## Editor and settings

```powershell
oxide.exe notes.txt          # opens in a tab of the newest window (Settings: Opening files)
oxide.exe --tab notes.md     # always a tab of the newest window
oxide.exe --new-window --new # a window with an empty document
oxide.exe --settings         # the Settings tab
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
- "Search the web" and "Define" use the default browser's own engine
  (Firefox `-search`, Chromium browsers `"? words"`), or the engine chosen in
  Settings.
- Settings live in `settings.txt` in the data folder. File browsing settings
  are Oxide's own; Explorer's settings are never read or written. Those the
  hosted view can use (hidden and protected files, single click,
  full path in the title, opening folders in a new window, start folder,
  resetting folder views) take effect; the others are kept and say so.

## Terminal

Oxide has Windows Terminal's tabs built in. The caret beside "+" opens
Windows Terminal's dropdown: every profile, then a File Explorer tab, a text
document in Oxide's editor and Settings (Ctrl+,). "Open in Terminal" in a
folder's menu, and `cmd`, `powershell`, `pwsh`, `wsl`, `bash` or `wt` typed
in the address bar, open a terminal tab in that folder. Terminal tabs take
Windows Terminal's key bindings (Ctrl+Shift+T, Ctrl+Shift+1..9,
Ctrl+Shift+C/V, Ctrl+Alt+1..9 ...).

Profiles are read the way Windows Terminal reads them: its built-in profiles,
the generated ones (PowerShell 7, WSL distributions, Visual Studio shells),
fragments, then the user's `settings.json` from the Windows Terminal package.
Oxide never writes that file. What is changed on the Settings tab's terminal
pages goes to `terminal.json` in Oxide's folder, which has the same layout
and is laid over it. The PowerShell page compares the installed PowerShell 7
with the newest release on GitHub and installs or updates it with winget in a
terminal tab.

Terminals that were open come back with their text, their folder and, for
cmd and PowerShell, the environment variables that were changed in them. The
shell is a new one, so its own variables, functions and aliases are gone.

- PowerShell, Git Bash and WSL tell their folder through a prompt hook, which
  Oxide passes when it starts them. No profile file is changed, and a profile
  with a command of its own in its command line is left as it is.
- Text and environment are in `terms\` in the data folder, encrypted for the
  Windows account and saved every ten seconds. Closing a tab deletes its file.
  "Restore terminal contents" on the Startup page turns this off.
- Closing a tab, a window or Oxide while programs run in terminals asks first
  and names them. For a window or all of Oxide each tab can be closed or
  waited for; a bar at the bottom shows what Oxide waits for. In WSL only
  programs that take the whole screen are noticed.

`assets/terminal-defaults.json` holds Windows Terminal's built-in profiles and
colour schemes, from its `defaults.json` (MIT licence, Copyright (c) Microsoft
Corporation). The icons are drawn by `assets/icon.py`.

### Oxide as the default terminal (experimental)

"Use Oxide as the default terminal" on the Settings tab's Startup page makes
programs that would open a console window open a tab in the newest Oxide window
instead, or in a new window if none is open. The page checks whether Windows
hands consoles to this copy of Oxide; if not, it says who has them and offers
"Make default". That writes a class under `HKCU\Software\Classes\CLSID` and the
two values in `HKCU\Console\%%Startup`. Turning the setting off, or
uninstalling, puts back what was there before.

- Windows Terminal 1.22 or newer must be installed: its console host does the
  handing over.
- These tabs don't come back at the next start. If no window is open, the last
  session waits until you start Oxide while none is.
- Programs run as administrator, hidden or minimized consoles, and anything
  that starts `wt.exe` itself don't come to Oxide.
- Windows' own list of terminals doesn't show Oxide, and saving Windows
  Terminal's settings can reset the choice. The Startup page then warns again.

`cargo build`, then `cargo run --example handoff_client -- --check`, tests the
handover without touching these settings. How it works is in
[docs/research/default-terminal.md](docs/research/default-terminal.md).

## Task Manager

"Task Manager" in the "+" dropdown opens a copy of Windows' Task Manager as a
tab: Processes, Performance, App history, Startup apps, Users, Details and
Services, with their columns, groups, sort orders and right-click menus.
There is one for all Oxide windows; opening it again brings its tab forward.

```powershell
oxide.exe --taskmgr
oxide.exe "oxide:taskmgr|details"   # processes performance history startup users details services
```

Its settings are the Task Manager page of the Settings tab. The app theme there
is Oxide's own; the rest is in `settings.txt` under `task.`. Without
administrator rights some figures, and actions on other accounts' processes,
aren't available; "Run as administrator" reopens the tab in an elevated window.

## Stability

- Every window is its own process.
- If a window crashes after running for 10 seconds, its tabs reopen in a new one.
- App extensions run in their own host process when they offer one.
- State and `oxide.log` are in `%LOCALAPPDATA%\Oxide`.

`OXIDE_DATA_DIR` moves that folder and `OXIDE_THEME=dark|light` overrides the
theme; both are meant for testing. `OXIDE_HANDOFF_TEST` keeps the default
terminal away from the real settings, as the handoff checks do.

What was taken from the real Explorer, and what differs, is in
[docs/evidence.md](docs/evidence.md).

## Licence

MIT, see [LICENSE](LICENSE). What is built into Oxide keeps its own licences,
listed in the `THIRD-PARTY-NOTICES.txt` beside an installed copy.
