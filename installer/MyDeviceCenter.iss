#define Vendor "..\vendor\LibreHardwareMonitor"
#define Desktop "mdc-desktop.exe"

[Setup]
AppId=MyDeviceCenter
AppName=MyDeviceCenter
AppVersion={#AppVersion}
AppPublisher=undownding
AppSupportURL=https://github.com/undownding/MyDeviceCenter/issues
DefaultDirName={autopf}\MyDeviceCenter
DisableDirPage=auto
PrivilegesRequired=admin
SetupArchitecture=x64
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
AllowNetworkDrive=no
AllowRootDirectory=no
WizardStyle=modern dynamic
SetupIconFile=..\crates\desktop\desktop.ico
UninstallDisplayIcon={app}\{#Desktop}
AppMutex=Local\MyDeviceCenter.Desktop
CloseApplications=no
RestartApplications=no
OutputDir={#ReleaseDir}
OutputBaseFilename=MyDeviceCenter-{#AppVersion}-x64-Setup
Compression=lzma2
SolidCompression=yes

[Languages]
Name: "zhCN"; MessagesFile: "compiler:Languages\ChineseSimplified.isl"

[Tasks]
Name: "service"; Description: "安装并启动硬件服务（主板监控、风扇和灯效控制）"; Check: OfferService
Name: "desktopicon"; Description: "创建桌面快捷方式"

[Files]
Source: "prepare.ps1"; Flags: dontcopy
Source: "{#ReleaseDir}\{#Desktop}"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Vendor}\libs\*.dll"; DestDir: "{app}\libs"; Flags: ignoreversion
Source: "{#Vendor}\modules\SmbusI801.bin"; DestDir: "{app}\modules"; Flags: ignoreversion
Source: "{#Vendor}\licenses\*.txt"; DestDir: "{app}\licenses"; Flags: ignoreversion

[Registry]
Root: HKLM; Subkey: "Software\MyDeviceCenter"; ValueType: string; ValueName: "InstallDir"; ValueData: "{app}"; Flags: uninsdeletevalue uninsdeletekeyifempty

[Icons]
Name: "{autoprograms}\MyDeviceCenter"; Filename: "{app}\{#Desktop}"
Name: "{autodesktop}\MyDeviceCenter"; Filename: "{app}\{#Desktop}"; Tasks: desktopicon

[UninstallDelete]
Type: dirifempty; Name: "{app}"

[Run]
Filename: "{app}\{#Desktop}"; Description: "启动 MyDeviceCenter"; Flags: nowait postinstall skipifsilent runasoriginaluser

[Code]
const
  ServiceKey = 'SYSTEM\CurrentControlSet\Services\MyDeviceCenter';
  Stopped = 10;
  WasRunning = 11;
var
  PreviousState: Integer;
  Prepared, Finished, Migrating, SetupFailed: Boolean;

function OfferService: Boolean;
begin
  Result := not RegKeyExists(HKLM, ServiceKey) and
            not RegValueExists(HKLM, 'Software\MyDeviceCenter', 'InstallDir');
end;

function ManageService(Arg: String): Boolean;
var
  Code: Integer;
begin
  Result := Exec(ExpandConstant('{app}\{#Desktop}'), Arg, ExpandConstant('{app}'),
                 SW_HIDE, ewWaitUntilTerminated, Code) and (Code = 0);
  Log(Format('Service command %s returned %d', [Arg, Code]));
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  Image, Legacy: String;
  Code: Integer;
begin
  Result := '';
  if Prepared then exit;
  if not FileExists(ExpandConstant('{tmp}\prepare.ps1')) then ExtractTemporaryFile('prepare.ps1');
  Legacy := ExpandConstant('{commonpf64}\MyDeviceCenter Service\');
  Migrating := RegQueryStringValue(HKLM, ServiceKey, 'ImagePath', Image) and
               (Pos(Lowercase('"' + Legacy), Lowercase(Image)) = 1);
  if not Exec(ExpandConstant('{sys}\WindowsPowerShell\v1.0\powershell.exe'),
      ExpandConstant('-NoLogo -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "{tmp}\prepare.ps1" "{app}"'),
      ExpandConstant('{tmp}'), SW_HIDE, ewWaitUntilTerminated, Code) then begin
    Result := SysErrorMessage(Code);
    exit;
  end;
  case Code of
    0, Stopped, WasRunning: begin
      PreviousState := Code;
      Prepared := True;
    end;
    20: Result := '请选择本机 NTFS 固定磁盘上的子目录，路径中不能包含 %。';
    21: Result := '请在原目录升级。要更改路径，请先卸载原版。';
    22: Result := '首次安装请选择空目录。';
    23: Result := '同名服务位于其他目录，未进行更改。';
    24: Result := '服务正在切换状态，请稍后重试。';
  else
    Result := '无法确认安装目录权限或停止服务。请关闭程序，选择管理员保护的目录（建议使用默认路径）后重试。';
  end;
end;

procedure CleanupLegacy;
var
  Dir: String;
begin
  Dir := ExpandConstant('{commonpf64}\MyDeviceCenter Service\');
  if CompareText(RemoveBackslash(Dir), ExpandConstant('{app}')) = 0 then exit;
  DeleteFile(Dir + 'mdc-desktop.exe');
  DeleteFile(Dir + 'mdc-service.exe');
  DeleteFile(Dir + 'LibreHardwareMonitor-0.9.6.zip');
  DeleteFile(Dir + 'SmbusI801.bin');
  RemoveDir(RemoveBackslash(Dir));
end;

procedure CurStepChanged(Step: TSetupStep);
var
  Arg: String;
begin
  if Step <> ssPostInstall then exit;
  if (PreviousState <> 0) or WizardIsTaskSelected('service') then begin
    Arg := '--install';
    if PreviousState = Stopped then Arg := '--register-stopped';
    if not ManageService(Arg) then begin
      SetupFailed := True;
      SuppressibleMsgBox('程序已安装，但硬件服务配置失败。请检查 Windows 服务状态后重新运行安装包。',
                         mbError, MB_OK, IDOK);
      exit;
    end;
    if Migrating then CleanupLegacy;
  end;
  Finished := True;
end;

function GetCustomSetupExitCode: Integer;
begin
  if SetupFailed then Result := 12 else Result := 0;
end;

procedure DeinitializeSetup;
var
  Code: Integer;
begin
  if (PreviousState = WasRunning) and not Finished then
    Exec(ExpandConstant('{sys}\sc.exe'), 'start MyDeviceCenter', '', SW_HIDE, ewWaitUntilTerminated, Code);
end;

procedure CurUninstallStepChanged(Step: TUninstallStep);
begin
  if (Step = usUninstall) and RegKeyExists(HKLM, ServiceKey) then begin
    if not ManageService('--uninstall') then begin
      SuppressibleMsgBox('移除硬件服务失败，已取消卸载。请确认服务状态后重试。', mbError, MB_OK, IDOK);
      Abort;
    end;
  end;
end;
