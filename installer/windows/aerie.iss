; Aerie for Windows.
;
; Build: installer/windows/build.sh, or
;   iscc /DAppVersion=0.1.0 aerie.iss
;
; The script installs the binaries and a data directory that only Administrators
; and SYSTEM can read. It does not enrol the machine and it does not store a
; secret: enrolment needs a one-time token from the hub, and a secret in an
; installer log is a secret leaked.

#define AppName "Aerie"
#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif
#ifndef SourceDir
  #define SourceDir "..\..\target\x86_64-pc-windows-gnu\release"
#endif
#ifndef OutputDir
  #define OutputDir "..\..\dist\windows"
#endif

[Setup]
; A fixed identifier keeps upgrades in one place in Add or Remove Programs.
AppId={{6F1C2A54-6C1E-4F2B-9E1B-2F0F1E4C7A11}
AppName={#AppName}
AppVersion={#AppVersion}
AppVerName={#AppName} {#AppVersion}
AppPublisher=Ordinatude Labs
AppPublisherURL=https://github.com/Ordinatude-Labs/aerie
AppSupportURL=https://github.com/Ordinatude-Labs/aerie/issues
DefaultDirName={autopf}\Aerie
DefaultGroupName=Aerie
DisableProgramGroupPage=yes
OutputDir={#OutputDir}
OutputBaseFilename=aerie-{#AppVersion}-setup
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
PrivilegesRequired=admin
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
UninstallDisplayIcon={app}\aerie-hub.exe
; Signing is a build-time decision: pass /Ssigntool="signtool sign ... $f" when a
; certificate is available. An unsigned build is refused by the release gate.
LicenseFile=..\..\LICENSE
#if FileExists(AddBackslash(SourcePath) + "..\..\README.md")
InfoBeforeFile=..\..\README.md
#endif

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "addtopath"; Description: "Add Aerie to the system PATH"; GroupDescription: "Options:"; Flags: checkedonce
Name: "agentservice"; Description: "Register the agent as a Windows service (needs enrolment first)"; GroupDescription: "Options:"; Flags: unchecked

[Files]
Source: "{#SourceDir}\aerie-hub.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\aerie-agent.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\aerie-install.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
#if FileExists(AddBackslash(SourcePath) + "..\..\README.md")
Source: "..\..\README.md"; DestDir: "{app}"; Flags: ignoreversion isreadme
#endif

[Dirs]
; Only Administrators and SYSTEM. An inherited Users entry would let any local
; user read the database and the sealed keys.
Name: "{commonappdata}\Aerie"; Permissions: admins-full system-full
Name: "{commonappdata}\Aerie\logs"; Permissions: admins-full system-full

[Icons]
Name: "{group}\Aerie install plan"; Filename: "{cmd}"; Parameters: "/k ""{app}\aerie-install.exe"" --dry-run"; WorkingDir: "{app}"
Name: "{group}\Uninstall Aerie"; Filename: "{uninstallexe}"

[Run]
Filename: "{cmd}"; Parameters: "/k ""{app}\aerie-install.exe"" --dry-run"; Description: "Show the install plan (changes nothing)"; Flags: postinstall nowait skipifsilent unchecked
Filename: "{sys}\sc.exe"; Parameters: "create AerieAgent binPath= ""{app}\aerie-agent.exe"" connect start= auto"; Tasks: agentservice; Flags: runhidden
Filename: "{sys}\sc.exe"; Parameters: "start AerieAgent"; Tasks: agentservice; Flags: runhidden

[UninstallRun]
Filename: "{sys}\sc.exe"; Parameters: "stop AerieAgent"; Flags: runhidden; RunOnceId: "StopAgentService"
Filename: "{sys}\sc.exe"; Parameters: "delete AerieAgent"; Flags: runhidden; RunOnceId: "DeleteAgentService"

[Registry]
Root: HKLM; Subkey: "SYSTEM\CurrentControlSet\Control\Session Manager\Environment"; ValueType: expandsz; ValueName: "Path"; ValueData: "{olddata};{app}"; Tasks: addtopath; Check: NeedsAddPath('{app}')

[UninstallDelete]
; The data directory holds the database and the sealed keys. Removing it on
; uninstall would destroy the only copy, so it stays. The README says so.
Type: filesandordirs; Name: "{app}\logs"

[Code]
function NeedsAddPath(Param: string): Boolean;
var
  Existing: string;
begin
  if not RegQueryStringValue(HKLM,
    'SYSTEM\CurrentControlSet\Control\Session Manager\Environment',
    'Path', Existing) then
  begin
    Result := True;
    exit;
  end;
  Result := Pos(';' + Uppercase(Param) + ';', ';' + Uppercase(Existing) + ';') = 0;
end;

procedure CurStepChanged(CurStep: TSetupStep);
var
  ResultCode: Integer;
begin
  if CurStep = ssPostInstall then
  begin
    // The data directory is created under ProgramData, whose ACL lets every
    // local user read. Remove the inherited entries and grant only
    // Administrators (S-1-5-32-544) and SYSTEM (S-1-5-18).
    if not Exec('icacls.exe',
      ExpandConstant('"{commonappdata}\Aerie" /inheritance:r /grant:r *S-1-5-32-544:(OI)(CI)F *S-1-5-18:(OI)(CI)F'),
      '', SW_HIDE, ewWaitUntilTerminated, ResultCode) then
      MsgBox('The data directory permissions could not be set. Fix them before '
        + 'you enrol this machine: only Administrators and SYSTEM may read '
        + ExpandConstant('{commonappdata}\Aerie') + '.', mbError, MB_OK);
  end;
end;
