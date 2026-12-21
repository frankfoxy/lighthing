#ifndef MyAppVersion
  #define MyAppVersion "0.6.0"
#endif
#ifndef MyAppTag
  #define MyAppTag "v" + MyAppVersion
#endif
#ifndef SourceBinDir
  #define SourceBinDir "..\..\target\release"
#endif
#ifndef OutputDir
  #define OutputDir "..\..\dist"
#endif

#define HasZhCn FileExists(AddBackslash(CompilerPath) + "Languages\ChineseSimplified.isl")

[Setup]
AppId={{7B6F8C91-4D2E-4A6A-9E3B-6D2F1B8E4C52}
AppName=Lighthing
AppVersion={#MyAppVersion}
AppVerName=Lighthing {#MyAppVersion}
AppPublisher=Zou Yao
AppPublisherURL=https://github.com/frankfoxy/lighthing
AppSupportURL=https://github.com/frankfoxy/lighthing/issues
AppUpdatesURL=https://github.com/frankfoxy/lighthing/releases
DefaultDirName={autopf}\Lighthing
DisableProgramGroupPage=yes
LicenseFile=..\..\LICENSE-MIT
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir={#OutputDir}
OutputBaseFilename=lighthing-{#MyAppTag}-windows-x64-setup
SetupIconFile=..\..\crates\lighthing-gui\assets\lighthing.ico
UninstallDisplayIcon={app}\lighthing-gui.exe
UninstallDisplayName=Lighthing
WizardStyle=modern
Compression=lzma2/ultra64
SolidCompression=yes
CloseApplications=yes
CloseApplicationsFilter=lighthing-gui.exe,lighthing-cli.exe
RestartApplications=yes
ChangesEnvironment=yes
ChangesAssociations=yes
VersionInfoVersion={#MyAppVersion}.0
VersionInfoProductName=Lighthing
VersionInfoDescription=Lighthing Windows Installer

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"
#if HasZhCn
Name: "chinesesimplified"; MessagesFile: "compiler:Languages\ChineseSimplified.isl"
#endif

[CustomMessages]
english.AdditionalIcons=Additional shortcuts:
english.GroupIntegration=Windows integration:
english.CreateDesktopIcon=Create a &desktop shortcut
english.ContextMenuTask=Add "Search with Lighthing..." to folder &context menu
english.ContextMenuLabel=Search with Lighthing...
english.FileAssocTask=Register Lighthing in "&Open With" and Default Apps for videos && images
english.MediaCtxTask=Add "Preview in Lighthing" right-click menu on videos && images
english.AutoStartTask=Start Lighthing automatically at &logon (minimized)
english.AddPathTask=Add Lighthing directory to &PATH (for lighthing-cli)
#if HasZhCn
chinesesimplified.AdditionalIcons=附加快捷方式:
chinesesimplified.GroupIntegration=系统集成选项:
chinesesimplified.CreateDesktopIcon=创建桌面快捷方式(&D)
chinesesimplified.ContextMenuTask=添加文件夹右键菜单“用 Lighthing 搜索...”(&C)
chinesesimplified.ContextMenuLabel=用 Lighthing 搜索...
chinesesimplified.FileAssocTask=注册为视频和图片的“打开方式”与默认应用（打开即按目录快览）(&O)
chinesesimplified.MediaCtxTask=在视频和图片右键菜单添加“用 Lighthing 预览”(&M)
chinesesimplified.AutoStartTask=开机自动启动并最小化到托盘(&A)
chinesesimplified.AddPathTask=将安装目录添加到环境变量 PATH（命令行直接调用 lighthing-cli）(&P)
#endif

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"
Name: "contextmenu"; Description: "{cm:ContextMenuTask}"; GroupDescription: "{cm:GroupIntegration}"
Name: "fileassoc"; Description: "{cm:FileAssocTask}"; GroupDescription: "{cm:GroupIntegration}"
Name: "mediactx"; Description: "{cm:MediaCtxTask}"; GroupDescription: "{cm:GroupIntegration}"
Name: "autostart"; Description: "{cm:AutoStartTask}"; GroupDescription: "{cm:GroupIntegration}"; Flags: unchecked
Name: "addpath"; Description: "{cm:AddPathTask}"; GroupDescription: "{cm:GroupIntegration}"; Flags: unchecked

[Files]
Source: "{#SourceBinDir}\lighthing-gui.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceBinDir}\lighthing-cli.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\README_CN.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\LICENSE-MIT"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\LICENSE-APACHE"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Lighthing"; Filename: "{app}\lighthing-gui.exe"
Name: "{autodesktop}\Lighthing"; Filename: "{app}\lighthing-gui.exe"; Tasks: desktopicon

[Registry]
Root: HKA; Subkey: "Software\Microsoft\Windows\CurrentVersion\App Paths\lighthing-gui.exe"; ValueType: string; ValueName: ""; ValueData: "{app}\lighthing-gui.exe"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Microsoft\Windows\CurrentVersion\App Paths\lighthing-gui.exe"; ValueType: string; ValueName: "Path"; ValueData: "{app}"

Root: HKA; Subkey: "Software\Classes\Directory\shell\Lighthing"; ValueType: string; ValueName: ""; ValueData: "{cm:ContextMenuLabel}"; Flags: uninsdeletekey; Tasks: contextmenu
Root: HKA; Subkey: "Software\Classes\Directory\shell\Lighthing"; ValueType: string; ValueName: "Icon"; ValueData: "{app}\lighthing-gui.exe,0"; Tasks: contextmenu
Root: HKA; Subkey: "Software\Classes\Directory\shell\Lighthing\command"; ValueType: string; ValueName: ""; ValueData: """{app}\lighthing-gui.exe"" --new-window --search-folder ""%V"""; Tasks: contextmenu

Root: HKA; Subkey: "Software\Classes\Directory\Background\shell\Lighthing"; ValueType: string; ValueName: ""; ValueData: "{cm:ContextMenuLabel}"; Flags: uninsdeletekey; Tasks: contextmenu
Root: HKA; Subkey: "Software\Classes\Directory\Background\shell\Lighthing"; ValueType: string; ValueName: "Icon"; ValueData: "{app}\lighthing-gui.exe,0"; Tasks: contextmenu
Root: HKA; Subkey: "Software\Classes\Directory\Background\shell\Lighthing\command"; ValueType: string; ValueName: ""; ValueData: """{app}\lighthing-gui.exe"" --new-window --search-folder ""%V"""; Tasks: contextmenu

Root: HKA; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "Lighthing"; ValueData: """{app}\lighthing-gui.exe"" --minimized"; Flags: uninsdeletevalue; Tasks: autostart

[UninstallDelete]
Type: files; Name: "{app}\lighthing-gui.exe.old"
Type: files; Name: "{app}\lighthing-gui.exe.new"
Type: files; Name: "{app}\lighthing-cli.exe.old"
Type: filesandordirs; Name: "{app}\lighthing-update-tmp"

[Run]
Filename: "{app}\lighthing-gui.exe"; Parameters: "--register-file-assoc"; Flags: runhidden waituntilterminated; Tasks: fileassoc
Filename: "{app}\lighthing-gui.exe"; Parameters: "--register-media-ctx"; Flags: runhidden waituntilterminated; Tasks: mediactx
Filename: "{app}\lighthing-gui.exe"; Description: "{cm:LaunchProgram,Lighthing}"; Flags: nowait postinstall skipifsilent

[UninstallRun]
Filename: "{app}\lighthing-gui.exe"; Parameters: "--unregister-file-assoc --unregister-media-ctx"; Flags: runhidden waituntilterminated; RunOnceId: "UnregisterShellMedia"

[Code]
function EnvRootKey: Integer;
begin
  if IsAdminInstallMode then
    Result := HKLM
  else
    Result := HKCU;
end;

function EnvSubKey: string;
begin
  if IsAdminInstallMode then
    Result := 'SYSTEM\CurrentControlSet\Control\Session Manager\Environment'
  else
    Result := 'Environment';
end;

function NormalizeDirForCompare(const S: string): string;
begin
  Result := Trim(S);
  while (Length(Result) > 3) and (Copy(Result, Length(Result), 1) = '\') do
    Result := Copy(Result, 1, Length(Result) - 1);
  Result := Uppercase(Result);
end;

procedure EnvAddPath(const DirPath: string);
var
  Paths, TargetNorm, Item, NewPaths: string;
  P: Integer;
begin
  if not RegQueryStringValue(EnvRootKey, EnvSubKey, 'Path', Paths) then
    Paths := '';
  TargetNorm := NormalizeDirForCompare(DirPath);
  NewPaths := Paths;
  while Paths <> '' do
  begin
    P := Pos(';', Paths);
    if P > 0 then
    begin
      Item := Copy(Paths, 1, P - 1);
      Delete(Paths, 1, P);
    end
    else
    begin
      Item := Paths;
      Paths := '';
    end;
    if NormalizeDirForCompare(Item) = TargetNorm then
      Exit;
  end;
  if (NewPaths <> '') and (Copy(NewPaths, Length(NewPaths), 1) <> ';') then
    NewPaths := NewPaths + ';';
  NewPaths := NewPaths + DirPath;
  RegWriteExpandStringValue(EnvRootKey, EnvSubKey, 'Path', NewPaths);
end;

procedure EnvRemovePath(const DirPath: string);
var
  Paths, TargetNorm, Item, NewPaths: string;
  P: Integer;
begin
  if not RegQueryStringValue(EnvRootKey, EnvSubKey, 'Path', Paths) then
    Exit;
  TargetNorm := NormalizeDirForCompare(DirPath);
  NewPaths := '';
  while Paths <> '' do
  begin
    P := Pos(';', Paths);
    if P > 0 then
    begin
      Item := Copy(Paths, 1, P - 1);
      Delete(Paths, 1, P);
    end
    else
    begin
      Item := Paths;
      Paths := '';
    end;
    if (Trim(Item) <> '') and (NormalizeDirForCompare(Item) <> TargetNorm) then
    begin
      if NewPaths <> '' then
        NewPaths := NewPaths + ';';
      NewPaths := NewPaths + Item;
    end;
  end;
  RegWriteExpandStringValue(EnvRootKey, EnvSubKey, 'Path', NewPaths);
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if (CurStep = ssPostInstall) and WizardIsTaskSelected('addpath') then
    EnvAddPath(ExpandConstant('{app}'));
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usPostUninstall then
    EnvRemovePath(ExpandConstant('{app}'));
end;
