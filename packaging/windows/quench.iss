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

english.AddFolderContextMenu=Add "Open in Quench" to folder context menu
zhcn.AddFolderContextMenu=在文件夹右键菜单中添加“在 Quench 中打开”
zhtw.AddFolderContextMenu=在資料夾右鍵選單中加入「在 Quench 中開啟」
japanese.AddFolderContextMenu=フォルダの右クリックメニューに「Quench で開く」を追加する
korean.AddFolderContextMenu=폴더 우클릭 메뉴에 "Quench에서 열기" 추가
german.AddFolderContextMenu=„In Quench öffnen“ zum Ordner-Kontextmenü hinzufügen
french.AddFolderContextMenu=Ajouter « Ouvrir dans Quench » au menu contextuel des dossiers
spanish.AddFolderContextMenu=Añadir «Abrir en Quench» al menú contextual de carpetas
italian.AddFolderContextMenu=Aggiungi «Apri in Quench» al menu contestuale delle cartelle
brazilianportuguese.AddFolderContextMenu=Adicionar "Abrir no Quench" ao menu de contexto de pastas
portuguese.AddFolderContextMenu=Adicionar "Abrir no Quench" ao menu de contexto de pastas
russian.AddFolderContextMenu=Добавить «Открыть в Quench» в контекстное меню папок
dutch.AddFolderContextMenu="Openen in Quench" toevoegen aan het contextmenu van mappen

english.OpenInQuenchMenu=Open in Quench
zhcn.OpenInQuenchMenu=在 Quench 中打开
zhtw.OpenInQuenchMenu=在 Quench 中開啟
japanese.OpenInQuenchMenu=Quench で開く
korean.OpenInQuenchMenu=Quench에서 열기
german.OpenInQuenchMenu=In Quench öffnen
french.OpenInQuenchMenu=Ouvrir dans Quench
spanish.OpenInQuenchMenu=Abrir en Quench
italian.OpenInQuenchMenu=Apri in Quench
brazilianportuguese.OpenInQuenchMenu=Abrir no Quench
portuguese.OpenInQuenchMenu=Abrir no Quench
russian.OpenInQuenchMenu=Открыть в Quench
dutch.OpenInQuenchMenu=Openen in Quench

english.LockedTarget=Setup has not changed any files. Still in use: %1. Finish running tasks, choose Quit in every Quench tray icon (closing a window may only hide it), and close any Quench CLI using this folder. Then retry Setup.
zhcn.LockedTarget=安装程序尚未修改任何文件。仍被占用：%1。请先完成运行中的任务，从每个 Quench 托盘图标选择“退出”（关窗口可能只是隐藏），并关闭使用此目录的 Quench 命令行，再重试安装。
zhtw.LockedTarget=安裝程式尚未修改任何檔案。仍被使用：%1。請先完成執行中的工作，從每個 Quench 系統匣圖示選擇「結束」，並關閉使用此目錄的 Quench 命令列，再重試安裝。
english.TargetAccess=Setup cannot replace %1 (Windows error %2). If Quench is running, finish your work and quit it from the tray. Otherwise check the destination permissions and retry the installer. No files have been changed.
zhcn.TargetAccess=无法替换 %1（Windows 错误 %2）。如果 Quench 正在运行，请先完成任务并从托盘退出；否则请检查目标目录写入权限，再重试。尚未修改任何文件。
zhtw.TargetAccess=無法取代 %1（Windows 錯誤 %2）。若 Quench 正在執行，請先完成工作並從系統匣結束；否則請檢查目標資料夾權限再重試。尚未修改任何檔案。

english.UpdateRecoveryFailed=Quench could not safely restart. Open Quench manually or retry Setup. Your workspace and data were not removed.
zhcn.UpdateRecoveryFailed=Quench 无法安全自动重启。请手动打开 Quench 或重试安装程序。工作区和用户数据未被删除。
zhtw.UpdateRecoveryFailed=Quench 無法安全自動重新啟動。請手動開啟 Quench 或重試安裝程式。工作區和使用者資料未被刪除。

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked
Name: "addtopath"; Description: "{cm:AddToPath}"
Name: "contextmenu"; Description: "{cm:AddFolderContextMenu}"

