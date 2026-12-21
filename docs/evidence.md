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
