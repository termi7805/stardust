[Setup]
AppId=dev.stardust.app
AppName=Stardust
AppVersion={#Version}
AppVerName=Stardust {#Version}
VersionInfoVersion={#Version}
DefaultDirName={localappdata}\Programs\Stardust
DisableProgramGroupPage=yes
DisableDirPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.17763
SetupIconFile={#Root}\app\icons\app.ico
UninstallDisplayIcon={app}\stardust-app.exe
UninstallDisplayName=Stardust
CloseApplications=yes
RestartApplications=no
Compression=lzma2
SolidCompression=yes
OutputDir={#Dist}
OutputBaseFilename=Stardust-{#Version}-windows-x64-preview-unsigned

[Languages]
Name: "en"; MessagesFile: "compiler:Default.isl"; InfoBeforeFile: "README.txt"
Name: "es"; MessagesFile: "compiler:Languages\Spanish.isl"; InfoBeforeFile: "README.es.txt"

[Files]
Source: "{#Built}\stardust-app.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Built}\stardustd.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Built}\stardust.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Root}\LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"; Flags: ignoreversion
Source: "{#Licenses}"; DestDir: "{app}"; DestName: "THIRD_PARTY_LICENSES.txt"; Flags: ignoreversion

[Icons]
Name: "{userprograms}\Stardust"; Filename: "{app}\stardust-app.exe"; AppUserModelID: "dev.stardust.app"

[Run]
Filename: "{app}\stardust-app.exe"; Description: "{cm:LaunchProgram,Stardust}"; Flags: nowait postinstall skipifsilent

[Code]
procedure StopService;
var
  Code: Integer;
begin
  if FileExists(ExpandConstant('{app}\stardust.exe')) then
    Exec(ExpandConstant('{app}\stardust.exe'), 'shutdown', '', SW_HIDE, ewWaitUntilTerminated, Code);
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  StopService;
  Result := '';
end;

procedure CurUninstallStepChanged(Step: TUninstallStep);
begin
  if Step = usUninstall then
    StopService;
end;
