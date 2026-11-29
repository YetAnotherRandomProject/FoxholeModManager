; Inno Setup script for Foxhole Mod Manager.
; Build: iscc /DAppVersion=0.1.0 installer\FoxholeModManager.iss
; Per-user install (no admin rights), so the app can update itself silently.

#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif

[Setup]
AppId={{D331B14C-94EE-4B40-B61A-C9B3B747A888}
AppName=Foxhole Mod Manager
AppVersion={#AppVersion}
AppPublisher=YetAnotherRandomProject
AppPublisherURL=https://github.com/YetAnotherRandomProject/FoxholeModManager
AppSupportURL=https://github.com/YetAnotherRandomProject/FoxholeModManager/issues
AppUpdatesURL=https://github.com/YetAnotherRandomProject/FoxholeModManager/releases
DefaultDirName={localappdata}\Programs\FoxholeModManager
DefaultGroupName=Foxhole Mod Manager
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
OutputDir=..\dist
OutputBaseFilename=FoxholeModManager-{#AppVersion}-setup
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
UninstallDisplayIcon={app}\FoxholeModManager.exe
SetupIconFile=..\assets\icon.ico
CloseApplications=yes
RestartApplications=no

[Languages]
Name: "en"; MessagesFile: "compiler:Default.isl"
Name: "fr"; MessagesFile: "compiler:Languages\French.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"

[Files]
Source: "..\target\release\FoxholeModManager.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion skipifsourcedoesntexist

[Icons]
Name: "{group}\Foxhole Mod Manager"; Filename: "{app}\FoxholeModManager.exe"
Name: "{group}\{cm:UninstallProgram,Foxhole Mod Manager}"; Filename: "{uninstallexe}"
Name: "{userdesktop}\Foxhole Mod Manager"; Filename: "{app}\FoxholeModManager.exe"; Tasks: desktopicon

[Run]
; Also runs after a silent self-update, which restarts the app.
Filename: "{app}\FoxholeModManager.exe"; Description: "{cm:LaunchProgram,Foxhole Mod Manager}"; Flags: nowait postinstall

; Uninstalling keeps the user's settings and downloaded mods (in %APPDATA% / %LOCALAPPDATA%),
; and never touches the game folder.
