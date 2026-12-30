# Can Oxide be the default Windows terminal?

Researched 2026-12-30 against microsoft/terminal `1d425d2`, Microsoft Learn, and the source of terminals that already do this. Oxide was read at `dc41aaf`. Sections 1 to 6 come from reading source and docs. A prototype was then built and run; see [Prototype results](#prototype-results). No handoff started by Windows itself has been run.

## Short answer

**Yes.** Windows 11 can hand a newly started console program to another terminal, and an unpackaged, per-user app like Oxide can be that terminal. At least two projects close to Oxide ship code for it: [ELYTerminal][ely-com] (Rust and `alacritty_terminal`) and [agterm-win][agterm-iss] (per-user Inno Setup).

The limits:

- **Oxide would not appear in the Windows "Default terminal application" list** without package identity. It would need its own setting that writes two registry values.
- **Administrator consoles stay in the old console window** with per-user registration.
- **Oxide also needs a console host that can receive a handoff**: `OpenConsole.exe`, from an installed Windows Terminal or bundled. The `conhost.exe` built into Windows can't fill that role.
- **The interfaces are public source but not a documented, stable API.** They have changed three times since March 2021 (section 5).
- **Not every console start is handed over.** Hidden, minimized, inherited and `AllocConsole` consoles are not.

Recommendation: do a small spike that uses the installed Windows Terminal's `OpenConsole.exe`, before deciding on bundling or packaging.

## 1. What happens when a console program starts

1. A console program starts without a console, and Windows launches the built-in `conhost.exe` ([spec][spec-flow]).
2. conhost decides whether this start may be handed over ([`_shouldAttemptHandoff`][should]).
3. It reads `DelegationConsole` and `DelegationTerminal` from `HKCU\Console\%%Startup` ([DelegationConfig.cpp][dc-read]), creates the **console** class out of process, and calls `IConsoleHandoff::EstablishHandoff` ([IoDispatchers.cpp][attempt]). That passes the console server handle, input event, attach message, a signal pipe and a handle to itself.
4. COM starts `OpenConsole.exe -Embedding`, one process per console session ([exemain.cpp][exemain]). It re-reads the pair, creates the **terminal** class and calls `ITerminalHandoff3::EstablishPtyHandoff` ([srvinit.cpp][srv-handoff]).
5. The terminal creates the I/O pipe and returns OpenConsole's ends. It keeps duplicates of the signal, reference, server and client handles ([ConptyConnection.cpp][cc-init]).
6. OpenConsole carries on as a headless pseudoconsole on those pipes ([srvinit.cpp][srv-headless]). The original conhost stays alive to relay control signals and keep the process ID stable ([IoDispatchers.cpp][attempt], [spec][spec-stay]).

If any step returns an error, conhost logs it and opens its normal window ([IoDispatchers.cpp][fallback]).

### The leads, checked

| Lead | Result |
|---|---|
| A "defterm" spec exists | Confirmed: [spec #492][spec-top], last updated January 2022. The code has since moved on. |
| `%%Startup` values select the pair | Confirmed in [source][dc-read] and [Microsoft Learn][gpo]. |
| `IConsoleHandoff` and `ITerminalHandoff`/2/3 | Confirmed. conhost calls only `IConsoleHandoff`; OpenConsole calls the terminal interface. **`ITerminalHandoff3` is current**; 1 and 2 are marked deprecated ([IDL][idl-term]). |
| Proxy in `src/host/proxy` | Confirmed. It builds a standalone proxy DLL ([project][proxyproj]). |
| `src/propslib/DelegationConfig` | Confirmed. It builds the list and reads and writes the pair. |
| App extensions in the manifest | Confirmed. They are needed for the **list**, not for the handoff ([manifest][manifest-ext], [lookup][dc-list]). |
| Third parties are supported | Partly. Microsoft [announced in 2021][blog] that it was "opening up the functionality to allow for other terminals to be set as default". The how-to is still an [open issue][i9462]. |

## 2. What Oxide has to provide

### A COM server for the terminal class

- Its own CLSID, served by `oxide.exe -Embedding`. COM [adds `-Embedding` itself][localserver].
- `ITerminalHandoff3`, IID `6F23DA90-15C5-4203-9DB0-64E73F1B1B00` ([IDL][idl-term]):

```
HRESULT EstablishPtyHandoff(
  [out] HANDLE* in, [out] HANDLE* out,         // Oxide creates these
  [in] HANDLE signal, [in] HANDLE reference,   // resize pipe, console reference
  [in] HANDLE server, [in] HANDLE client,      // OpenConsole and the program
  [in] const TERMINAL_STARTUP_INFO* startupInfo);
```

- OpenConsole has called only version 3 since Windows Terminal 1.22 ([1.21][srv121] calls version 2, [1.22][srv122] calls 3). Supporting 3 alone is reasonable.
- `[in]` handles are freed when the call returns, so Oxide must duplicate them. `[out]` handles belong to the caller ([system_handle][syshandle]).
- Windows Terminal uses one overlapped duplex pipe and returns two handles to its client end ([ConptyConnection.cpp][cc-init]).
- OpenConsole fills in only the title, icon path, icon index and show command ([srvinit.cpp][srv-info]). Windows Terminal gets the command line by reading the client process ([ConptyConnection.cpp][cc-init]).

### Resize and lifetime

- **Resize:** write three `u16` values, `[8, columns, rows]`, to the signal pipe ([winconpty.cpp][wp-resize]). The header says these signals are "not defined publicly" ([winconpty.h][wp-h]).
- **Show/hide and parent window** use the same pipe ([winconpty.cpp][wp-reparent]).
- **After setup**, Windows Terminal releases the reference handle, so the session can end when its last client exits ([ConptyConnection.cpp][cc-start], [winconpty.cpp][wp-release]).

### A proxy DLL

The calls pass kernel handles between processes, so COM needs Microsoft's proxy (`OpenConsoleProxy.dll`) or one built from the same IDL. COM loads only one proxy for an interface across all terminals, which is why the old versions remain in the file ([IDL "load bearing" note][idl-term]).

### A console host

The built-in conhost is compiled to start a handoff but never to receive one ([features.xml][features]). Choosing its CLSID for either half also means "no handoff" ([DelegationConfig.cpp][dc-read]). The options:

| Option | For | Against |
|---|---|---|
| **Use installed Windows Terminal's OpenConsole and proxy** ([Mouser][mouser-doc] does) | Nothing to ship; serviced by Microsoft | Needs Windows Terminal, 1.22 or later for version 3 |
| **Bundle Microsoft's release `OpenConsole.exe` and proxy** ([agterm-win][agterm-iss], [ELYTerminal][ely-reg]) | Works without Windows Terminal | Shares Microsoft's CLSIDs with other terminals; the files can be locked during updates |
| **Build OpenConsole with Oxide's own CLSID** | No collisions; needed for a clean list entry | Adds a C++ build to maintain |
| **Write an `IConsoleHandoff` server** ([corehost][corehost]) | Full control | Amounts to rewriting conhost |

OpenConsole's CLSID is fixed at compile time: `{2EACA947-7F5F-4CFA-BA87-8F7FBEEFBE69}` for release builds ([CConsoleHandoff.h][cch]). Registering the stock file under another CLSID won't work.

**Licensing:** the repo is [MIT][license], and the spec expects third parties to redistribute `OpenConsole.exe` ([spec][spec-redist]). Bundling means shipping the licence and [third-party notices][notice].

## 3. Registration

### Minimum for it to work, per user and unpackaged

1. `HKCU\Software\Classes\CLSID\{Oxide CLSID}\LocalServer32` set to the quoted path of `oxide.exe`.
2. A console class and proxy that COM can find: Windows Terminal's package, or Oxide's own keys if bundling.
3. In `HKCU\Console\%%Startup`, two `REG_SZ` values: `DelegationConsole` = `{2EACA947-…}` and `DelegationTerminal` = Oxide's CLSID.

[agterm-win's installer][agterm-iss] shows the complete bundled set.

**Is writing the registry directly supported?** Microsoft [documents the key and both values][gpo] for Group Policy, but lists only its own CLSIDs. The mechanism is documented; third-party values are not.

### Appearing in the list

The open-source list code shows only packages that declare both `com.microsoft.windows.console.host` and `com.microsoft.windows.terminal.host` in the **same package** ([DelegationConfig.cpp][dc-list]). Full MSIX is not required:

- A [package with external location][sparse] gives an existing installer-based app an identity, from Windows 10 2004. It must be signed with a certificate the machine trusts.
- [RikkaTerminal][rikka] reports doing this and being listed in Windows Settings and Windows Terminal, tested on Windows 10 19045. It patches the CLSID inside `OpenConsole.exe`; building from source is the cleaner way.
- Oxide's installer is currently unsigned, so signing comes first.

### Two traps

- **Windows Terminal can undo the choice.** An unlisted pair shows as "Let Windows decide" ([DelegationConfig.cpp][dc-fallback]). If its settings page has loaded that value, saving writes it back ([CascadiaSettingsSerialization.cpp][wt-save]). [Voyager7][voyager] documents this too.
- **Per-user and packaged registrations mix.** Voyager7 [measured][voyager] on Windows 10 that the package won for the console class, while the per-user key won for the proxy. So a bundled copy should be registered only when Windows Terminal doesn't provide the class.

## 4. Which launches are handed over

| Launch | Opens in Oxide? | Why |
|---|---|---|
| Win+R `cmd`; double-clicked console `.exe` or `.bat` | Yes | New, visible console |
| GUI app starting a console program normally, or with `CREATE_NEW_CONSOLE` | Yes | Same |
| Child sharing its parent's console | No | [Console already initialized][should] |
| `CREATE_NO_WINDOW` | No | [Explicit check][should] |
| `DETACHED_PROCESS` | No | [No console is created][creation] |
| Started with `SW_HIDE` or minimized | No, in current source | [Explicit check][should] |
| `AttachConsole`, or `AllocConsole` from a GUI program | No | [Explicit check][should], [#21077][i21077] |
| Inside another terminal | No | [Pseudoconsole sessions are excluded][should] |
| Services and non-interactive sessions | No | [Explicit check][should] |
| `conhost.exe cmd.exe` | No | [Explicit check][should], [spec][spec-bypass] |
| Run as administrator | No, with per-user registration | [Elevated processes ignore per-user COM classes][elev] |
| `wt.exe`, Explorer's "Open in Terminal" | No, opens Windows Terminal | [The verb starts Windows Terminal directly][openhere] |
| Win+X, Terminal | No, opens Windows Terminal | [#21083][i21083] |

**Elevation** is also a limitation for Windows Terminal itself ([#10276][i10276], [#20796][i20796]). One user reports that [machine-wide keys made it work][i9462-admin]; that is not confirmed.

**Fallback:** errors lead to a normal conhost window. A *hung* Oxide is worse: COM waits [60 seconds by default][localserver] for a server to register, and I found no timeout around the handoff call itself.

**Minimum version:** Microsoft lists the feature for [all Windows 11 versions, and Windows 10 22H2 build 19045.3031 or later][install]. Oxide's installer already requires Windows 11.

## 5. How stable is it?

- **History:** version 1 came in [March 2021][c1], `IConsoleHandoff` changed in [June 2021][c2], version 2 came in [August 2022][c3] and version 3 in [July 2024][c4].
- **Documentation:** [#9462][i9462] is still open, including a task to support unpackaged registration.
- **Intent:** a maintainer says COM was chosen partly as [an extension point for other terminals][i19602-ext].
- **Warning:** the same maintainer hopes in 2026 to [remove some interop layers and find a "better path forward"][i19602-26] for console hosting.

### Precedents

| Project | Approach | Useful for |
|---|---|---|
| [ELYTerminal][ely-com] | Rust, unpackaged, bundled OpenConsole, [forked `alacritty_terminal`][ely-fork] | Closest code |
| [agterm-win][agterm-iss] | Per-user Inno Setup, opt-in, restores displaced values | Closest installer |
| [Mouser][mouser-rs] | Rust, uses installed Windows Terminal | Smallest version |
| [Voyager7][voyager] | Unpackaged; passes handles to a running instance | Registry precedence, routing |
| [RikkaTerminal][rikka] | External-location package plus a small handoff program | Getting listed |
| [noctty][noctty] | Experimental, own proxy | Security notes |

Larger terminals have not merged it: [WezTerm][wez], [Alacritty][ala], [Contour][contour] and [Tabby][tabby] all have open requests.

## 6. Fit with Oxide

### What exists

- `alacritty_terminal`'s `EventLoop` is generic over the public `EventedPty` and `OnResize` traits (0.26.0, `src/event_loop.rs:46-59`, `src/tty/mod.rs:65-92`). Oxide can supply its own PTY type **without forking the crate**.
- Oxide windows already pass work to each other with `WM_COPYDATA` ([`src/assoc.rs:257`](../../src/assoc.rs#L257), [`src/window.rs:2770`](../../src/window.rs#L2770)).
- There are per-user registry helpers ([`src/assoc.rs:38`](../../src/assoc.rs#L38)) and an uninstall hook ([`installer/oxide.iss:59`](../../installer/oxide.iss#L59)).

### What is missing

- **Adopting a session.** `Terminal::spawn` always starts its own program through `tty::new` ([`src/term/mod.rs:296`](../../src/term/mod.rs#L296)). The crate's Windows `Pty` has private fields and always calls `CreateProcessW` (`src/tty/windows/mod.rs:27`, `conpty.rs:219`), so passed-in handles can't go through it.
- **A COM server.** Nothing handles `-Embedding`; [`Args::read`](../../src/main.rs#L71) would treat it as something to open.
- **Passing handles between windows.** Every window is its own process ([README](../../README.md#L188)), and the current messages carry only text.
- **Session rules.** An adopted tab can't offer "press Enter to restart" ([`src/term/mod.rs:523`](../../src/term/mod.rs#L523)) and shouldn't be saved with the session.

### Recommended design

This section is my judgement, not something a source prescribes.

1. **`oxide.exe -Embedding` acts as a broker.** It registers the class on a multithreaded COM thread before any UI work, and accepts the handoff.
2. **It passes the session to the newest Oxide window** by duplicating the handles into that process and sending a new message with their values. If no window accepts, it opens its own. If that fails, it returns an error so conhost takes over.
3. **A new adopted-PTY type** implements the alacritty traits over the overlapped pipe. It sends resizes on the signal pipe and watches the process handles for exit.
4. **Console host:** use installed Windows Terminal first. Add a bundled copy later for machines without it.
5. **Strictly opt-in**, from Oxide's settings. Save the old pair, and restore it on opt-out or uninstall only if Oxide's is still set.

### Main risks

- **It affects every console launch.** A crash, a hang or a slow cold start in Oxide shows up system-wide.
- **Microsoft may change the interface**, and with option 4 Windows Terminal updates OpenConsole on its own schedule.
- **Focus:** the new tab may not come to the front. Windows Terminal has had [similar trouble][i11952].
- **Trust:** any program running as the same user can call the class, so a tab's title should not be treated as proof of what it is ([noctty's notes][noctty]).
- **Lost context:** adopted sessions don't get [variables such as `WT_SESSION`][i13006].

### First spike

1. **No system change.** Build the adopted-PTY type and COM class. Drive them with a test client that supplies real pseudoconsole handles. Check output, input, resize and exit.
2. **One real handoff**, in a VM or with explicit consent. Set the pair to Windows Terminal's OpenConsole plus Oxide, then run Win+R `cmd`. Check exit codes, closing the tab, start-up delay, and fallback when Oxide is killed or missing. Restore the pair.
3. **Route into an existing window**, and test focus.

Stop if step 2 shows noticeable delay or unreliable fallback.

## Prototype results

Built and run 2026-12-30 on Windows 11 build 26300 with Windows Terminal 1.25.3521. It covers step 1 of the spike.

**A tab can take over a console session handed to it through `ITerminalHandoff3`.** `alacritty_terminal` did not need forking.

- [`src/term/handoff/`](../../src/term/handoff/mod.rs): the COM class and the adopted-PTY type.
- [`examples/handoff_client.rs`](../../examples/handoff_client.rs): stands in for `OpenConsole.exe`. It creates the console, starts a program that waits for it, calls Oxide, then starts the console host on the pipes Oxide returned.

Run `cargo build`, then `cargo run --example handoff_client` for `cmd.exe` in a tab, or add `-- --check` for the checks.

| Checked | Result |
|---|---|
| Output, colours, non-ASCII text | Arrive intact |
| 5,000 rows followed at once by exit | All arrive, in order, before the tab reports the exit |
| Typing | Reaches the program, including non-ASCII text |
| Size | The program gets the tab's size at the start and after a window resize |
| Exit code | Reaches the tab |
| Two sessions in one window | Input stays separate |
| Closing the tab | The program gets `CTRL_CLOSE_EVENT`; it and the console host end |
| Oxide killed with a session open | The console host ends |
| Oxide not running | The call fails in about 5 ms with "class not registered" |
| Call time with Oxide already running | About 10 to 20 ms for the first session, 1 to 4 ms after |

**Questions this settles**

- The installed Windows Terminal's packaged proxy does serve an unpackaged process. COM finds it by itself, although `CoGetPSClsid` says the interface is not registered. Loading the DLL directly from `WindowsApps` is refused.
- Plain synchronous pipes work with the built-in console host. Windows Terminal's overlapped duplex pipe is not required there.
- While Oxide is running, `CoCreateInstance` finds its class with no registry entry. Starting Oxide on demand still needs `LocalServer32`.

**Focus.** The new tab took the focus, and keys being typed elsewhere landed in it. That spoiled two early check runs. The checks now leave out real keys, and 30 runs in a row passed.

**Not covered**

- The console host was the built-in `conhost.exe --headless`. Windows refused to run the packaged `OpenConsole.exe` directly, so OpenConsole on these pipes is untested.
- The real chain, from Windows through OpenConsole to Oxide, and Oxide's cold start through COM.

### Since then: the experimental setting

The prototype became "Use Oxide as the default terminal" on the Startup page. What changed from the design in section 6:

- **No separate broker.** Every window with the setting on registers the class. Whichever one COM calls passes the handles to the window used last. `oxide.exe -Embedding` only starts when none is open, and becomes the window for that session.
- **Registration** is in [`reg.rs`](../../src/term/handoff/reg.rs). It notes the earlier pair and restores it when switched off, unless another program has changed it since.

The checks now also cover a start with `-Embedding` (the tab was there about 350 ms after the call, in a debug build whose process was already running), two windows, and that the saved session is left alone. The registry code was run against a scratch key only.

## Unverified or inferred

**Not tested**
- No handoff started by Windows was run. Third-party results are those projects' own claims.
- How long Oxide takes to start when COM has to launch it.

**Uncertain**
- Which source revision the shipped `conhost.exe` matches. The rules in section 4 come from the current main branch.
- Hidden starts: current source refuses them, but [noctty][noctty] says they arrive. Handle them defensively.
- Whether Voyager7's registry precedence results, measured on Windows 10, hold on Windows 11.
- Whether an external-location package is listed on Windows 11. RikkaTerminal's test was on Windows 10.
- Whether the Windows Settings app uses the same list code as the open-source version.
- Whether machine-wide registration enables elevated handoff.
- Which process COM picks if several Oxide windows register the class. The [docs][coreg] allow multiple registrations but I found no stated order, hence the single broker.

**Inferred**
- The two "Yes" rows in section 4 follow from the checks in the source, not from a test.
- The design, risks and spike in section 6.

`GLOSSARY.md` and `docs/adr/` don't exist in the repo yet, so there were no terms or decisions to follow.

[spec-top]: https://github.com/microsoft/terminal/blob/1d425d295a6ea8913dad6ac5af5e7da5d65259e8/doc/specs/%23492%20-%20Default%20Terminal/spec.md
[spec-flow]: https://github.com/microsoft/terminal/blob/1d425d295a6ea8913dad6ac5af5e7da5d65259e8/doc/specs/%23492%20-%20Default%20Terminal/spec.md#L57-L61
[spec-stay]: https://github.com/microsoft/terminal/blob/1d425d295a6ea8913dad6ac5af5e7da5d65259e8/doc/specs/%23492%20-%20Default%20Terminal/spec.md#L94-L96
[spec-bypass]: https://github.com/microsoft/terminal/blob/1d425d295a6ea8913dad6ac5af5e7da5d65259e8/doc/specs/%23492%20-%20Default%20Terminal/spec.md#L191
[spec-redist]: https://github.com/microsoft/terminal/blob/1d425d295a6ea8913dad6ac5af5e7da5d65259e8/doc/specs/%23492%20-%20Default%20Terminal/spec.md#L216
[should]: https://github.com/microsoft/terminal/blob/1d425d295a6ea8913dad6ac5af5e7da5d65259e8/src/server/IoDispatchers.cpp#L157-L257
[attempt]: https://github.com/microsoft/terminal/blob/1d425d295a6ea8913dad6ac5af5e7da5d65259e8/src/server/IoDispatchers.cpp#L290-L380
[fallback]: https://github.com/microsoft/terminal/blob/1d425d295a6ea8913dad6ac5af5e7da5d65259e8/src/server/IoDispatchers.cpp#L381-L395
[exemain]: https://github.com/microsoft/terminal/blob/1d425d295a6ea8913dad6ac5af5e7da5d65259e8/src/host/exe/exemain.cpp#L237-L306
[srv-handoff]: https://github.com/microsoft/terminal/blob/1d425d295a6ea8913dad6ac5af5e7da5d65259e8/src/host/srvinit.cpp#L398-L575
[srv-info]: https://github.com/microsoft/terminal/blob/1d425d295a6ea8913dad6ac5af5e7da5d65259e8/src/host/srvinit.cpp#L536-L545
[srv-headless]: https://github.com/microsoft/terminal/blob/1d425d295a6ea8913dad6ac5af5e7da5d65259e8/src/host/srvinit.cpp#L566-L572
[srv121]: https://github.com/microsoft/terminal/blob/v1.21.3231.0/src/host/srvinit.cpp
[srv122]: https://github.com/microsoft/terminal/blob/v1.22.10352.0/src/host/srvinit.cpp
[cc-init]: https://github.com/microsoft/terminal/blob/1d425d295a6ea8913dad6ac5af5e7da5d65259e8/src/cascadia/TerminalConnection/ConptyConnection.cpp#L335-L383
[cc-start]: https://github.com/microsoft/terminal/blob/1d425d295a6ea8913dad6ac5af5e7da5d65259e8/src/cascadia/TerminalConnection/ConptyConnection.cpp#L428-L452
[idl-term]: https://github.com/microsoft/terminal/blob/1d425d295a6ea8913dad6ac5af5e7da5d65259e8/src/host/proxy/ITerminalHandoff.idl
[proxyproj]: https://github.com/microsoft/terminal/blob/1d425d295a6ea8913dad6ac5af5e7da5d65259e8/src/host/proxy/Host.Proxy.vcxproj#L21-L63
[cch]: https://github.com/microsoft/terminal/blob/1d425d295a6ea8913dad6ac5af5e7da5d65259e8/src/host/exe/CConsoleHandoff.h#L21-L29
[features]: https://github.com/microsoft/terminal/blob/1d425d295a6ea8913dad6ac5af5e7da5d65259e8/src/features.xml#L4-L27
[dc-list]: https://github.com/microsoft/terminal/blob/1d425d295a6ea8913dad6ac5af5e7da5d65259e8/src/propslib/DelegationConfig.cpp#L158-L192
[dc-fallback]: https://github.com/microsoft/terminal/blob/1d425d295a6ea8913dad6ac5af5e7da5d65259e8/src/propslib/DelegationConfig.cpp#L197-L212
[dc-read]: https://github.com/microsoft/terminal/blob/1d425d295a6ea8913dad6ac5af5e7da5d65259e8/src/propslib/DelegationConfig.cpp#L233-L286
[wt-save]: https://github.com/microsoft/terminal/blob/1d425d295a6ea8913dad6ac5af5e7da5d65259e8/src/cascadia/TerminalSettingsModel/CascadiaSettingsSerialization.cpp#L1650-L1653
[manifest-ext]: https://github.com/microsoft/terminal/blob/1d425d295a6ea8913dad6ac5af5e7da5d65259e8/src/cascadia/CascadiaPackage/Package.appxmanifest#L177-L219
[openhere]: https://github.com/microsoft/terminal/blob/1d425d295a6ea8913dad6ac5af5e7da5d65259e8/src/cascadia/ShellExtension/OpenTerminalHere.cpp#L26-L76
[wp-h]: https://github.com/microsoft/terminal/blob/1d425d295a6ea8913dad6ac5af5e7da5d65259e8/src/winconpty/winconpty.h#L10-L49
[wp-resize]: https://github.com/microsoft/terminal/blob/1d425d295a6ea8913dad6ac5af5e7da5d65259e8/src/winconpty/winconpty.cpp#L288-L302
[wp-reparent]: https://github.com/microsoft/terminal/blob/1d425d295a6ea8913dad6ac5af5e7da5d65259e8/src/winconpty/winconpty.cpp#L361-L384
[wp-release]: https://github.com/microsoft/terminal/blob/1d425d295a6ea8913dad6ac5af5e7da5d65259e8/src/winconpty/winconpty.cpp#L568-L587
[license]: https://github.com/microsoft/terminal/blob/1d425d295a6ea8913dad6ac5af5e7da5d65259e8/LICENSE
[notice]: https://github.com/microsoft/terminal/blob/1d425d295a6ea8913dad6ac5af5e7da5d65259e8/NOTICE.md
[c1]: https://github.com/microsoft/terminal/commit/906edf7002b8ccf4d819fcc6f45a68f7815b3252
[c2]: https://github.com/microsoft/terminal/commit/2bd5791feba6fb29d16d6c14b6d43f8c2bfa4f9f
[c3]: https://github.com/microsoft/terminal/commit/7e47f6aab96b0f2d01309bc05cebe1c57b44a127
[c4]: https://github.com/microsoft/terminal/commit/1f8314664408da4eb6ebab5ff08a302b501f74a4
[i9462]: https://github.com/microsoft/terminal/issues/9462
[i9462-admin]: https://github.com/microsoft/terminal/issues/9462#issuecomment-2406306264
[i10276]: https://github.com/microsoft/terminal/issues/10276#issuecomment-852215012
[i20796]: https://github.com/microsoft/terminal/issues/20796
[i21077]: https://github.com/microsoft/terminal/issues/21077
[i21083]: https://github.com/microsoft/terminal/issues/21083
[i11952]: https://github.com/microsoft/terminal/issues/11952
[i13006]: https://github.com/microsoft/terminal/issues/13006
[i19602-ext]: https://github.com/microsoft/terminal/issues/19602#issuecomment-3599565572
[i19602-26]: https://github.com/microsoft/terminal/issues/19602#issuecomment-3849610463
[blog]: https://devblogs.microsoft.com/commandline/windows-terminal-as-your-default-command-line-experience/
[gpo]: https://learn.microsoft.com/windows/terminal/group-policy
[install]: https://learn.microsoft.com/windows/terminal/install
[syshandle]: https://learn.microsoft.com/windows/win32/midl/system-handle
[localserver]: https://learn.microsoft.com/windows/win32/com/localserver32
[coreg]: https://learn.microsoft.com/windows/win32/api/combaseapi/nf-combaseapi-coregisterclassobject
[elev]: https://learn.microsoft.com/windows/win32/com/the-com-elevation-moniker
[creation]: https://learn.microsoft.com/windows/console/creation-of-a-console
[sparse]: https://learn.microsoft.com/windows/apps/desktop/modernize/grant-identity-to-nonpackaged-apps
[agterm-iss]: https://github.com/andriyg76/agterm-win/blob/f151fa3df42dd71b344fdf836b403f26f19e3cf3/agterm-windows/packaging/agterm.iss
[ely-com]: https://github.com/ELY-Open-Source/ELYTerminal/blob/e70611749fe4ee4750bc3dba3398c7d598ea9e43/src/defterm/com.rs
[ely-reg]: https://github.com/ELY-Open-Source/ELYTerminal/blob/e70611749fe4ee4750bc3dba3398c7d598ea9e43/src/defterm.rs
[ely-fork]: https://github.com/ELY-Open-Source/alacritty/blob/21cc19379e35f8ceb39cf6ae7c132b040ca7b475/alacritty_terminal/src/tty/windows/conpty.rs#L315-L372
[mouser-doc]: https://github.com/WeirdBrains/mouser/blob/42027b1e448e7ab7f322cfbef84f5d8202d715e7/docs/windows.md
[mouser-rs]: https://github.com/WeirdBrains/mouser/blob/42027b1e448e7ab7f322cfbef84f5d8202d715e7/crates/mouser-pty/src/handoff_win.rs
[voyager]: https://github.com/StackFlip/Voyager7/blob/1f49099e46be49f2624c7b0b35498b1bd6fc23f5/docs/adr/0014-default-terminal.md
[rikka]: https://github.com/sousuke0422/shogun-desktop/blob/ac4308961f7e7a2b972ebb1d7c63753809d5a78b/crates/rikka-terminal/packaging/README.md
[noctty]: https://github.com/amanthanvi/noctty/blob/755f196929ce01e10f550cd3e8213beaa5edefd0/docs/windows.md
[corehost]: https://github.com/YexuanXiao/corehost/tree/c5233507cfe3e09601eafb2066fec1034aec40e6
[wez]: https://github.com/wezterm/wezterm/issues/7328
[ala]: https://github.com/alacritty/alacritty/issues/6036
[contour]: https://github.com/contour-terminal/contour/issues/605
[tabby]: https://github.com/Eugeny/tabby/issues/4882
