; iscc /DVersion=1.2.3 /DPrograms=<dir with both programs> /DLicenses=<file> /O<dir> installer.iss
; Everything belongs to the current user, so no administrator is needed.

[Setup]
AppId={{191ED190-0F5D-493B-94ED-B15EE7F200B5}
AppName=homepigeon
AppVersion={#Version}
AppPublisher=homepigeon contributors
AppPublisherURL=https://github.com/mosluce/homepigeon
DefaultDirName={localappdata}\Programs\homepigeon
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
DisableWelcomePage=yes
DisableDirPage=yes
DisableProgramGroupPage=yes
DisableReadyPage=no
OutputBaseFilename=homepigeon-{#Version}-windows-setup
SetupIconFile=..\icons\homepigeon.ico
UninstallDisplayIcon={app}\homepigeon-app.exe
UninstallDisplayName=homepigeon
VersionInfoVersion={#Version}
WizardStyle=modern
Compression=lzma2
SolidCompression=yes
; The programs are ended below.
CloseApplications=no

[Files]
Source: "{#Programs}\homepigeon.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Programs}\homepigeon-app.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\LICENSE-MIT"; DestDir: "{app}"
Source: "..\..\LICENSE-APACHE"; DestDir: "{app}"
Source: "{#Licenses}"; DestDir: "{app}"

[Icons]
Name: "{autoprograms}\homepigeon"; Filename: "{app}\homepigeon-app.exe"

[Run]
Filename: "{app}\homepigeon-app.exe"; Description: "開啟 homepigeon"; Flags: nowait postinstall skipifsilent

[UninstallRun]
Filename: "{app}\homepigeon.exe"; Parameters: "service uninstall"; Flags: runhidden; RunOnceId: "Autostart"

[Messages]
SetupAppTitle=安裝
SetupWindowTitle=安裝 %1
UninstallAppTitle=移除
UninstallAppFullTitle=移除 %1
ButtonBack=< 上一步(&B)
ButtonNext=下一步(&N) >
ButtonInstall=安裝(&I)
ButtonCancel=取消
ButtonFinish=完成(&F)
ButtonYes=是(&Y)
ButtonNo=否(&N)
ExitSetupTitle=結束安裝
ExitSetupMessage=安裝尚未完成。如果現在結束，homepigeon 不會被安裝。%n%n要結束嗎？
WizardReady=準備安裝
ReadyLabel1=即將在這台電腦安裝 [name]。
ReadyLabel2a=按「安裝」繼續。
ReadyLabel2b=按「安裝」繼續。
WizardPreparing=準備中
PreparingDesc=正在準備安裝 [name]。
WizardInstalling=安裝中
InstallingLabel=正在安裝 [name]，請稍候。
FinishedHeadingLabel=[name] 安裝完成
FinishedLabel=homepigeon 已安裝。開啟後，圖示會出現在工作列右側的通知區域。
FinishedLabelNoIcons=homepigeon 已安裝。
ClickFinish=按「完成」結束安裝。
StatusExtractFiles=正在複製檔案…
StatusCreateIcons=正在建立捷徑…
StatusSavingUninstall=正在儲存移除資訊…
StatusRunProgram=正在完成安裝…
ConfirmUninstall=要移除 %1 嗎？設定、配對與紀錄會保留。
UninstallStatusLabel=正在移除 %1，請稍候。
UninstalledAll=%1 已移除。
UninstalledMost=%1 已移除，但有些檔案無法刪除，請手動刪除。

[Code]
{ The broker first, so that it can clean up. The app then ends on its own, and
  is only made to if it does not get to it in time. }
procedure EndHomepigeon();
var
  Code: Integer;
  Broker: String;
begin
  Broker := ExpandConstant('{app}\homepigeon.exe');
  if FileExists(Broker) then
    Exec(Broker, 'stop', '', SW_HIDE, ewWaitUntilTerminated, Code);
  Exec(ExpandConstant('{sys}\taskkill.exe'), '/F /IM homepigeon-app.exe', '', SW_HIDE, ewWaitUntilTerminated, Code);
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  EndHomepigeon();
  Result := '';
end;

procedure CurUninstallStepChanged(Step: TUninstallStep);
begin
  if Step = usUninstall then
    EndHomepigeon();
end;