[Registry]
; HKA writes HKCU for per-user installs (no UAC) and HKLM for per-machine installs.
Root: HKA; Subkey: "Software\Classes\Directory\shell\Quench"; ValueType: string; ValueName: ""; ValueData: "{cm:OpenInQuenchMenu}"; Flags: uninsdeletekey; Tasks: contextmenu
Root: HKA; Subkey: "Software\Classes\Directory\shell\Quench"; ValueType: string; ValueName: "Icon"; ValueData: """{app}\quench-ui.exe"",0"; Tasks: contextmenu
Root: HKA; Subkey: "Software\Classes\Directory\shell\Quench"; ValueType: string; ValueName: "Position"; ValueData: "Top"; Tasks: contextmenu
Root: HKA; Subkey: "Software\Classes\Directory\shell\Quench\command"; ValueType: string; ValueName: ""; ValueData: """{app}\quench-ui.exe"" ""%1"""; Tasks: contextmenu
Root: HKA; Subkey: "Software\Classes\Directory\Background\shell\Quench"; ValueType: string; ValueName: ""; ValueData: "{cm:OpenInQuenchMenu}"; Flags: uninsdeletekey; Tasks: contextmenu
Root: HKA; Subkey: "Software\Classes\Directory\Background\shell\Quench"; ValueType: string; ValueName: "Icon"; ValueData: """{app}\quench-ui.exe"",0"; Tasks: contextmenu
Root: HKA; Subkey: "Software\Classes\Directory\Background\shell\Quench"; ValueType: string; ValueName: "Position"; ValueData: "Top"; Tasks: contextmenu
Root: HKA; Subkey: "Software\Classes\Directory\Background\shell\Quench\command"; ValueType: string; ValueName: ""; ValueData: """{app}\quench-ui.exe"" ""%V"""; Tasks: contextmenu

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
; Confirmed in-app updates relaunch exactly once in DeinitializeSetup.

[Code]
const
  EnvKeyUser = 'Environment';
  EnvKeySystem = 'SYSTEM\CurrentControlSet\Control\Session Manager\Environment';
  UpdateRegistryKey = 'SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\{9F4C6E2B-7B4D-4F0D-9B2E-4A8D3A21E701}_is1';
  ReadyNamePrefix = 'Local\Quench.Update.Ready.';

var
  OriginExited, UpdateCommitted, InstallSucceeded, RecoverySnapshot, RestartAttempted: Boolean;
  PreviousHashes, ExpectedHashes: array[0..6] of string;
  UpdateFiles: array[0..6] of string;

procedure InitUpdateFiles;
begin
  UpdateFiles[0] := 'quench-ui.exe';
  UpdateFiles[1] := 'quench.exe';
  UpdateFiles[2] := 'README.md';
  UpdateFiles[3] := 'README.zh-CN.md';
  UpdateFiles[4] := 'CHANGELOG.md';
  UpdateFiles[5] := 'LICENSE';
  UpdateFiles[6] := 'THIRD_PARTY_NOTICES.txt';
  ExpectedHashes[0] := '{#GetSHA256OfFile(MyStageDir + "\quench-ui.exe")}';
  ExpectedHashes[1] := '{#GetSHA256OfFile(MyStageDir + "\quench.exe")}';
  ExpectedHashes[2] := '{#GetSHA256OfFile(MyStageDir + "\README.md")}';
  ExpectedHashes[3] := '{#GetSHA256OfFile(MyStageDir + "\README.zh-CN.md")}';
  ExpectedHashes[4] := '{#GetSHA256OfFile(MyStageDir + "\CHANGELOG.md")}';
  ExpectedHashes[5] := '{#GetSHA256OfFile(MyStageDir + "\LICENSE")}';
  ExpectedHashes[6] := '{#GetSHA256OfFile(MyStageDir + "\THIRD_PARTY_NOTICES.txt")}';
end;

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

function OpenUpdateEvent(Access, Inherit: LongWord; Name: string): THandle;
  external 'OpenEventW@kernel32.dll stdcall';
function SignalUpdateEvent(Handle: THandle): Boolean;
  external 'SetEvent@kernel32.dll stdcall';

function IsConfirmedUpdate: Boolean;
begin
  Result := WizardSilent and (StrToIntDef(ExpandConstant('{param:QUENCHWAITPID|0}'), 0) > 0);
end;

// Never acknowledge a new client's handoff for a different install directory or
// scope. Old clients do not supply a readiness token and retain legacy behavior.
function RegisteredUpdateTarget: Boolean;
var
  Registered, Expected: string;
  RootKey: Integer;
begin
  Result := False;
  if IsAdminInstallMode then RootKey := HKLM64 else RootKey := HKCU64;
  if not RegQueryStringValue(RootKey, UpdateRegistryKey, 'InstallLocation', Registered) then Exit;
  Registered := RemoveBackslashUnlessRoot(Registered);
  if CompareText(Registered, RemoveBackslashUnlessRoot(ExpandConstant('{app}'))) <> 0 then Exit;
  if FileExists(ExpandConstant('{app}\portable.txt')) then Exit;
  if not FileExists(ExpandConstant('{app}\quench-ui.exe')) then Exit;
  Expected := ExpandConstant('{param:QUENCHTARGET|}');
  Result := (Expected = '') or (CompareText(RemoveBackslashUnlessRoot(Expected), Registered) = 0);
