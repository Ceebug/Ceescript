#ifndef AppVersion
  #define AppVersion "1.0.0"
#endif

[Setup]
AppId={{C9E1F5E4-91D2-4A5D-A7F7-2D9B8C6E5F10}
AppName=CSC
AppVersion={#AppVersion}
AppVerName=CSC {#AppVersion}
AppPublisher=Ceebug
DefaultDirName={localappdata}\Programs\CSC
DefaultGroupName=CSC
PrivilegesRequired=lowest
ArchitecturesAllowed=x64 arm64
ArchitecturesInstallIn64BitMode=x64 arm64
DisableProgramGroupPage=yes
UninstallDisplayIcon={app}\csc.exe
OutputDir=.
OutputBaseFilename=CSC-Installer-Windows
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
ChangesEnvironment=yes
CloseApplications=no

[Files]
Source: "csc-windows-x86_64.exe"; DestDir: "{app}\payload"; Flags: ignoreversion
Source: "csc-windows-arm64.exe"; DestDir: "{app}\payload"; Flags: ignoreversion
Source: "install-zig.ps1"; DestDir: "{app}"; Flags: ignoreversion

[Code]
procedure AddToUserPath(const Directory: string);
var
  ExistingPath: string;
  NewPath: string;
begin
  if not RegQueryStringValue(HKEY_CURRENT_USER, 'Environment', 'Path', ExistingPath) then
    ExistingPath := '';

  if Pos(';' + Lowercase(Directory) + ';', ';' + Lowercase(ExistingPath) + ';') = 0 then begin
    if ExistingPath = '' then
      NewPath := Directory
    else
      NewPath := ExistingPath + ';' + Directory;
    if not RegWriteStringValue(HKEY_CURRENT_USER, 'Environment', 'Path', NewPath) then
      RaiseException('Could not add the CSC installation directory to the user PATH.');
  end;
end;

procedure CurStepChanged(CurStep: TSetupStep);
var
  SourceCompiler: string;
  PowerShell: string;
  Parameters: string;
  ResultCode: Integer;
begin
  if CurStep = ssPostInstall then begin
    if IsArm64 then
      SourceCompiler := ExpandConstant('{app}\payload\csc-windows-arm64.exe')
    else
      SourceCompiler := ExpandConstant('{app}\payload\csc-windows-x86_64.exe');

    if not FileCopy(SourceCompiler, ExpandConstant('{app}\csc.exe'), False) then
      RaiseException('Could not install the CSC compiler for this architecture.');

    PowerShell := ExpandConstant('{sys}\WindowsPowerShell\v1.0\powershell.exe');
    Parameters := '-NoProfile -ExecutionPolicy Bypass -File "' +
      ExpandConstant('{app}\install-zig.ps1') + '"';
    if not Exec(PowerShell, Parameters, '', SW_HIDE, ewWaitUntilTerminated, ResultCode) then
      RaiseException('Could not start the Zig installer.');
    if ResultCode <> 0 then
      RaiseException('Zig installation failed. See the installer log for details.');

    AddToUserPath(ExpandConstant('{app}'));
  end;
end;

[Messages]
SetupWindowTitle=Setup - CSC {#AppVersion}
FinishedLabel=Setup has finished installing [name] on your computer. Please close and reopen any open terminals for the updated PATH to take effect.
