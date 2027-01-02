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

### Hover and selection highlights in the hosted file view

- The items are drawn by the `DirectUIHWND` inside the view's own window
  (`SHELLDLL_DefView`), with visual styles looked up through that outer window.
- Cause of the missing highlights: Oxide gave the outer window a theme name
  (`SetWindowTheme`, `DarkMode_Explorer`) in dark theme, and `Explorer` after a
  change to light. With any name there (also `ItemsView`, `DarkMode_ItemsView`,
  `DarkMode`) the view draws no hover, selection, column lines or sort arrow.
  Naming the inner window has no effect. Explorer names neither.
- Fix: leave both alone. A new view takes its colours from the process's theme
  (`apply_process`), scroll bars included.
- A view keeps the colours it was made with. After a theme change
  `Theme::recolour_views` sets uxtheme's "may be dark" mark on its windows
  (ordinal 133, undocumented; views made in light theme lack it), then sends
  `WM_SETTINGCHANGE` ("ImmersiveColorSet") and `WM_THEMECHANGED`. Views share
  colours: telling one tab after another left a white list with dark theme
  text in the first, so all tabs take each step together.
- Checked with captures in all eight views, in both themes and after changing
  between them. Dark greys equal Explorer's: 0x50 with the focus, 0x33 without.
  Windows was in dark mode; light mode was simulated with a private registry
  hive for the test process only. Explorer in light mode was not compared.

### Check boxes painted into the hosted file view

- `IFolderView::GetItemPosition` does not say where items are (`E_NOTIMPL`). The
  `DirectUIHWND` puts pixels on its window only in `WM_PAINT`, with one copy from
  memory. So `boxes.rs` takes that message, has the view draw into memory
  (`WM_PRINTCLIENT`), adds the boxes and copies once: no frame lacks them.
- Where items are comes from the view's accessible objects, found by role, as
  group headings can be selected too. The object from `WM_GETOBJECT` itself:
  `AccessibleObjectFromWindow` wraps it, at 90 us an item. Only the selected
  items (`accSelection`; it has those in sight) and the one under the mouse
  (`accHitTest`) are asked, not all: listing all took most of the time. In
  folded groups items keep old places, so with groups each is asked for its
  state too, 4 to 6 us. Compared with asking every item its place and state at
  every paint: no difference for 1.1 million items read, in all
  eight views, both themes, grouped or not.
- In the six views other than Details and List the box is 3 pixels inside the
  item's top left corner; in Small icons, where an item is less than two boxes
  high, at the height of the icon. It hides about an eighth of a square
  picture in Tiles, less in Medium icons, and nothing in Small icons and Content.
  An empty one is filled with the item's background, as its outline alone would
  be lost on a picture. The mouse brings it out from all over the item, just
  where Windows highlights it.
- The icon is at the left of a Details row whatever the first column is; its
  place is found from the first text. Windows' row colour just left of the icon
  covers it, as it is clear of the box for renaming.
- During a drag-selection its outline goes on over the boxes; the boxes do not
  get its tint. Windows slides the list on Page Up, Page Down and when a group
  folds; that is lost, the last picture comes at once.
- Without places, memory or a drawing, Windows paints the view itself. Each was
  forced to fail: the window then equals one without boxes, pixel for pixel.
- Nothing selected and no mouse: items are not asked. Median repaint in ms,
  10,000 items all selected, without -> with boxes; with none selected the
  difference is within the noise, about 0.5 ms:

  | | 1300 x 850 | 2500 x 1350 |
  | --- | --- | --- |
  | Extra large icons | 2.2 -> 2.2 | 6.3 -> 7.0 |
  | Large icons | 4.3 -> 4.5 | 14.7 -> 16.2 |
  | Medium icons | 9.0 -> 9.6 | 28.5 -> 31.9 |
  | Small icons | 3.4 -> 3.6 | 12.2 -> 13.6 |
  | List | 7.0 -> 7.4 | 24.8 -> 26.6 |
  | Details | 3.1 -> 3.1 | 5.7 -> 5.8 |
  | Tiles | 2.5 -> 2.7 | 13.2 -> 14.6 |
  | Content | 2.3 -> 2.5 | 5.6 -> 5.9 |

  Until #20 the boxes were added in a copy of the whole picture, and List at
  2500 x 1350, 580 items, took 23 -> 29 ms. Now only the columns that boxes
  stand in are copied there and back. Times vary with what else the PC does: a
  second run had +3.0 ms for both List and Medium icons at 2500 x 1350.
