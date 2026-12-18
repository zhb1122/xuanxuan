#define MyAppName "璇璇"
#define MyAppVersion "0.1.0"
#define MyAppPublisher "璇璇"
#define MyAppExeName "rc-gui.exe"

[Setup]
AppId={{B7D4C2E1-5B1A-4F0E-9C3D-2E6A8F0B1C2D}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
AppPublisher={#MyAppPublisher}
DefaultDirName={autopf}\XuanXuan
DefaultGroupName=璇璇
PrivilegesRequired=admin
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir=D:\ddremote-build\installer\out
OutputBaseFilename=XuanXuan-Setup
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
DisableProgramGroupPage=yes
CloseApplications=force
RestartApplications=no
UninstallDisplayIcon={app}\rc-gui.exe
UninstallDisplayName=璇璇

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "Create a desktop shortcut"; GroupDescription: "Additional icons:"

[InstallDelete]
Type: files; Name: "{autodesktop}\DDRemote.lnk"
Type: files; Name: "{autoprograms}\DDRemote.lnk"
Type: files; Name: "{autoprograms}\DDRemote\*"

[Files]
Source: "D:\ddremote-build\pkg\*"; Excludes: "wg\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs
Source: "D:\ddremote-build\pkg\wg\wireguard-amd64-1.1.1.msi"; DestDir: "{tmp}"; Flags: deleteafterinstall
Source: "D:\ddremote-build\pkg\wg\setup-wg.ps1"; DestDir: "{tmp}"; Flags: deleteafterinstall

[Icons]
Name: "{autoprograms}\璇璇"; Filename: "{app}\rc-gui.exe"
Name: "{autodesktop}\璇璇"; Filename: "{app}\rc-gui.exe"; Tasks: desktopicon

[Run]
Filename: "msiexec.exe"; Parameters: "/i ""{tmp}\wireguard-amd64-1.1.1.msi"" /qn /norestart"; StatusMsg: "Installing WireGuard..."; Flags: waituntilterminated runhidden
Filename: "powershell.exe"; Parameters: "-NoProfile -ExecutionPolicy Bypass -File ""{tmp}\setup-wg.ps1"" ""{app}"""; StatusMsg: "Registering and activating WireGuard tunnel..."; Flags: waituntilterminated runhidden
Filename: "{app}\rc-gui.exe"; Description: "Launch 璇璇"; Flags: nowait postinstall

[UninstallRun]
Filename: "{pf}\WireGuard\wireguard.exe"; Parameters: "/uninstalltunnelservice ddremote"; RunOnceId: "RemoveWgTunnel"; Flags: runhidden waituntilterminated
