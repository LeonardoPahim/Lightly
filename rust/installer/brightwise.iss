; Inno Setup script for the Windows installer. Build the app first (cargo build --release), then:
;   iscc installer\brightwise.iss        (Inno Setup 6: https://jrsoftware.org/isinfo.php)
; Produces installer\Output\Brightwise-Setup.exe. Per-user install, no admin rights needed.

[Setup]
AppName=Brightwise
AppVersion=0.1.0
AppPublisher=Brightwise
DefaultDirName={autopf}\Brightwise
DefaultGroupName=Brightwise
PrivilegesRequired=lowest
OutputBaseFilename=Brightwise-Setup
OutputDir=Output
Compression=lzma2
SolidCompression=yes
SetupIconFile=..\assets\brightwise.ico
UninstallDisplayIcon={app}\brightwise.exe
WizardStyle=modern
CloseApplications=yes

[Files]
Source: "..\target\release\brightwise.exe"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\Brightwise"; Filename: "{app}\brightwise.exe"
Name: "{autodesktop}\Brightwise"; Filename: "{app}\brightwise.exe"; Tasks: desktopicon

[Tasks]
Name: "desktopicon"; Description: "Create a desktop shortcut"; Flags: unchecked

[Run]
Filename: "{app}\brightwise.exe"; Description: "Start Brightwise"; Flags: nowait postinstall skipifsilent

[UninstallRun]
Filename: "taskkill"; Parameters: "/f /im brightwise.exe"; Flags: runhidden; RunOnceId: "KillBrightwise"

[UninstallDelete]
Type: filesandordirs; Name: "{userappdata}\Brightwise"

[Registry]
; Remove the autostart value if the user had enabled it.
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueName: "Brightwise"; Flags: uninsdeletevalue
