; Oxide's installer (Inno Setup 6). Build it with installer\build.ps1, which
; passes the version and writes the notices file first.
;
; Oxide installs for the current user only: no administrator rights, files
; in %LOCALAPPDATA%\Programs\Oxide. Oxide registers itself for text and
; Markdown files when it first runs; the uninstaller removes that again.

#ifndef Version
  #define Version "0.0.0"
#endif
#ifndef Root
  #define Root ".."
#endif

[Setup]
AppId={{876D0660-E2BA-42FC-BBEC-C4F2EF9C85DB}
AppName=Oxide
AppVersion={#Version}
AppVerName=Oxide {#Version}
AppPublisher=Alan Toews
AppPublisherURL=https://github.com/alantoewsio/oxide
DefaultDirName={autopf}\Oxide
DefaultGroupName=Oxide
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.22000
OutputDir={#Root}\target\installer
OutputBaseFilename=oxide-{#Version}-setup
SetupIconFile={#Root}\assets\oxide.ico
UninstallDisplayIcon={app}\oxide.exe
UninstallDisplayName=Oxide
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
CloseApplications=yes
RestartApplications=no

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#Root}\target\release\oxide.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Root}\assets\7z.dll"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Root}\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Root}\LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"; Flags: ignoreversion
Source: "{#Root}\target\installer\THIRD-PARTY-NOTICES.txt"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Oxide"; Filename: "{app}\oxide.exe"; AppUserModelID: "Oxide.FileExplorer"
Name: "{autodesktop}\Oxide"; Filename: "{app}\oxide.exe"; Tasks: desktopicon; AppUserModelID: "Oxide.FileExplorer"

[Run]
Filename: "{app}\oxide.exe"; Description: "{cm:LaunchProgram,Oxide}"; Flags: nowait postinstall skipifsilent

[UninstallRun]
; Takes back the file type registration (HKCU) and the taskbar menu that Oxide made.
Filename: "{app}\oxide.exe"; Parameters: "--unregister"; Flags: runhidden waituntilterminated; RunOnceId: "Unregister"
