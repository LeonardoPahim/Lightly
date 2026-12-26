; Inno Setup script for the Windows installer. Build the app first (cargo build --release), then:
;   iscc installer\lumo.iss        (Inno Setup 6: https://jrsoftware.org/isinfo.php)
; Produces installer\Output\Lumo-Setup.exe. Per-user install, no admin rights needed.

[Setup]
AppName=Lumo
AppVersion=0.1.0
AppPublisher=Lumo
DefaultDirName={autopf}\Lumo
DefaultGroupName=Lumo
PrivilegesRequired=lowest
OutputBaseFilename=Lumo-Setup
OutputDir=Output
Compression=lzma2
SolidCompression=yes
SetupIconFile=..\assets\lumo.ico
UninstallDisplayIcon={app}\lumo.exe
WizardStyle=modern
CloseApplications=yes

[Files]
Source: "..\target\release\lumo.exe"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\Lumo"; Filename: "{app}\lumo.exe"
Name: "{autodesktop}\Lumo"; Filename: "{app}\lumo.exe"; Tasks: desktopicon

[Tasks]
Name: "desktopicon"; Description: "Create a desktop shortcut"; Flags: unchecked

[Run]
Filename: "{app}\lumo.exe"; Description: "Start Lumo"; Flags: nowait postinstall skipifsilent

[UninstallRun]
Filename: "taskkill"; Parameters: "/f /im lumo.exe"; Flags: runhidden; RunOnceId: "KillLumo"

[UninstallDelete]
Type: filesandordirs; Name: "{userappdata}\Lumo"

[Registry]
; Remove the autostart value if the user had enabled it.
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueName: "Lumo"; Flags: uninsdeletevalue
