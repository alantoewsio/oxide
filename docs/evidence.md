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
  memory. So `boxes/mod.rs` takes that message, has the view draw into memory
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
- Against Oxide before this work (commit 9f11d88), 10,000 items, in turns on the
  same PC: median ms from the action to the end of its last paint. A wheel step
  with nothing, every third item and all selected; hover, clear and the change
  to the view from another one with all selected; select all from every third.

  | | Wheel, none | Wheel, some | Wheel, all | Hover | Select all | Clear | Change to it |
  | --- | --- | --- | --- | --- | --- | --- | --- |
  | 1300 x 850 | | | | | | | |
  | Extra large icons | 36.2 -> 25.7 | 7.0 -> 8.2 | 7.5 -> 9.5 | 0.9 -> 1.2 | 11.9 -> 13.9 | 4.7 -> 5.5 | 54.0 -> 56.5 |
  | Large icons | 29.6 -> 29.1 | 19.4 -> 19.5 | 20.4 -> 20.2 | 1.0 -> 1.4 | 17.7 -> 16.5 | 7.5 -> 8.2 | 74.0 -> 74.2 |
  | Medium icons | 39.4 -> 35.0 | 23.4 -> 23.2 | 24.0 -> 24.7 | 1.0 -> 1.7 | 23.2 -> 24.0 | 14.7 -> 14.2 | 97.9 -> 94.7 |
  | Small icons | 10.8 -> 12.2 | 10.8 -> 10.4 | 10.9 -> 11.2 | 0.9 -> 1.5 | 15.7 -> 15.4 | 7.1 -> 7.1 | 75.2 -> 77.7 |
  | List | 47.5 -> 44.8 | 16.4 -> 16.3 | 17.8 -> 18.7 | 1.0 -> 1.8 | 23.6 -> 23.3 | 14.1 -> 14.0 | 105.5 -> 106.3 |
  | Details | 9.0 -> 10.0 | 8.9 -> 9.1 | 9.1 -> 8.8 | 1.0 -> 1.4 | 13.7 -> 15.8 | 6.1 -> 6.2 | 64.6 -> 61.8 |
  | Tiles | 10.8 -> 11.0 | 10.1 -> 11.4 | 10.3 -> 11.8 | 0.9 -> 1.4 | 14.1 -> 15.8 | 7.0 -> 7.0 | 78.3 -> 79.4 |
  | Content | 9.9 -> 9.4 | 7.8 -> 7.8 | 7.3 -> 8.8 | 1.2 -> 1.5 | 14.0 -> 13.6 | 5.1 -> 5.3 | 64.4 -> 61.3 |
  | 2500 x 1350 | | | | | | | |
  | Large icons | 42.3 -> 37.4 | 43.5 -> 43.0 | 51.6 -> 49.5 | 1.0 -> 2.0 | 33.3 -> 33.8 | 23.4 -> 23.2 | 145.0 -> 142.0 |
  | Medium icons | 67.9 -> 63.1 | 66.9 -> 66.2 | 72.8 -> 67.8 | 1.0 -> 2.7 | 66.8 -> 62.3 | 53.4 -> 49.4 | 226.3 -> 226.6 |
  | List | 73.6 -> 76.5 | 48.5 -> 48.1 | 56.1 -> 51.0 | 1.1 -> 3.4 | 58.0 -> 56.9 | 45.6 -> 44.6 | 241.4 -> 242.6 |
  | Details | 14.5 -> 13.4 | 13.7 -> 13.1 | 13.7 -> 13.1 | 0.9 -> 1.4 | 16.5 -> 18.0 | 9.2 -> 8.5 | 82.4 -> 80.1 |

  18 samples for wheel and hover, 6 for the rest. That is few: differences of
  up to 10 ms came and went between runs. What looked slower by 4 ms or more was
  timed again with 30 to 60 samples; the table has those figures. Nothing in it
  is slower by more than 3 ms. Hover always is, by 0.3 to 2.3 ms. "Wheel, none"
  comes first in each run, so some of its times include loading icons.
- Changing to List with all selected painted twice, 10.8 ms more at 2500 x 1350:
  old boxes behind the scroll bar that came with List counted as left over. They
  no longer do.
- The view is not asked how many items are selected (`ItemCount`): with every
  third of 10,000 selected, the first answer after scrolling took 9 ms, in each
  paint. `accSelection` tells it in microseconds.
- A part of the list off the screen can't be painted. Boxes there are not noted
  as shown, or the next change would paint all of the list a second time.
- A box under a resting mouse was missing once in the prototype. Likely cause:
  the view moves items while it draws, so the box belongs outside the painted
  part. That is painted again now (`left_wrong`); the fault did not come back
  with or without it, so this is not proven.
- Shift+click with nothing clicked before selects from the first item, and
  Ctrl+Shift+click adds the range (seen in the hosted view).
- Windows' own check boxes: in Oxide up to 0.2.0 the "Show" entry was forgotten
  on leaving the folder, and the switch in Settings showed none. Both flags are
  cleared on every navigation, and again after a refresh and an announced change
  of settings, as the view then reads Explorer's option anew. Tested with the
  option on in a private registry hive for the test process: before, each of
  these brought Windows' own boxes back until the next navigation.
