; Inno Setup script for the Parley installer.
;
; Build (from the repo root, after `cargo build --release --locked`):
;   ISCC /DAppVersion=0.1.0 installer\parley.iss
;
; Optional defines: /DSourceExe=<path to parley.exe>  /DOutputDir=<folder for the setup exe>
;
; Installs per user by default (no admin prompt) into %LOCALAPPDATA%\Programs\Parley and adds
; a Start Menu entry, so Parley can be found by pressing Windows and typing "Parley".
; User data under %LOCALAPPDATA%\Parley (config, profiles, log) is never touched by setup
; or the uninstaller.

#ifndef AppVersion
  #error Pass the version with /DAppVersion=X.Y.Z
#endif
#ifndef SourceExe
  #define SourceExe "..\target\release\parley.exe"
#endif
#ifndef OutputDir
  #define OutputDir "..\artifacts"
#endif

#define AppName "Parley"
#define AppExe "parley.exe"
#define AppUrl "https://github.com/Cosmos-0118/Parley"

[Setup]
; Never change AppId: it is how upgrades and the uninstaller find an existing install.
AppId={{6F1B3C52-8D4A-4E7B-9A21-5C0E7D93B4A8}
AppName={#AppName}
AppVersion={#AppVersion}
AppVerName={#AppName} {#AppVersion}
AppPublisher=Cosmos-0118
AppPublisherURL={#AppUrl}
AppSupportURL={#AppUrl}/issues
AppUpdatesURL={#AppUrl}/releases
DefaultDirName={autopf}\{#AppName}
DefaultGroupName={#AppName}
DisableProgramGroupPage=yes
DisableDirPage=auto
LicenseFile=..\LICENSE
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
; Parley's single-instance mutex: setup asks the user to close Parley before replacing the exe.
AppMutex=Parley.SingleInstance
CloseApplications=yes
RestartApplications=no
SetupIconFile=..\assets\icon.ico
UninstallDisplayIcon={app}\{#AppExe}
UninstallDisplayName={#AppName}
WizardStyle=modern
Compression=lzma2/ultra64
SolidCompression=yes
OutputDir={#OutputDir}
OutputBaseFilename=Parley-{#AppVersion}-win-x64-setup

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#SourceExe}"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\CHANGELOG.md"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
; The AppUserModelID matches the one the app registers for toast notifications.
Name: "{autoprograms}\{#AppName}"; Filename: "{app}\{#AppExe}"; AppUserModelID: "Parley.WhatsAppWeb"
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\{#AppExe}"; AppUserModelID: "Parley.WhatsAppWeb"; Tasks: desktopicon

[Run]
Filename: "{app}\{#AppExe}"; Description: "{cm:LaunchProgram,{#AppName}}"; Flags: nowait postinstall skipifsilent
