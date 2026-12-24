# What Oxide is based on

Observed on Windows 11 build 26300, December 2026, in two ways: static
inspection with REA 7.2.0 (imports and resources; nothing was decompiled) and
the accessibility tree and screenshots of a running Explorer window.

## Static evidence

| File | Facts | REA evidence ID starts with |
| --- | --- | --- |
| explorer.exe | imports | `ev_f31a0c80` |
| ExplorerFrame.dll | imports | `ev_7ecaa8fb` |
| FileExplorerExtensions.dll | imports | `ev_324f1c67` |
| ExplorerFrame.dll.mui | menus, strings | `ev_9254843d` |
| shell32.dll.mui | file view menus and command IDs | `ev_8ccdda4f` |
| windows.storage.dll.mui | strings | `ev_2ed7abbf` |

- `tab.rs` `cmd`: file view command IDs from the shell32 menu resources.
- `context.rs`: handler class IDs (Compress to, Send to My Phone, Share) from
  the registry's CommandStore.
- `ext.rs`: packaged verbs come from each package's `AppxManifest.xml`. Packages
  with an external location keep it in `%ProgramFiles%\WindowsApps\<package>`.

### Windows Terminal 1.25.3521.0

| File | Facts | REA evidence ID starts with |
| --- | --- | --- |
| package folder | file inventory | `ev_82ef0419` |
| TerminalConnection.dll | imports (ConPTY) | `ev_2029acdc` |
| WindowsTerminalShellExt.dll | exports (COM server) | `ev_26f75315` |

- `AppxManifest.xml`: the "Open in Terminal" verb `OpenTerminalHere`, class
  `{9f156763-7844-4dc4-b2b1-901f640f5155}`, for `Directory` and
  `Directory\Background`. `context.rs` leaves it out and adds its own entry.
- `defaults.json`: built-in profiles, colour schemes and key bindings
  (`assets/terminal-defaults.json`, `window.rs` `terminal_key`).
- `resources.pri`: the names and order of the settings pages (Startup,
  Interaction, Color schemes, Actions, Profiles, Open JSON file) and of their
  settings.
- Profile GUIDs are version 5 UUIDs over the UTF-16LE name: namespace
  `{2bde4a90-d05f-401c-9492-e40884ead1d8}` for the built-in ones, and for
  generated ones a namespace made from `{f65ddb7e-706b-4499-8a50-40313caf510a}`
  and the generator's name. Checked against the GUIDs in a real
  `settings.json` (`config.rs` tests).

## Observed in the running Explorer

- Layout at 100% scale: 40 px tab strip, 48 px navigation row, 46 px command
  row, content from y = 136; button positions as in `window.rs`.
- Order and names of the right-click entries for files, folders, ZIP files,
  pictures and the folder background; command bar menus.

## Found while testing Oxide

- The "Share with" handler `{9ad244df-e071-4b65-b741-2a4c5f52bf32}` crashes with
  an access violation outside explorer.exe. Oxide opens the share sheet instead.
- Activating a hosted view while it navigates crashes ExplorerFrame. Oxide
  delays focus changes until the current message is done (`focus_soon`).
- `IConditionFactory::Resolve` on a separate `ConditionFactory` overflows the
  stack for parsed queries; the parser result's own `Resolve` works.
- `search-ms:` addresses parse, but the hosted browser refuses to navigate to
  them. Oxide uses `ISearchFolderItemFactory`.

## Known differences from Explorer

- Right-clicking in the navigation pane shows the classic menu.
- No "AI actions" entry for pictures.
- "Show" has no "Compact view" entry.
- "Pin" entries do not change to "Unpin"; the classic menu has it.
- "Open in new window" from the classic menu opens Explorer, not Oxide.
- The navigation pane highlights only the exact folder, not the drive it is on.
- Oxide does not register itself as the default handler for folders.

## The editor and settings page

Studied in the Windows text editor 11.2609.11.0 and the Folder Options dialog,
through UI Automation (REA `observe_native_ui`/`capture_native_ui_scenario`)
and the editor's package manifest. Only behaviour and layout were copied: no
names, icons or assets.

- Editor: tab strip with "Add New Tab"; a File, Edit, View menu row; a
  Markdown toolbar (Headings, Lists, Bold Ctrl+B, Italic Ctrl+I,
  Strikethrough Ctrl+Shift+X, Link Ctrl+K, Table, Clear formatting
  Ctrl+Space); a status bar with line and column, characters, file kind, zoom,
  line endings and encoding.
- Settings page sections: Appearance (App theme), Text formatting (Font,
  Word wrap, Formatting), Opening files (where files open, what happens at
  start, recent files), Spelling (per-type spell check, Autocorrect), About.
  The vendor's AI "Writing tools" section is left out; a "Web search" section
  and a "Default app" entry take its place.
- Folder Options: General, View (21 Files and folders entries, 6 Navigation
  pane entries) and Search pages, mirrored in File browsing.
- The vendor's editor reaches Explorer's compact context menu through a
  packaged `IExplorerCommand` (`desktop4:FileExplorerContextMenus`). Oxide is
  not packaged, so its "New Tab" verb is a classic static verb with
  `Position=Top`. `SHAssocEnumHandlers` showed that a second ProgID with the
  same executable does not add a second "Open with" entry.

### Known differences from the vendor's editor

- Markdown's formatted view styles the text in place and hides markers except
  on the caret's line; it is not a separate rendered view.
- No AI features, no account, no "What's new".
- Printing prints plain text.

## Known differences from Windows Terminal

- No split panes, search (Ctrl+Shift+F), command palette, themes or
  appearance settings beyond fonts, colours, cursor and padding.
- Oxide is not offered as the default terminal application; consoles that
  other programs start still open in Windows Terminal or conhost.
- "Open in Terminal" from the classic menu ("Show more options") opens
  Windows Terminal.
- Visual Studio profiles appear only if `vswhere` finds an installation.