- Once a drag ends, Windows highlights the item under the mouse before it moves
  again; the release tells `boxes/mod.rs` the place, so the empty box comes with it.
- Middle click: the view itself opens a folder in place when the middle button
  goes down, also in commit 9f11d88. Oxide opened a tab besides, after a made-up
  left click, which on a box only toggled it. Now Oxide keeps the press from the
  view, selects the item under the mouse through its accessible object and opens
  only that folder, wherever on the item the click lands.
- Two quick clicks that start on a box both belong to the box. Before, the
  second went to Windows: the other checked items were lost, and with
  single-click opening the item opened.
- A click on the name of a selected item starts renaming after the double-click
  time, and a click on a box in between did not stop that, as Windows never saw
  it. Passing Windows a Ctrl+click on the item does stop it.
- Languages written from right to left: the `SHELLDLL_DefView` is mirrored but the
  `DirectUIHWND` in it is not, so Windows mirrors the items' places itself.
  Boxes stood in wrong places in Details; they are mirrored now. Seen with
  `SetProcessDefaultLayout` only, not with Windows in such a language.
- Touch and pen: the view takes the `WM_POINTER` messages itself and makes no mouse
  messages of them, so the boxes do not see a tap. Injecting touch fails on the
  invisible desktop, and made-up pointers did nothing even on an item's name.
  What a tap on a box does is therefore unknown.
- High contrast: nothing in Oxide uses the system's high contrast colours, the
  boxes included. By calculation, the outline of an empty box has a contrast of
  3.2:1 on black and 2:1 on white. Not looked at in such a theme.

### The check of highlights and check boxes before release

On an invisible desktop of its own, with posted messages, in all eight views and
in light and dark (Windows itself in dark mode). Pictures of the window were
compared with Windows' own selection colours, and each reading of the selected
items with the state of every item.

- Scrolling (wheel, scroll bar, keys), sorting, grouping, folding, resizing and
  changes by another program, 10,000 items: 52,901 frames, 1,258,703 boxes, none
  wrong. With single-click opening, fewer scenes: 2,767 frames, none wrong.
  Every view changed to every other one: 908 frames, none wrong.
- Also passed: clicks on boxes, rename in place, navigating, tabs, search results,
  drag-select, files dragged in, panes switched on and off and dragged wider,
  columns set to other widths, minimized, maximized, two windows, a window partly off
  the screen, a list scrolled to the side.
- A change of theme, or of any other setting, used to clear the selection (also
  before this work): Oxide refreshed every folder. It now does so only when hidden
  or protected files are to show or to go.
- 50,000 repaints and 120 navigations: memory and handles do not grow. A view
  destroyed while it paints does no harm. Destroying and making a view anew inside
  one of its own messages crashes Oxide, without the boxes too; Oxide does
  not do that.
- 125, 150 and 200%: simulated by telling the process so. Box size, place and
  clicks were right. All monitors here are at 100%.
- Not checked: a real second display scale or moving between two, a real mouse,
  pen or finger, a screen reader (the UI Automation tree is the same with and
  without boxes), Windows in light mode with its own colours, high contrast,
  Windows in a language written from right to left (simulated only), dropping what
  was dragged out of the list (the drag starts and can be given up).
- Again after the fixes that the reviews of this work led to, on the last build:
  53,933 frames, 1,261,704 boxes; 9,807 clicks on and around boxes, none wrong;
  every view changed to every other one, 896 frames, none wrong. The checker
  flagged 9 of the frames. In the pictures it kept, 8 are of the hover highlight, which
  a posted wheel message brings out without a mouse move, and not of a selection;
  1 shows a strip of old pixels where the window had just become narrower.
- Just before the last change (which boxes are painted again): the edge cases
  above; 1,176 checks of middle clicks on boxes, icons and names in the eight views,
  with double and single-click opening; 1,424 of two quick clicks on and beside
  boxes; 72 that "Open file location" selects that item alone, its box checked and
  in sight. Part of these ran once more after it. No real mouse in any of them.

## Known differences from Explorer

- Right-clicking in the navigation pane shows the classic menu.
- No "AI actions" entry for pictures.
- "Show" has no "Compact view" entry.
- "Pin" entries do not change to "Unpin"; the classic menu has it.
- "Open in new window" from the classic menu opens Explorer, not Oxide.
- The navigation pane highlights only the exact folder, not the drive it is on.
- Oxide does not register itself as the default handler for folders.
- Every item has a check box, which shows while it is hovered or selected. In
  Details and List it takes the place of the icon.
- The list does not slide on Page Up, Page Down and when a group folds.
- During a drag-selection the check boxes are not tinted.
- Resting the mouse on a check box selects nothing with single-click opening.
- The check boxes keep their colours in a high contrast theme.
- When another program deletes a file, the open folder loses its selection. The
  hosted view does this without the check boxes too; Explorer was not compared.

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
