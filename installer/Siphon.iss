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
ChangesAssociations=yes
SetupIconFile={#AppIcon}
UninstallDisplayIcon={app}\{#AppExe}
OutputBaseFilename=Siphon-{#AppVersion}-Setup-x64
WizardStyle=modern
Compression=lzma2/max
SolidCompression=yes

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked
Name: "assoc_torrent"; Description: "Associate .torrent files with Siphon"; GroupDescription: "File and protocol associations:"
Name: "assoc_magnet"; Description: "Handle magnet: links with Siphon"; GroupDescription: "File and protocol associations:"

[Files]
Source: "..\LICENSE"; DestDir: "{app}\licenses"; DestName: "Siphon-MIT.txt"; Flags: ignoreversion
Source: "{#AppBinary}"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#RuntimeDll}"; DestDir: "{app}"
Source: "..\assets\fonts\OFL.txt"; DestDir: "{app}\licenses"; DestName: "IBMPlexSans-OFL.txt"; Flags: ignoreversion
Source: "..\assets\icons\Fluent-System-Icons-MIT.txt"; DestDir: "{app}\licenses"; Flags: ignoreversion

[Icons]
Name: "{userprograms}\Siphon"; Filename: "{app}\{#AppExe}"; WorkingDir: "{app}"
Name: "{userdesktop}\Siphon"; Filename: "{app}\{#AppExe}"; WorkingDir: "{app}"; Tasks: desktopicon

[Registry]
; Per-user (HKCU) application registration (no elevation required)
Root: HKCU; Subkey: "Software\Classes\Applications\{#AppExe}"; ValueType: string; ValueName: "FriendlyAppName"; ValueData: "Siphon"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\Applications\{#AppExe}\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: """{app}\{#AppExe}"",0"
Root: HKCU; Subkey: "Software\Classes\Applications\{#AppExe}\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\{#AppExe}"" ""%1"""
Root: HKCU; Subkey: "Software\Classes\Applications\{#AppExe}\SupportedTypes"; ValueType: string; ValueName: ".torrent"; ValueData: ""

; Windows Default Apps capabilities (per-user HKCU)
Root: HKCU; Subkey: "Software\Siphon"; Flags: uninsdeletekeyifempty; Tasks: assoc_torrent or assoc_magnet
Root: HKCU; Subkey: "Software\Siphon\Capabilities"; ValueType: string; ValueName: "ApplicationName"; ValueData: "Siphon"; Flags: uninsdeletekey; Tasks: assoc_torrent or assoc_magnet
Root: HKCU; Subkey: "Software\Siphon\Capabilities"; ValueType: string; ValueName: "ApplicationDescription"; ValueData: "Siphon download manager and BitTorrent client"; Tasks: assoc_torrent or assoc_magnet
Root: HKCU; Subkey: "Software\Siphon\Capabilities\FileAssociations"; ValueType: string; ValueName: ".torrent"; ValueData: "Siphon.Torrent"; Tasks: assoc_torrent
Root: HKCU; Subkey: "Software\Siphon\Capabilities\URLAssociations"; ValueType: string; ValueName: "magnet"; ValueData: "Siphon.Magnet"; Tasks: assoc_magnet
Root: HKCU; Subkey: "Software\RegisteredApplications"; ValueType: string; ValueName: "Siphon"; ValueData: "Software\Siphon\Capabilities"; Flags: uninsdeletevalue; Tasks: assoc_torrent or assoc_magnet

; Per-user .torrent ProgID and file association
Root: HKCU; Subkey: "Software\Classes\Siphon.Torrent"; ValueType: string; ValueName: ""; ValueData: "BitTorrent File"; Flags: uninsdeletekey; Tasks: assoc_torrent
Root: HKCU; Subkey: "Software\Classes\Siphon.Torrent\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: """{app}\{#AppExe}"",0"; Tasks: assoc_torrent
Root: HKCU; Subkey: "Software\Classes\Siphon.Torrent\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\{#AppExe}"" ""%1"""; Tasks: assoc_torrent
Root: HKCU; Subkey: "Software\Classes\.torrent"; ValueType: string; ValueName: ""; ValueData: "Siphon.Torrent"; Flags: uninsdeletekeyifempty; Tasks: assoc_torrent
Root: HKCU; Subkey: "Software\Classes\.torrent\OpenWithProgids"; ValueType: string; ValueName: "Siphon.Torrent"; ValueData: ""; Flags: uninsdeletevalue uninsdeletekeyifempty; Tasks: assoc_torrent

; Per-user magnet: ProgID and URL protocol handler
Root: HKCU; Subkey: "Software\Classes\Siphon.Magnet"; ValueType: string; ValueName: ""; ValueData: "URL:Magnet Protocol"; Flags: uninsdeletekey; Tasks: assoc_magnet
Root: HKCU; Subkey: "Software\Classes\Siphon.Magnet"; ValueType: string; ValueName: "URL Protocol"; ValueData: ""; Tasks: assoc_magnet
Root: HKCU; Subkey: "Software\Classes\Siphon.Magnet\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: """{app}\{#AppExe}"",0"; Tasks: assoc_magnet
Root: HKCU; Subkey: "Software\Classes\Siphon.Magnet\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\{#AppExe}"" ""%1"""; Tasks: assoc_magnet
Root: HKCU; Subkey: "Software\Classes\magnet"; ValueType: string; ValueName: ""; ValueData: "URL:Magnet Protocol"; Flags: uninsdeletekeyifempty; Tasks: assoc_magnet
Root: HKCU; Subkey: "Software\Classes\magnet"; ValueType: string; ValueName: "URL Protocol"; ValueData: ""; Tasks: assoc_magnet
Root: HKCU; Subkey: "Software\Classes\magnet\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: """{app}\{#AppExe}"",0"; Flags: uninsdeletekeyifempty; Tasks: assoc_magnet
Root: HKCU; Subkey: "Software\Classes\magnet\shell"; Flags: uninsdeletekeyifempty; Tasks: assoc_magnet
Root: HKCU; Subkey: "Software\Classes\magnet\shell\open"; Flags: uninsdeletekeyifempty; Tasks: assoc_magnet
Root: HKCU; Subkey: "Software\Classes\magnet\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\{#AppExe}"" ""%1"""; Flags: uninsdeletekeyifempty; Tasks: assoc_magnet

[Run]
Filename: "{app}\{#AppExe}"; Description: "{cm:LaunchProgram,Siphon}"; Flags: nowait postinstall skipifsilent
Filename: "{app}\{#AppExe}"; Flags: nowait skipifnotsilent; Check: ShouldRelaunchAfterSilentUpdate

[Code]
const
  SYNCHRONIZE = $00100000;
  WAIT_OBJECT_0 = $00000000;
  WAIT_TIMEOUT = $00000102;

function OpenProcess(dwDesiredAccess: DWORD; bInheritHandle: BOOL; dwProcessId: DWORD): THandle;
  external 'OpenProcess@kernel32.dll stdcall';
function WaitForSingleObject(hHandle: THandle; dwMilliseconds: DWORD): DWORD;
  external 'WaitForSingleObject@kernel32.dll stdcall';
function CloseHandle(hObject: THandle): BOOL;
  external 'CloseHandle@kernel32.dll stdcall';

function HasCommandLineSwitch(const Name: String): Boolean;
var
  I: Integer;
begin
  Result := False;
  for I := 1 to ParamCount do
  begin
    if CompareText(ParamStr(I), Name) = 0 then
    begin
      Result := True;
      Exit;
    end;
  end;
end;

function InitializeSetup(): Boolean;
var
  WaitPidText: String;
  WaitPid: Integer;
  ProcHandle: THandle;
  WaitRes: DWORD;
begin
  Result := True;
  WaitPidText := Trim(ExpandConstant('{param:SIPHONWAITPID|}'));
  if WaitPidText <> '' then
  begin
    WaitPid := StrToIntDef(WaitPidText, 0);
    if WaitPid > 0 then
    begin
      ProcHandle := OpenProcess(SYNCHRONIZE, False, WaitPid);
      if ProcHandle <> 0 then
      begin
        try
          WaitRes := WaitForSingleObject(ProcHandle, 30000);
          if WaitRes <> WAIT_OBJECT_0 then
          begin
            Log(Format('Waiting for parent Siphon process %d did not succeed (result=%u).', [WaitPid, WaitRes]));
            Result := False;
            Exit;
          end;
        finally
          CloseHandle(ProcHandle);
        end;
      end;
    end;
  end;
end;

function ShouldRelaunchAfterSilentUpdate(): Boolean;
begin
  Result := HasCommandLineSwitch('/SIPHONRELAUNCH');
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  RunKey, Command, ExpectedCommand, ExpectedIcon, Value: String;
begin
  if CurUninstallStep = usUninstall then
  begin
    RunKey := 'Software\Microsoft\Windows\CurrentVersion\Run';
    if RegQueryStringValue(HKCU, RunKey, 'Siphon', Command) and
       (CompareText(Command, ExpandConstant('"{app}\{#AppExe}" --minimized')) = 0) then
      RegDeleteValue(HKCU, RunKey, 'Siphon');

    if RegQueryStringValue(HKCU, 'Software\Classes\.torrent', '', Value) and
       (CompareText(Value, 'Siphon.Torrent') = 0) then
    begin
      RegDeleteValue(HKCU, 'Software\Classes\.torrent', '');
      RegDeleteKeyIfEmpty(HKCU, 'Software\Classes\.torrent\OpenWithProgids');
      RegDeleteKeyIfEmpty(HKCU, 'Software\Classes\.torrent');
    end;

    ExpectedCommand := ExpandConstant('"{app}\{#AppExe}" "%1"');
    ExpectedIcon := ExpandConstant('"{app}\{#AppExe}",0');
    if RegQueryStringValue(HKCU, 'Software\Classes\magnet\DefaultIcon', '', Value) and
       (CompareText(Value, ExpectedIcon) = 0) then
    begin
      RegDeleteValue(HKCU, 'Software\Classes\magnet\DefaultIcon', '');
      RegDeleteKeyIfEmpty(HKCU, 'Software\Classes\magnet\DefaultIcon');
    end;
    if RegQueryStringValue(HKCU, 'Software\Classes\magnet\shell\open\command', '', Command) and
       (CompareText(Command, ExpectedCommand) = 0) then
    begin
      RegDeleteValue(HKCU, 'Software\Classes\magnet\shell\open\command', '');
      RegDeleteKeyIfEmpty(HKCU, 'Software\Classes\magnet\shell\open\command');
      RegDeleteKeyIfEmpty(HKCU, 'Software\Classes\magnet\shell\open');
      RegDeleteKeyIfEmpty(HKCU, 'Software\Classes\magnet\shell');
      if not RegKeyExists(HKCU, 'Software\Classes\magnet\shell') then
      begin
        RegDeleteValue(HKCU, 'Software\Classes\magnet', 'URL Protocol');
        RegDeleteValue(HKCU, 'Software\Classes\magnet', '');
        RegDeleteKeyIfEmpty(HKCU, 'Software\Classes\magnet');
      end;
    end;
  end;
end;
