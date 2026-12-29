; Inno Setup script for ScannerCraft (Windows x86_64)
; Build after running packaging\windows\package-zip.ps1:
;   iscc /DAppVersion=0.1.0 /DStageDir=..\..\target\windows\ScannerCraft-0.1.0-windows-x86_64 packaging\windows\ScannerCraft.iss

#ifndef AppVersion
  #define AppVersion "0.1.0"
#endif
#ifndef StageDir
  #define StageDir "..\..\target\windows\ScannerCraft-" + AppVersion + "-windows-x86_64"
#endif

[Setup]
AppId={{8F6A9C4D-2C51-4A73-9C4E-1B83D9F4A1E2}
AppName=ScannerCraft
AppVersion={#AppVersion}
AppPublisher=ScannerCraft Contributors
AppPublisherURL=https://github.com/ConfusionMatrix0/ScannerCraft
DefaultDirName={autopf}\ScannerCraft
DefaultGroupName=ScannerCraft
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
LicenseFile=..\..\LICENSE-MIT
SetupIconFile=ScannerCraft.ico
UninstallDisplayIcon={app}\ScannerCraft.exe
OutputDir=..\..\target\windows
OutputBaseFilename=ScannerCraft-{#AppVersion}-windows-x86_64-setup
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
DisableProgramGroupPage=yes

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#StageDir}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{autoprograms}\ScannerCraft"; Filename: "{app}\ScannerCraft.exe"
Name: "{autodesktop}\ScannerCraft"; Filename: "{app}\ScannerCraft.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\ScannerCraft.exe"; Description: "{cm:LaunchProgram,ScannerCraft}"; Flags: nowait postinstall skipifsilent
