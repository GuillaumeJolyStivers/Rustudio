; Installateur Windows. Compilé par windows.ps1, qui donne la version.
#ifndef AppVersion
  #error Lancer packaging\windows\windows.ps1
#endif

[Setup]
; Ne jamais changer : c'est ce qui reconnaît une version déjà installée.
AppId={{7E0B5B0C-3C0E-4B2D-9E55-52A7C1D0F6A3}
AppName=Rustudio
AppVersion={#AppVersion}
AppPublisher=GuillaumeJolyStivers
AppPublisherURL=https://github.com/GuillaumeJolyStivers/Rustudio
VersionInfoVersion={#AppVersion}
; Pour l'utilisateur seul : aucun droit d'administrateur à demander.
PrivilegesRequired=lowest
DefaultDirName={autopf}\Rustudio
DisableProgramGroupPage=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
ChangesAssociations=yes
WizardStyle=modern
; La langue du système, sans demander.
ShowLanguageDialog=no
SetupIconFile=..\..\crates\daw-ui\assets\rustudio.ico
UninstallDisplayIcon={app}\rustudio.exe
OutputDir=..\..\target\paquets
OutputBaseFilename=Rustudio-{#AppVersion}-windows-x64
Compression=lzma2/max
SolidCompression=yes

[Languages]
; La première sert quand le système parle une autre langue.
Name: "en"; MessagesFile: "compiler:Default.isl"
Name: "fr"; MessagesFile: "compiler:Languages\French.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; Flags: unchecked

[Files]
Source: "..\..\target\release\rustudio.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\target\release\rustudio-agent.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"
Source: "..\LICENCES-TIERCES.txt"; DestDir: "{app}"

[UninstallDelete]
; Ancienne version, écartée par une mise à jour.
Type: files; Name: "{app}\rustudio-ancien*.exe"

[Icons]
Name: "{autoprograms}\Rustudio"; Filename: "{app}\rustudio.exe"
Name: "{autodesktop}\Rustudio"; Filename: "{app}\rustudio.exe"; Tasks: desktopicon

[Registry]
Root: HKA; Subkey: "Software\Classes\.rustudio"; ValueType: string; ValueData: "Rustudio.Projet"; Flags: uninsdeletevalue uninsdeletekeyifempty
Root: HKA; Subkey: "Software\Classes\Rustudio.Projet"; ValueType: string; ValueData: "Projet Rustudio"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\Rustudio.Projet\DefaultIcon"; ValueType: string; ValueData: "{app}\rustudio.exe,0"
Root: HKA; Subkey: "Software\Classes\Rustudio.Projet\shell\open\command"; ValueType: string; ValueData: """{app}\rustudio.exe"" ""%1"""

[Run]
Filename: "{app}\rustudio.exe"; Description: "{cm:LaunchProgram,Rustudio}"; Flags: nowait postinstall skipifsilent
