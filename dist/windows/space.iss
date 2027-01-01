#ifndef AppVersion
  #error AppVersion must be defined (/DAppVersion=x.y.z)
#endif
#ifndef Arch
  #error Arch must be defined (/DArch=x86_64 or /DArch=aarch64)
#endif
#ifndef PackageDir
  #error PackageDir must be defined (/DPackageDir=<staged package directory>)
#endif
#ifndef OutputDir
  #define OutputDir "."
#endif

#if Arch == "aarch64"
  #define ArchAllowed "arm64"
#else
  #define ArchAllowed "x64compatible"
#endif

[Setup]

AppId={{AD5DEC34-E254-467B-8F24-8127EBAF4DA6}
AppName=Space
AppVersion={#AppVersion}
AppVerName=Space {#AppVersion}
AppPublisher=pentomake
AppPublisherURL=https://space.pentomake.com
AppSupportURL=https://github.com/pentomake/space/issues
AppUpdatesURL=https://github.com/pentomake/space/releases
VersionInfoVersion={#AppVersion}
PrivilegesRequired=lowest
DefaultDirName={autopf}\Space
DisableProgramGroupPage=yes
DisableDirPage=auto
DisableReadyPage=yes
ArchitecturesAllowed={#ArchAllowed}
ArchitecturesInstallIn64BitMode={#ArchAllowed}
MinVersion=10.0
OutputDir={#OutputDir}
OutputBaseFilename=space-{#AppVersion}-windows-setup
SetupIconFile=space.ico
UninstallDisplayIcon={app}\space.exe
UninstallDisplayName=Space
WizardStyle=modern
Compression=lzma2/max
SolidCompression=yes

CloseApplications=yes
RestartApplications=no

[Tasks]
Name: "desktopicon"; Description: "Create a &desktop icon"; GroupDescription: "Additional icons:"; Flags: unchecked

[Files]
Source: "{#PackageDir}\space.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#PackageDir}\space-update.json"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#PackageDir}\LICENSE.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#PackageDir}\licenses\*"; DestDir: "{app}\licenses"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{autoprograms}\Space"; Filename: "{app}\space.exe"
Name: "{autodesktop}\Space"; Filename: "{app}\space.exe"; Tasks: desktopicon

[Registry]
Root: HKCU; Subkey: "Software\Classes\space"; ValueType: string; ValueName: ""; ValueData: "URL:Space Protocol"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\space"; ValueType: string; ValueName: "URL Protocol"; ValueData: ""
Root: HKCU; Subkey: "Software\Classes\space\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: "{app}\space.exe,0"
Root: HKCU; Subkey: "Software\Classes\space\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\space.exe"" ""%1"""

[UninstallDelete]
Type: files; Name: "{app}\space.exe.old"
Type: filesandordirs; Name: "{app}\.space-update-test"

[Run]
Filename: "{app}\space.exe"; Description: "{cm:LaunchProgram,Space}"; Flags: nowait postinstall skipifsilent
