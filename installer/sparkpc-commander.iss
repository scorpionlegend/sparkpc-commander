; Inno Setup script for SparkPC Commander
; Build: iscc /DVersion=0.1.9 installer\sparkpc-commander.iss

#ifndef Version
  #define Version "0.0.0"
#endif

[Setup]
AppName=SparkPC Commander
AppVersion={#Version}
AppPublisher=SparkPC
AppPublisherURL=https://github.com/scorpionlegend/sparkpc-commander
DefaultDirName={autopf}\SparkPC\Commander
DefaultGroupName=SparkPC Commander
UninstallDisplayIcon={app}\sparkpc-commander.exe
UninstallDisplayName=SparkPC Commander
SetupIconFile=..\assets\icon.ico
OutputDir=..\dist
OutputBaseFilename=sparkpc-commander-setup
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
DisableProgramGroupPage=yes

[Files]
Source: "..\target\release\file-explorer.exe"; DestDir: "{app}"; DestName: "sparkpc-commander.exe"; Flags: ignoreversion

[Icons]
Name: "{group}\SparkPC Commander"; Filename: "{app}\sparkpc-commander.exe"
Name: "{autodesktop}\SparkPC Commander"; Filename: "{app}\sparkpc-commander.exe"; Tasks: desktopicon

[Tasks]
Name: "desktopicon"; Description: "Create a desktop shortcut"; GroupDescription: "Additional icons:"

[Run]
Filename: "{app}\sparkpc-commander.exe"; Description: "Launch SparkPC Commander"; Flags: nowait postinstall skipifsilent
