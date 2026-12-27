; Inno Setup script for the Windows installer. Build the app first (cargo build --release), then:
;   iscc installer\lightly.iss        (Inno Setup 6: https://jrsoftware.org/isinfo.php)
; Produces installer\Output\Lightly-Setup.exe. Per-user install, no admin rights needed.

[Setup]
AppName=Lightly
AppVersion=0.4.0
AppPublisher=Lightly
DefaultDirName={autopf}\Lightly
DefaultGroupName=Lightly
PrivilegesRequired=lowest
OutputBaseFilename=Lightly-Setup
OutputDir=Output
Compression=lzma2
SolidCompression=yes
SetupIconFile=..\assets\lightly.ico
UninstallDisplayIcon={app}\lightly.exe
WizardStyle=modern
CloseApplications=yes

[Files]
Source: "..\target\release\lightly.exe"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\Lightly"; Filename: "{app}\lightly.exe"
Name: "{autodesktop}\Lightly"; Filename: "{app}\lightly.exe"; Tasks: desktopicon

[Tasks]
Name: "desktopicon"; Description: "Create a desktop shortcut"; Flags: unchecked

[Run]
Filename: "{app}\lightly.exe"; Description: "Start Lightly"; Flags: nowait postinstall skipifsilent

[UninstallRun]
Filename: "taskkill"; Parameters: "/f /im lightly.exe"; Flags: runhidden; RunOnceId: "KillLightly"
; Put the user's own HDR color profile back if Lightly was dimming HDR.
Filename: "{app}\lightly.exe"; Parameters: "--restore-hdr"; Flags: runhidden; RunOnceId: "RestoreHdr"

[UninstallDelete]
Type: filesandordirs; Name: "{userappdata}\Lightly"

[Registry]
; Remove the autostart value if the user had enabled it.
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueName: "Lightly"; Flags: uninsdeletevalue