end;

function CommitReadyHandoff: Boolean;
var
  Name: string;
  Ready, Commit, Abort: THandle;
  I: Integer;
  WaitCode: LongWord;
begin
  Name := ExpandConstant('{param:QUENCHREADY|}');
  // Legacy official clients launch only after graceful shutdown.
  Result := Name = '';
  if Result then Exit;
  if Pos(ReadyNamePrefix, Name) <> 1 then Exit;
  if ExpandConstant('{param:QUENCHTARGET|}') = '' then Exit;
  Ready := OpenUpdateEvent($0002, 0, Name);
  if Ready = 0 then Exit;
  Commit := OpenUpdateEvent($00100000, 0, Name + '.Commit');
  if Commit <> 0 then begin
    // Abort is optional for compatibility. It never authorizes installation.
    // Only the verified client's COMMIT followed by the originating process's
    // graceful exit can proceed. Never terminate a running desktop by name.
    Abort := OpenUpdateEvent($00100000, 0, Name + '.Abort');
    if SignalUpdateEvent(Ready) then begin
      Log('Quench update: installer ready, waiting for commit');
      for I := 1 to 225 do begin
        if Abort <> 0 then
          if WaitUpdateProcess(Abort, 0) <> 258 then begin
            Log('Quench update: handoff abandoned before commit');
            Break;
          end;
        WaitCode := WaitUpdateProcess(Commit, 200);
        if WaitCode = 0 then begin
          Result := True;
          Break;
        end;
        if WaitCode <> 258 then Break;
      end;
      if not Result then Log('Quench update: no commit; no files changed');
    end;
    if Abort <> 0 then CloseUpdateHandle(Abort);
    CloseUpdateHandle(Commit);
  end;
  CloseUpdateHandle(Ready);
end;

function WaitForInitiator: Boolean;
var
  Pid, Code: Integer;
  H: THandle;
begin
  Result := True;
  if not IsConfirmedUpdate then Exit;
  if OriginExited then Exit;
  Result := False;
  if not RegisteredUpdateTarget then Exit;
  Pid := StrToIntDef(ExpandConstant('{param:QUENCHWAITPID|0}'), 0);
  H := OpenUpdateProcess($00100000, 0, Pid);
  if H = 0 then begin
    Code := DLLGetLastError;
    // Only a legacy client may already be gone before the helper is ready.
    OriginExited := (Code = 87) and (ExpandConstant('{param:QUENCHREADY|}') = '');
    UpdateCommitted := OriginExited;
    Result := OriginExited;
    Exit;
  end;
  UpdateCommitted := CommitReadyHandoff;
  if UpdateCommitted then begin
    Log('Quench update: commit received, waiting for originating process exit');
    OriginExited := WaitUpdateProcess(H, 60000) = 0;
    if not OriginExited then Log('Quench update: originating process did not exit; no files changed');
  end;
  CloseUpdateHandle(H);
  Result := OriginExited;
end;

function SnapshotPrevious: Boolean;
var
  I: Integer;
  FileName: string;
