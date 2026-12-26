; Inno Setup script for the Windows installer. Build the app first (cargo build --release), then:
;   iscc installer\nitwise.iss        (Inno Setup 6: https://jrsoftware.org/isinfo.php)
; Produces installer\Output\Nitwise-Setup.exe. Per-user install, no admin rights needed.

[Setup]
AppName=Nitwise
AppVersion=0.1.0
AppPublisher=Nitwise
DefaultDirName={autopf}\Nitwise
DefaultGroupName=Nitwise
PrivilegesRequired=lowest
OutputBaseFilename=Nitwise-Setup
OutputDir=Output
Compression=lzma2
SolidCompression=yes
SetupIconFile=..\assets\nitwise.ico
UninstallDisplayIcon={app}\nitwise.exe
WizardStyle=modern
CloseApplications=yes

[Files]
Source: "..\target\release\nitwise.exe"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\Nitwise"; Filename: "{app}\nitwise.exe"
Name: "{autodesktop}\Nitwise"; Filename: "{app}\nitwise.exe"; Tasks: desktopicon

[Tasks]
Name: "desktopicon"; Description: "Create a desktop shortcut"; Flags: unchecked

[Run]
Filename: "{app}\nitwise.exe"; Description: "Start Nitwise"; Flags: nowait postinstall skipifsilent

[UninstallRun]
Filename: "taskkill"; Parameters: "/f /im nitwise.exe"; Flags: runhidden; RunOnceId: "KillNitwise"

[UninstallDelete]
Type: filesandordirs; Name: "{userappdata}\Nitwise"

[Registry]
; Remove the autostart value if the user had enabled it.
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueName: "Nitwise"; Flags: uninsdeletevalue
