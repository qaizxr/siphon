; Build with installer/build.ps1, which supplies the version and artifact paths.
#define AppExe "siphon-desktop.exe"

[Setup]
AppId=com.hammerscale.siphon
AppName=Siphon
AppVersion={#AppVersion}
VersionInfoVersion={#AppVersion}.0
VersionInfoDescription=Siphon Setup
DefaultDirName={localappdata}\Programs\Siphon
DefaultGroupName=Siphon
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.17134
AppMutex=Local\com.hammerscale.siphon.single-instance
SetupIconFile={#AppIcon}
UninstallDisplayIcon={app}\{#AppExe}
OutputBaseFilename=Siphon-{#AppVersion}-Setup-x64
WizardStyle=modern
Compression=lzma2/max
SolidCompression=yes

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "..\LICENSE"; DestDir: "{app}\licenses"; DestName: "Siphon-MIT.txt"; Flags: ignoreversion
Source: "{#AppBinary}"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#RuntimeDll}"; DestDir: "{app}"
Source: "..\assets\fonts\OFL.txt"; DestDir: "{app}\licenses"; DestName: "Inter-OFL.txt"; Flags: ignoreversion

[Icons]
Name: "{userprograms}\Siphon"; Filename: "{app}\{#AppExe}"; WorkingDir: "{app}"
Name: "{userdesktop}\Siphon"; Filename: "{app}\{#AppExe}"; WorkingDir: "{app}"; Tasks: desktopicon

[Run]
Filename: "{app}\{#AppExe}"; Description: "{cm:LaunchProgram,Siphon}"; Flags: nowait postinstall skipifsilent

[Code]
procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  RunKey, Command: String;
begin
  if CurUninstallStep = usUninstall then
  begin
    RunKey := 'Software\Microsoft\Windows\CurrentVersion\Run';
    if RegQueryStringValue(HKCU, RunKey, 'Siphon', Command) and
       (CompareText(Command, ExpandConstant('"{app}\{#AppExe}" --minimized')) = 0) then
      RegDeleteValue(HKCU, RunKey, 'Siphon');
  end;
end;
