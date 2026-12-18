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

[Icons]
Name: "{group}\Quench"; Filename: "{app}\quench-ui.exe"
Name: "{group}\{cm:UninstallProgram,Quench}"; Filename: "{uninstallexe}"
Name: "{autodesktop}\Quench"; Filename: "{app}\quench-ui.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\quench-ui.exe"; Description: "{cm:LaunchProgram,Quench}"; Flags: nowait postinstall skipifsilent

[Code]
const
  EnvKeyUser = 'Environment';
  EnvKeySystem = 'SYSTEM\CurrentControlSet\Control\Session Manager\Environment';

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
