; Inno Setup 6 installer script for Quench (x86_64 and ARM64).
; Invoked by .github/workflows/release.yml with:
;   iscc /DMyAppVersion=0.4.0 /DMyAppTag=v0.4.0 /DMyAppArch=x64compatible /DMyArchSuffix=x86_64 /DMyStageDir=... /DMyOutputDir=... packaging\windows\quench.iss

#ifndef MyAppVersion
  #define MyAppVersion "0.4.0"
#endif
#ifndef MyAppTag
  #define MyAppTag "v0.4.0"
#endif
#ifndef MyAppArch
  #define MyAppArch "x64compatible"
#endif
#ifndef MyArchSuffix
  #define MyArchSuffix "x86_64"
#endif
#ifndef MyStageDir
  #define MyStageDir "..\..\dist\stage"
#endif
#ifndef MyOutputDir
  #define MyOutputDir "..\..\dist"
#endif

[Setup]
AppId={{9F4C6E2B-7B4D-4F0D-9B2E-4A8D3A21E701}
AppName=Quench
AppVersion={#MyAppVersion}
AppVerName=Quench {#MyAppVersion} ({#MyArchSuffix})
AppPublisher=Quench Contributors
AppPublisherURL=https://github.com/clockclock1/Quench
AppSupportURL=https://github.com/clockclock1/Quench/issues
AppUpdatesURL=https://github.com/clockclock1/Quench/releases
DefaultDirName={autopf}\Quench
; A confirmed updater uses the matching install scope and reuses this installation.
UsePreviousAppDir=yes
UsePreviousTasks=yes
DefaultGroupName=Quench
AllowNoIcons=yes
LicenseFile={#MyStageDir}\LICENSE
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
OutputDir={#MyOutputDir}
OutputBaseFilename=quench-{#MyAppTag}-windows-{#MyArchSuffix}-setup
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
ArchitecturesAllowed={#MyAppArch}
ArchitecturesInstallIn64BitMode={#MyAppArch}
ChangesEnvironment=yes
; Preflight the actual destination files. Restart Manager may otherwise close a
; tray, CLI, or unrelated application without consent during a silent install.
CloseApplications=no
RestartApplications=no
SetupLogging=yes
; Keep a second setup from racing a validated destination in this Windows session.
SetupMutex=Quench.Setup.9F4C6E2B-7B4D-4F0D-9B2E-4A8D3A21E701
LanguageDetectionMethod=uilanguage
UsePreviousLanguage=no
ShowLanguageDialog=auto
SetupIconFile=quench.ico
UninstallDisplayIcon={app}\quench-ui.exe

[Languages]
; First entry is the safe fallback for unsupported Windows display languages.
Name: "english"; MessagesFile: "compiler:Default.isl"
Name: "zhcn"; MessagesFile: "lang\ChineseSimplified.isl"
Name: "zhtw"; MessagesFile: "lang\ChineseTraditional.isl"
Name: "japanese"; MessagesFile: "compiler:Languages\Japanese.isl"
Name: "korean"; MessagesFile: "compiler:Languages\Korean.isl"
Name: "german"; MessagesFile: "compiler:Languages\German.isl"
Name: "french"; MessagesFile: "compiler:Languages\French.isl"
Name: "spanish"; MessagesFile: "compiler:Languages\Spanish.isl"
Name: "italian"; MessagesFile: "compiler:Languages\Italian.isl"
Name: "brazilianportuguese"; MessagesFile: "compiler:Languages\BrazilianPortuguese.isl"
Name: "portuguese"; MessagesFile: "compiler:Languages\Portuguese.isl"
Name: "russian"; MessagesFile: "compiler:Languages\Russian.isl"
Name: "dutch"; MessagesFile: "compiler:Languages\Dutch.isl"

[CustomMessages]
english.AddToPath=Add Quench CLI (quench.exe) to PATH
zhcn.AddToPath=将 Quench 命令行工具（quench.exe）添加到 PATH
zhtw.AddToPath=將 Quench 命令列工具（quench.exe）加入 PATH
japanese.AddToPath=Quench CLI（quench.exe）を PATH に追加する
korean.AddToPath=Quench CLI(quench.exe)를 PATH에 추가
german.AddToPath=Quench CLI (quench.exe) zu PATH hinzufügen
french.AddToPath=Ajouter Quench CLI (quench.exe) au PATH
spanish.AddToPath=Añadir Quench CLI (quench.exe) a PATH
italian.AddToPath=Aggiungi Quench CLI (quench.exe) a PATH
brazilianportuguese.AddToPath=Adicionar a CLI do Quench (quench.exe) ao PATH
portuguese.AddToPath=Adicionar a CLI do Quench (quench.exe) ao PATH
russian.AddToPath=Добавить Quench CLI (quench.exe) в PATH
dutch.AddToPath=Quench CLI (quench.exe) toevoegen aan PATH

english.LockedTarget=Setup has not changed any files. Still in use: %1. Finish running tasks, choose Quit in every Quench tray icon (closing a window may only hide it), and close any Quench CLI using this folder. Then retry Setup.
zhcn.LockedTarget=安装程序尚未修改任何文件。仍被占用：%1。请先完成运行中的任务，从每个 Quench 托盘图标选择“退出”（关窗口可能只是隐藏），并关闭使用此目录的 Quench 命令行，再重试安装。
zhtw.LockedTarget=安裝程式尚未修改任何檔案。仍被使用：%1。請先完成執行中的工作，從每個 Quench 系統匣圖示選擇「結束」，並關閉使用此目錄的 Quench 命令列，再重試安裝。
english.TargetAccess=Setup cannot replace %1 (Windows error %2). If Quench is running, finish your work and quit it from the tray. Otherwise check the destination permissions and retry the installer. No files have been changed.
zhcn.TargetAccess=无法替换 %1（Windows 错误 %2）。如果 Quench 正在运行，请先完成任务并从托盘退出；否则请检查目标目录写入权限，再重试。尚未修改任何文件。
zhtw.TargetAccess=無法取代 %1（Windows 錯誤 %2）。若 Quench 正在執行，請先完成工作並從系統匣結束；否則請檢查目標資料夾權限再重試。尚未修改任何檔案。

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked
Name: "addtopath"; Description: "{cm:AddToPath}"

[Files]
Source: "{#MyStageDir}\quench-ui.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#MyStageDir}\quench.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#MyStageDir}\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#MyStageDir}\README.zh-CN.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#MyStageDir}\CHANGELOG.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#MyStageDir}\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#MyStageDir}\THIRD_PARTY_NOTICES.txt"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\Quench"; Filename: "{app}\quench-ui.exe"
Name: "{group}\{cm:UninstallProgram,Quench}"; Filename: "{uninstallexe}"
Name: "{autodesktop}\Quench"; Filename: "{app}\quench-ui.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\quench-ui.exe"; Description: "{cm:LaunchProgram,Quench}"; Flags: nowait postinstall skipifsilent
; Only a confirmed in-app update supplies a parent PID. This is not run by a
; normal interactive or unattended installation. Do not relaunch elevated on behalf of Setup.
Filename: "{app}\quench-ui.exe"; WorkingDir: "{app}"; Flags: nowait runasoriginaluser; Check: IsConfirmedUpdate

[Code]
const
  EnvKeyUser = 'Environment';
  EnvKeySystem = 'SYSTEM\CurrentControlSet\Control\Session Manager\Environment';

// OPEN_EXISTING only: acquire and release the right to update the existing
// file without writing, renaming, deleting, probing process names or stopping it.
function OpenUpdateTarget(Name: string; Access, Share: LongWord; Security: THandle;
  Disposition, Attributes: LongWord; Template: THandle): THandle;
  external 'CreateFileW@kernel32.dll stdcall';
function CloseUpdateHandle(Handle: THandle): Boolean;
  external 'CloseHandle@kernel32.dll stdcall';

// Synchronize-only wait: no process is terminated, restarted or elevated by this wait.
function OpenUpdateProcess(Access, Inherit, ProcessId: LongWord): THandle;
  external 'OpenProcess@kernel32.dll stdcall';
function WaitUpdateProcess(Handle: THandle; Milliseconds: LongWord): LongWord;
  external 'WaitForSingleObject@kernel32.dll stdcall';

function IsConfirmedUpdate: Boolean;
begin
  Result := WizardSilent and (StrToIntDef(ExpandConstant('{param:QUENCHWAITPID|0}'), 0) > 0);
end;

function WaitForInitiator: Boolean;
var
  Pid, Code: Integer;
  H: THandle;
begin
  Result := True;
  if not IsConfirmedUpdate then Exit;
  Pid := StrToIntDef(ExpandConstant('{param:QUENCHWAITPID|0}'), 0);
  H := OpenUpdateProcess($00100000, 0, Pid);
  if H = 0 then begin
    Code := DLLGetLastError;
    // ERROR_INVALID_PARAMETER: the originating process already exited.
    Result := Code = 87;
    Exit;
  end;
  Result := WaitUpdateProcess(H, 30000) = 0;
  CloseUpdateHandle(H);
end;

function ProbeUpdateTarget(const Name: string): Integer;
var
  H: THandle;
begin
  H := OpenUpdateTarget(ExpandConstant('{app}\') + Name, $40010000, 7, 0, 3, 0, 0);
  if H <> THandle(-1) then begin
    CloseUpdateHandle(H);
    Result := 0;
  end else begin
    Result := DLLGetLastError;
    // A fresh installation has nothing to unlock.
    if (Result = 2) or (Result = 3) then Result := 0;
  end;
end;

function IsSharingFailure(Code: Integer): Boolean;
begin
  Result := (Code = 32) or (Code = 33) or (Code = 1224);
end;

function PrepareToInstall(var NeedsRestart: Boolean): string;
var
  Files: array[0..6] of string;
  I, Attempt, Code: Integer;
begin
  if not WaitForInitiator then begin
    Result := FmtMessage(CustomMessage('LockedTarget'), ['quench-ui.exe']);
    Exit;
  end;
  Files[0] := 'quench-ui.exe';
  Files[1] := 'quench.exe';
  Files[2] := 'README.md';
  Files[3] := 'README.zh-CN.md';
  Files[4] := 'CHANGELOG.md';
  Files[5] := 'LICENSE';
  Files[6] := 'THIRD_PARTY_NOTICES.txt';
  Result := '';
  for Attempt := 0 to 6 do begin
    for I := 0 to 6 do begin
      Code := ProbeUpdateTarget(Files[I]);
      if Code <> 0 then Break;
    end;
    if Code = 0 then Exit;
    Log(Format('Quench update preflight: %s error %d (attempt %d)', [Files[I], Code, Attempt + 1]));
    // Mapped images and short-lived scanners can manifest as ACCESS_DENIED.
    // Other errors do not improve with retries.
    if (Attempt = 6) or (not IsSharingFailure(Code) and (Code <> 5)) then begin
      if IsSharingFailure(Code) then
        Result := FmtMessage(CustomMessage('LockedTarget'), [Files[I]])
      else
        Result := FmtMessage(CustomMessage('TargetAccess'), [Files[I], IntToStr(Code)]);
      Exit;
    end;
    Sleep(125 * (Attempt + 1));
  end;
end;

procedure EnvAddPath(Path: string);
var
  Paths: string;
  RootKey: Integer;
  SubKey: string;
begin
  if IsAdminInstallMode then begin
    RootKey := HKEY_LOCAL_MACHINE;
    SubKey := EnvKeySystem;
  end else begin
    RootKey := HKEY_CURRENT_USER;
    SubKey := EnvKeyUser;
  end;

  if not RegQueryStringValue(RootKey, SubKey, 'Path', Paths) then
    Paths := '';

  if Pos(';' + Uppercase(Path) + ';', ';' + Uppercase(Paths) + ';') > 0 then
    Exit;

  if (Length(Paths) > 0) and (Paths[Length(Paths)] <> ';') then
    Paths := Paths + ';';
  Paths := Paths + Path;

  RegWriteStringValue(RootKey, SubKey, 'Path', Paths);
end;

procedure EnvRemovePath(Path: string);
var
  Paths: string;
  P: Integer;
  RootKey: Integer;
  SubKey: string;
begin
  if IsAdminInstallMode then begin
    RootKey := HKEY_LOCAL_MACHINE;
    SubKey := EnvKeySystem;
  end else begin
    RootKey := HKEY_CURRENT_USER;
    SubKey := EnvKeyUser;
  end;

  if not RegQueryStringValue(RootKey, SubKey, 'Path', Paths) then
    Exit;

  P := Pos(';' + Uppercase(Path) + ';', ';' + Uppercase(Paths) + ';');
  if P = 0 then
    Exit;

  Delete(Paths, P, Length(Path));
  StringChangeEx(Paths, ';;', ';', True);
  if (Length(Paths) > 0) and (Paths[1] = ';') then
    Delete(Paths, 1, 1);
  if (Length(Paths) > 0) and (Paths[Length(Paths)] = ';') then
    Delete(Paths, Length(Paths), 1);

  RegWriteStringValue(RootKey, SubKey, 'Path', Paths);
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if (CurStep = ssPostInstall) and WizardIsTaskSelected('addtopath') then
    EnvAddPath(ExpandConstant('{app}'));
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usPostUninstall then
    EnvRemovePath(ExpandConstant('{app}'));
end;