begin
  Result := False;
  try
    for I := 0 to 6 do begin
      FileName := ExpandConstant('{app}\') + UpdateFiles[I];
      // Refuse auto-update on incomplete installations while the desktop is
      // still running. A manual installer may repair them separately.
      if not FileExists(FileName) then Exit;
      PreviousHashes[I] := GetSHA256OfFile(FileName);
      if Length(PreviousHashes[I]) <> 64 then Exit;
    end;
    Result := True;
  except
    Log('Could not capture update rollback fingerprints');
  end;
end;

function PreviousFilesUnchanged: Boolean;
var
  I: Integer;
  FileName: string;
begin
  Result := False;
  if not RecoverySnapshot then Exit;
  try
    for I := 0 to 6 do begin
      FileName := ExpandConstant('{app}\') + UpdateFiles[I];
      if FileExists(FileName) then begin
        if CompareText(PreviousHashes[I], GetSHA256OfFile(FileName)) <> 0 then Exit;
      end else if PreviousHashes[I] <> '' then Exit;
    end;
    Result := True;
  except
    Log('Could not verify previous files after unsuccessful update');
  end;
end;

function InstalledFilesVerified: Boolean;
var
  I: Integer;
begin
  Result := False;
  try
    for I := 0 to 6 do
      if CompareText(GetSHA256OfFile(ExpandConstant('{app}\') + UpdateFiles[I]),
        ExpectedHashes[I]) <> 0 then Exit;
    Result := True;
  except
    Log('Could not verify complete installed payload');
  end;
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
  I, Attempt, Code: Integer;
begin
  InitUpdateFiles;
  // Authenticate the existing install before reading it. Capture every original
  // file before READY: failure must not ask the current desktop to exit.
  if IsConfirmedUpdate and not RecoverySnapshot then begin
    if RegisteredUpdateTarget then RecoverySnapshot := SnapshotPrevious;
    if not RecoverySnapshot then begin
      Result := FmtMessage(CustomMessage('TargetAccess'), ['Quench', 'incomplete install']);
      Exit;
    end;
  end;
  if not WaitForInitiator then begin
    Result := FmtMessage(CustomMessage('LockedTarget'), ['quench-ui.exe']);
    Exit;
  end;
  // The user may have changed the registration while Setup waited for READY,
  // COMMIT or the old process. Never replace a newly unregistered/rebound app.
  if IsConfirmedUpdate and not RegisteredUpdateTarget then begin
    Result := FmtMessage(CustomMessage('TargetAccess'), ['Quench', 'installation registration changed']);
    Exit;
  end;
  if IsConfirmedUpdate and not PreviousFilesUnchanged then begin
    Result := FmtMessage(CustomMessage('TargetAccess'), ['Quench', 'files changed']);
    Exit;
  end;
  Result := '';
  for Attempt := 0 to 6 do begin
    for I := 0 to 6 do begin
      Code := ProbeUpdateTarget(UpdateFiles[I]);
      if Code <> 0 then Break;
    end;
    if Code = 0 then Exit;
    Log(Format('Quench update preflight: %s error %d (attempt %d)', [UpdateFiles[I], Code, Attempt + 1]));
    // Mapped images and short-lived scanners can manifest as ACCESS_DENIED.
    // Other errors do not improve with retries.
    if (Attempt = 6) or (not IsSharingFailure(Code) and (Code <> 5)) then begin
      if IsSharingFailure(Code) then
        Result := FmtMessage(CustomMessage('LockedTarget'), [UpdateFiles[I]])
      else
        Result := FmtMessage(CustomMessage('TargetAccess'), [UpdateFiles[I], IntToStr(Code)]);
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
  if CurStep = ssDone then InstallSucceeded := True;
  if (CurStep = ssPostInstall) and WizardIsTaskSelected('addtopath') then
    EnvAddPath(ExpandConstant('{app}'));
end;

// A verified Setup is the detached update helper. Inno owns replacement and
// rollback. Never launch a partially replaced app, or a second app instance.
procedure DeinitializeSetup;
var
  Code: Integer;
  CanLaunch: Boolean;
  Name, TargetExe, RelaunchMode: string;
begin
  if not OriginExited or not UpdateCommitted or RestartAttempted then Exit;
  RestartAttempted := True;
  RelaunchMode := Lowercase(ExpandConstant('{param:QUENCHRELAUNCH|ui}'));
  if RelaunchMode = 'none' then Exit;
  if RelaunchMode = 'cli' then
    TargetExe := 'quench.exe'
  else
    TargetExe := 'quench-ui.exe';
  Name := ExpandConstant('{app}\') + TargetExe;
  CanLaunch := False;
  try
    if InstallSucceeded then
      CanLaunch := InstalledFilesVerified
    else
      CanLaunch := PreviousFilesUnchanged;
  except
    Log('Quench update restart verification failed');
  end;
  if CanLaunch then CanLaunch := RegisteredUpdateTarget;
  if not CanLaunch then begin
    Log('Quench update restart suppressed: executable or rollback files could not be verified');
    MsgBox(CustomMessage('UpdateRecoveryFailed'), mbError, MB_OK);
    Exit;
  end;
  Code := ProbeUpdateTarget(TargetExe);
  if Code <> 0 then begin
    Log('Quench already running or restart target inaccessible; no second launch');
    if not IsSharingFailure(Code) then
      MsgBox(CustomMessage('UpdateRecoveryFailed'), mbError, MB_OK);
    Exit;
  end;
  try
    if ExecAsOriginalUser(Name, '', ExpandConstant('{app}'), SW_SHOWNORMAL, ewNoWait, Code) then Exit;
    Log(Format('Quench relaunch failed: %d', [Code]));
  except
    Log('Quench relaunch raised an exception');
  end;
  MsgBox(CustomMessage('UpdateRecoveryFailed'), mbError, MB_OK);
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usPostUninstall then
    EnvRemovePath(ExpandConstant('{app}'));
end;
