; The Windows installer, made with Inno Setup 6:
;   iscc /DVersion=1.0.0 /DProgram=C:\path\to\n4tsulink.exe packaging\windows\setup.iss
; It is for the current user only, so Windows asks for no administrator. N4TSULINK can also write
; in that folder, which is how it updates itself. src/installed.rs has the program's part.

[Setup]
AppId=N4TSULINK
AppName=N4TSULINK
AppVersion={#Version}
AppVerName=N4TSULINK
AppPublisher=N4TSUKI
AppPublisherURL=https://github.com/YAKITORIHOSHI/N4TSULINK
AppSupportURL=https://github.com/YAKITORIHOSHI/N4TSULINK/issues
VersionInfoVersion={#Version}
PrivilegesRequired=lowest
MinVersion=10.0
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
DefaultDirName={autopf}\N4TSULINK
DisableDirPage=yes
DisableProgramGroupPage=yes
; Setup ends the copy that runs by itself, in PrepareToInstall.
CloseApplications=no
SetupIconFile=..\..\assets\icon\icon.ico
WizardStyle=modern
WizardSmallImageFile=setup.bmp
UninstallDisplayIcon={app}\N4TSULINK.exe
Compression=lzma2/max
SolidCompression=yes
OutputDir=..\..\dist
OutputBaseFilename=N4TSULINK-Setup-windows-x64

[Messages]
ReadyLabel2a=Click Install to continue, or Back to change something.%n%nIf N4TSULINK is open, Setup closes it first. Your link, permissions and folders stay as they are.
ReadyLabel2b=Click Install to continue.%n%nIf N4TSULINK is open, Setup closes it first. Your link, permissions and folders stay as they are.
FinishedLabel=[name] is installed. Open it from the Start menu from now on.%n%nYou can delete the file that you downloaded.
FinishedLabelNoIcons=[name] is installed. Open it from the Start menu from now on.%n%nYou can delete the file that you downloaded.
ConfirmUninstall=Do you want to remove %1 from this computer? If it is open, your link goes offline.

[Tasks]
Name: desktop; Description: "{cm:CreateDesktopIcon}"; Flags: unchecked

[Files]
Source: "{#Program}"; DestDir: "{app}"; DestName: "N4TSULINK.exe"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\N4TSULINK"; Filename: "{app}\N4TSULINK.exe"
Name: "{autodesktop}\N4TSULINK"; Filename: "{app}\N4TSULINK.exe"; Tasks: desktop

[Registry]
; A start at sign-in moves to the installed copy. Whether it is on stays up to the user.
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "N4TSULINK"; ValueData: """{app}\N4TSULINK.exe"" start"; Check: StartsAtSignIn

[Run]
Filename: "{app}\N4TSULINK.exe"; Parameters: "{code:HowToOpen|window}"; Description: "Open N4TSULINK"; Flags: nowait postinstall skipifsilent
Filename: "{app}\N4TSULINK.exe"; Parameters: "{code:HowToOpen|tray}"; Flags: nowait skipifnotsilent; Check: WasOpen

[UninstallRun]
Filename: "{app}\N4TSULINK.exe"; Parameters: "close ""{app}\N4TSULINK.exe"""; RunOnceId: "close"

[UninstallDelete]
; What an interrupted update can leave there.
Type: files; Name: "{app}\N4TSULINK.exe.old"
Type: files; Name: "{app}\n4tsulink-update-*.exe"
Type: files; Name: "{app}\n4tsulink-check-*.exe"

[Code]
const
  Startup = 'Software\Microsoft\Windows\CurrentVersion\Run';
  StartupChoices = 'Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run';

var
  Open, Online: Boolean;

function Settings: String;
begin
  Result := ExpandConstant('{userappdata}\n4tsulink');
end;

function StartsAtSignIn: Boolean;
begin
  Result := RegValueExists(HKCU, Startup, 'N4TSULINK');
end;

function WasOpen: Boolean;
begin
  Result := Open;
end;

{ N4TSULINK takes these words after an update, too. }
function HowToOpen(Where: String): String;
begin
  Result := '';
  if Open then
    Result := 'resume ' + Where;
  if Open and Online then
    Result := Result + ' online';
end;

{ The new program knows how to end every older one, from wherever that runs. }
function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  Code: Integer;
begin
  Result := '';
  ExtractTemporaryFile('N4TSULINK.exe');
  if not Exec(ExpandConstant('{tmp}\N4TSULINK.exe'), ExpandConstant('close "{app}\N4TSULINK.exe"'), '', SW_HIDE, ewWaitUntilTerminated, Code) then
    Result := 'Windows did not let N4TSULINK start: ' + SysErrorMessage(Code)
  else if Code = 0 then
  begin
    Open := True;
    Online := FileExists(Settings + '\config\online');
  end
  { 3 means that none was open. }
  else if Code <> 3 then
    Result := 'N4TSULINK is still open. Quit it from its icon in the system tray, then try again.';
end;

procedure CurUninstallStepChanged(Step: TUninstallStep);
var
  Command: String;
begin
  if Step <> usPostUninstall then
    Exit;
  if RegQueryStringValue(HKCU, Startup, 'N4TSULINK', Command) and (Pos(Lowercase(ExpandConstant('"{app}\')), Lowercase(Command)) = 1) then
  begin
    RegDeleteValue(HKCU, Startup, 'N4TSULINK');
    RegDeleteValue(HKCU, StartupChoices, 'N4TSULINK');
  end;
  if DirExists(Settings) and (SuppressibleMsgBox('Do you also want to delete your N4TSULINK settings?' + #13#10#13#10 +
    'They are your link, permissions and folders. If you choose No, they are there again when you install N4TSULINK the next time.',
    mbConfirmation, MB_YESNO or MB_DEFBUTTON2, IDNO) = IDYES) then
    DelTree(Settings, True, True, True);
end;