- A box under a resting mouse was missing once in the prototype. Likely cause:
  the view moves items while it draws, so the box belongs outside the painted
  part. That is painted again now (`left_wrong`); the fault did not come back
  with or without it, so this is not proven.
- Shift+click with nothing clicked before selects from the first item, and
  Ctrl+Shift+click adds the range (seen in the hosted view).
- Windows' own check boxes: in Oxide up to 0.2.0 the "Show" entry was forgotten
  on leaving the folder, and the switch in Settings showed none. Both flags are
  cleared on every navigation, so Explorer's option could show them in an open
  view until then at most. That is from the code; the option was not changed.
- Not checked: a display scale other than 100% (only simulated: box size and
  place), a list scrolled to the side in the views with the box in the corner,
  a real mouse, pen or finger (messages were posted), a screen reader
  (the UI Automation tree is the same with and without boxes).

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

## The Task Manager tab

Studied in Task Manager 10.0.26100.10248 (`Taskmgr.exe`, SHA-256
`a582d5de...58f7`). Nothing was copied but texts, layout and behaviour; the
glyphs are from the system's icon font.

| File | Facts | REA evidence ID starts with |
| --- | --- | --- |
| Taskmgr.exe.mui | menus, strings | `ev_9ac274c0` |
| Taskmgr.exe | resources | `ev_7b8af51a` |
| Taskmgr.exe.mun | resources | `ev_46088708` |
| Taskmgr.exe | imports | `ev_0018cef6` |
| TaskManagerDataLayer.dll | imports | `ev_e0e2c439` |

### Observed

- Every right-click menu, with order, texts and access keys, from the menu
  resources; column names and page texts from the strings and from the `.pri`
  files in `SystemResources\Windows.UI.TaskManager`.
- App history comes from `SruQueryStats` in `srumapi.dll`.
- Live kernel dumps: `NtSystemDebugControl` class 0x25, version 2, bug check
  0x161; flags 4 (user pages), 8 (abort if memory is short), 0x10 (selective),
  read from the instructions at 0x14017bea0 to 0x14017bf7e.

### Inferred

- Which menu entries are hidden or greyed when, how child processes are
  grouped under an app, and that "Minimize on use" is on by default.
- "Power usage" is Oxide's own estimate from processor, disk and graphics use.

### Unknown or not checked

- Creating a live kernel dump, signing users off, disconnecting them, stopping
  services and changing startup apps were written but not run.
- Startup impact needs administrator rights to read; unelevated it says
  "Not measured".
- "Enterprise context" is always empty.
- The resources also name a Home and an Agents page, which this version of
  Windows does not show. Oxide leaves them out.

### Known differences

- "Provide feedback" opens Feedback Hub without the process filled in.
- "Always on top" holds while the Task Manager is the tab in front.

## Extract here (smart)

From the source of the Files app, tag v4.4 (github.com/files-community/Files,
MIT licence); version 4.4.0.0 was installed. Nothing had to be decompiled.

### Observed

- The entry's label, the archive types it is offered for, and that all
  selected items have to be such files.
- "Smart": one top-level name, whether a folder or a single file, goes to the
  archive's folder; anything else into a folder with the archive's name.
- The card: file name, "x of y processed", expandable, speed over percent as
  the graph with a line at the current speed.
- It extracts with 7-Zip 26.00. `assets/7z.dll` is the `7z64.dll` in the
  source, the same file as in the installed package: SHA-256
  `bbd705e3b58ca7677c1e9e67473f166a6712da034dcb567d571fbb67507a443f`.

### Known differences

- Several archives are extracted at the same time, not one after another.
- An existing folder or file is never written over.
- An archive with a path that leads out of the folder is refused.
- There is no Ctrl+Shift+E.

### Unknown or not checked

- .rar, .lzh and .7z with a password: no samples to try. They go through the
  same library.
