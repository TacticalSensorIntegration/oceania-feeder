; Oceania Feeder installer (Inno Setup 6).
; Installs the feeder's programs and two Windows services, both oceania-feeder.exe, which keep them running and feed
; oceania.watch over TLS once the PC is linked to an account (or, as an advanced setting, to a host of the
; owner's own in feeder.ini). A fresh install feeds nowhere until one of the two is done.
; Nothing here has to do with the USB driver or with certificates: the driver for the RTL-SDR has its own installer
; (RtlSdrDriverSetup.exe, ../driver/driver.iss), run once per PC.
; Installing over an older version of itself keeps the settings and the account link. The feeder's first releases
; were called "ADSB Feeder": that one has to be uninstalled first (InitializeSetup).
;
; Compiled by windows/build.sh, which passes:
;   /DFeedHost=<host> /DFeedPort=<port>   written to feeder.ini on first install; the host is empty unless the build
;                                          names one (a private build for one's own aggregator)
;   /DFeedServer=<host>                    the server a linked feeder uses, written to helper.toml on first install
;   /DStageDir=<dir>                       directory holding the files to package
;   /DOutDir=<dir>                         where FeederSetup.exe is written
;
; Extra command-line switches for the finished installer:
;   /NOSERVICE     do not register or start the services
;   /LOCALSYSTEM   run the feeder service as LocalSystem instead of LocalService
;                  (the helper service always runs as LocalSystem: only it and administrators read the token)
;   /ACLTEST=<dir> for the tests under Wine only, which has no folder permissions: the permissions read back are
;                  taken from <dir>\helper.acl and <dir>\state.acl (icacls /save format) instead of the folders

#ifndef FeedHost
  #define FeedHost ""
#endif
#ifndef FeedPort
  #define FeedPort "30004"
#endif
#ifndef FeedServer
  #define FeedServer "feed.oceania.watch"
#endif
#ifndef StageDir
  ; Opened directly in the IDE: package the files sitting next to this script.
  #define StageDir SourcePath
#endif
#ifndef OutDir
  #define OutDir SourcePath + "out"
#endif

#define AppName "Oceania Feeder"
#define AppVersion "0.1.0-alpha"
; Its numbers alone, for the installer's file properties.
#define AppNumbers Copy(AppVersion, 1, Pos("-", AppVersion + "-") - 1)
#define SvcName "OceaniaFeeder"
#define HelperSvcName "OceaniaFeederHelper"
; "ADSB Feeder", the feeder's first releases.
#define OldUninstKey "{265C4723-B0DF-4BCC-88C0-E3B955EC9493}_is1"

[Setup]
AppId={{42F93DE8-1F58-4C10-B0B2-83E77C22D9F8}
AppName={#AppName}
AppVersion={#AppVersion}
AppPublisher=oceania.watch
AppPublisherURL=https://oceania.watch
VersionInfoVersion={#AppNumbers}
SetupIconFile=..\..\feeder\res\app.ico
WizardSmallImageFile=..\..\feeder\res\setup-58.bmp,..\..\feeder\res\setup-116.bmp
UninstallDisplayIcon={app}\OceaniaFeederTray.exe
DefaultDirName={autopf}\{#AppName}
DisableDirPage=yes
DisableProgramGroupPage=yes
PrivilegesRequired=admin
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
OutputDir={#OutDir}
OutputBaseFilename=FeederSetup
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
UninstallDisplayName={#AppName}
CloseApplications=no
SetupLogging=yes

[Dirs]
; Config and logs live outside Program Files so they survive upgrades and uninstall.
Name: "{commonappdata}\{#AppName}"; Flags: uninsneveruninstall
; The service account writes its logs here (LocalService is granted modify rights on logs and run in InstallService).
Name: "{commonappdata}\{#AppName}\logs"; Flags: uninsneveruninstall
; readsb writes aircraft.json / receiver.json here for the tray app's map page.
Name: "{commonappdata}\{#AppName}\run"; Flags: uninsneveruninstall
; helper (oceania-feeder's settings with the feeder's token, and helper\state) and state (link.ini for the feeder service)
; are not listed here: PrepareHelperFolders creates, closes and checks them, and has to see what was there before.

[Files]
Source: "{#StageDir}\*"; DestDir: "{app}"; Excludes: "*.iss,out\*"; Flags: ignoreversion recursesubdirs

[InstallDelete]
; The aircraft list: its file names change with its contents, so an old one would be added to, not replaced.
Type: filesandordirs; Name: "{app}\tray\map\db2"
; Copies that were still running for another user (MoveRunningTray).
Type: files; Name: "{app}\OceaniaFeederTray.exe.old*"

[Icons]
; The icon near the clock starts at every user's logon. From the Start menu it also opens the map, or the Account
; page while the PC isn't linked.
Name: "{commonstartup}\{#AppName} Tray"; Filename: "{app}\OceaniaFeederTray.exe"; Parameters: "--tray"
Name: "{autoprograms}\{#AppName}"; Filename: "{app}\OceaniaFeederTray.exe"

[Run]
Filename: "{app}\OceaniaFeederTray.exe"; Description: "Open {#AppName}"; Flags: nowait postinstall skipifsilent runasoriginaluser

[UninstallDelete]
Type: files; Name: "{app}\OceaniaFeederTray.exe.old*"
Type: filesandordirs; Name: "{commonappdata}\{#AppName}\run"

[Code]
type
  TGuidInts = record
    A, B, C, D: Integer;
  end;

function CoCreateGuid(var Guid: TGuidInts): Integer;
  external 'CoCreateGuid@ole32.dll stdcall';

function HasSwitch(const Name: String): Boolean;
var
  I: Integer;
begin
  Result := False;
  for I := 1 to ParamCount do
    if CompareText(ParamStr(I), '/' + Name) = 0 then
    begin
      Result := True;
      Exit;
    end;
end;

{ Runs a program hidden, waits for it, logs and returns its exit code (-1 if it could not start). }
function Run(const Exe, Params, WorkDir: String): Integer;
var
  RC: Integer;
begin
  if Exec(Exe, Params, WorkDir, SW_HIDE, ewWaitUntilTerminated, RC) then
    Result := RC
  else
    Result := -1;
  Log(Format('run: %s %s -> %d', [Exe, Params, Result]));
end;

function Sys(const Name: String): String;
begin
  Result := ExpandConstant('{sys}\') + Name;
end;

function DataDir: String;
begin
  Result := ExpandConstant('{commonappdata}\{#AppName}');
end;

{ A random UUID in the usual lower-case 8-4-4-4-12 form. }
function NewUuid: String;
var
  G: TGuidInts;
  S: String;
begin
  if CoCreateGuid(G) <> 0 then
    RaiseException('Could not generate a feeder UUID.');
  S := Lowercase(Format('%.8x%.8x%.8x%.8x', [G.A, G.B, G.C, G.D]));
  Result := Copy(S, 1, 8) + '-' + Copy(S, 9, 4) + '-' + Copy(S, 13, 4) + '-' +
            Copy(S, 17, 4) + '-' + Copy(S, 21, 12);
end;

const
  EVENT_MODIFY_STATE = $0002;

function WinOpenEvent(DesiredAccess: Cardinal; InheritHandle: Integer; Name: String): THandle;
  external 'OpenEventW@kernel32.dll stdcall';
function WinSetEvent(Handle: THandle): Integer;
  external 'SetEvent@kernel32.dll stdcall';
function WinCloseHandle(Handle: THandle): Integer;
  external 'CloseHandle@kernel32.dll stdcall';

{ Asks the tray app to close so its files can be replaced or removed and a reinstall does not leave the old }
{ version running from memory. The tray waits on a named event; this sets it and waits for the tray's }
{ single-instance mutex to go. No PowerShell or process killing: an installer that lists processes and }
{ force-kills one is what Defender's behaviour model flags (Trojan:Win32/Bearfoos.B!ml). }
{ Covers the tray in this session. }
procedure StopTray;
var
  H: THandle;
  I: Integer;
begin
  H := WinOpenEvent(EVENT_MODIFY_STATE, 0, 'Local\OceaniaFeederTray-Quit');
  if H = 0 then
  begin
    Log('tray: no quit event (not running in this session)');
    Exit;
  end;
  WinSetEvent(H);
  WinCloseHandle(H);
  for I := 1 to 40 do
  begin
    if not CheckForMutexes('Local\OceaniaFeederTray') then
    begin
      Log('tray: closed');
      Exit;
    end;
    Sleep(250);
  end;
  Log('tray: still running after 10 s');
end;

{ The icon of another signed-in user can't be closed from here, and Windows doesn't let a running program be }
{ replaced; it does let it be renamed. That icon goes on until its user signs out, and the next setup or the }
{ uninstaller deletes the file. (Not left for Windows to delete at its next start: setup won't run until then.) }
procedure MoveRunningTray;
var
  Exe, Old: String;
  I: Integer;
begin
  Exe := ExpandConstant('{app}\OceaniaFeederTray.exe');
  if not FileExists(Exe) or DeleteFile(Exe) then
    Exit;
  for I := 1 to 20 do
  begin
    Old := Exe + '.old' + IntToStr(I);
    if (not FileExists(Old) or DeleteFile(Old)) and RenameFile(Exe, Old) then
    begin
      Log('tray: still running for another user; renamed to ' + Old);
      Exit;
    end;
  end;
  Log('tray: could not be renamed');
end;

{ Stops and removes any existing service so its files can be replaced. }
procedure RemoveOneService(const Name: String);
var
  I: Integer;
begin
  Run(Sys('net.exe'), 'stop ' + Name, ExpandConstant('{sys}'));
  Run(Sys('sc.exe'), 'delete ' + Name, ExpandConstant('{sys}'));
  { 1060 = the service no longer exists. Deletion can lag while something holds a handle to it. }
  for I := 1 to 20 do
  begin
    if Run(Sys('sc.exe'), 'query ' + Name, ExpandConstant('{sys}')) = 1060 then
      Break;
    Sleep(500);
  end;
end;

procedure RemoveService;
begin
  RemoveOneService('{#SvcName}');
  RemoveOneService('{#HelperSvcName}');
  { No taskkill: each service ends the programs it runs when it stops, and net stop waits for that. }
end;

{ ---- The two folders oceania-feeder works with ------------------------------------------------------------------ }
{ helper: helper.toml with the feeder's token, and helper\state. SYSTEM (S-1-5-18) and Administrators }
{ (S-1-5-32-544) only, nothing inherited from ProgramData, inherited by everything inside: oceania-feeder saves }
{ helper.toml as a new file renamed into place, which takes the folder's permissions. }
{ state: link.ini for the feeder service. The same, plus read for Users (S-1-5-32-545) and LocalService (S-1-5-19, }
{ the account of that service), who must not write there: its values go into command lines. }
{ What was there before is kept only if it is ours: this installer made it before (the HelperFolders value under }
{ HKLM\Software\Oceania Feeder, which only administrators can write), and it is a real folder that is still closed. }
{ Anything else is renamed to <name>.old-<n> and left alone, and a new empty folder takes its place: a helper.toml }
{ found there could name another server. Then every time: owner Administrators for the folder and all in it, the }
{ permissions set, everything inside reset to inherit them, and the result read back with icacls /save. Unless }
{ that shows exactly the accounts above, the helper service is not installed. }

var
  AclTestDir: String;

function WinGetFileAttributes(Path: String): Cardinal;
  external 'GetFileAttributesW@kernel32.dll stdcall';

const
  FA_FOLDER = $10;
  FA_REPARSE = $400;
  MarkerKey = 'Software\{#AppName}';
  MarkerName = 'HelperFolders';

{ Something of any kind has this name (a folder, a file, a link, also one that leads nowhere). }
function PathTaken(const Path: String): Boolean;
begin
  Result := WinGetFileAttributes(Path) <> $FFFFFFFF;
end;

{ A folder of its own: not a file, and not a junction or link to somewhere else. }
function IsRealFolder(const Path: String): Boolean;
var
  A: Cardinal;
begin
  A := WinGetFileAttributes(Path);
  Result := (A <> $FFFFFFFF) and ((A and FA_FOLDER) <> 0) and
    ((A and FA_REPARSE) = 0);
end;

function AclTestParam: String;
var
  I: Integer;
  P: String;
begin
  Result := '';
  for I := 1 to ParamCount do
  begin
    P := ParamStr(I);
    if CompareText(Copy(P, 1, 9), '/ACLTEST=') = 0 then
      Result := Copy(P, 10, Length(P));
  end;
end;

{ The text of a file icacls /save wrote (UTF-16), as plain characters. Empty if it can't be read. }
function LoadAclFile(const Path: String): String;
var
  Raw: AnsiString;
  I: Integer;
  C: Char;
begin
  Result := '';
  if not LoadStringFromFile(Path, Raw) then
    Exit;
  for I := 1 to Length(Raw) do
  begin
    C := Chr(Ord(Raw[I]));
    { Every second byte is 0; a byte-order mark may lead. Names with other characters don't matter here. }
    if (Ord(C) >= 32) and (Ord(C) < 127) or (C = #10) then
      Result := Result + C;
  end;
end;

{ One entry "(type;flags;rights;;;account)" of a permission list. Sets Who to the account in its short form. }
function AceOk(const Ace: String; AllowReaders: Boolean; var Who: String; var Full: Boolean): Boolean;
var
  F: array[0..5] of String;
  I, N: Integer;
  S, Rights: String;
begin
  Result := False;
  S := Ace;
  N := 0;
  for I := 0 to 5 do
    F[I] := '';
  for I := 1 to Length(S) do
    if S[I] = ';' then
    begin
      N := N + 1;
      if N > 5 then
        Exit;
    end
    else
      F[N] := F[N] + S[I];
  if N <> 5 then
    Exit;
  if F[0] <> 'A' then
    Exit;
  Who := Uppercase(F[5]);
  if Who = 'S-1-5-18' then Who := 'SY';
  if Who = 'S-1-5-32-544' then Who := 'BA';
  if Who = 'S-1-5-32-545' then Who := 'BU';
  if Who = 'S-1-5-19' then Who := 'LS';
  Rights := Uppercase(F[2]);
  Full := (Rights = 'FA') or (Rights = '0X1F01FF');
  if Who = 'S-1-3-4' then Who := 'OW';
  { OW, "owner rights": oceania-feeder puts it on the helper.toml it writes. The owner is made Administrators here. }
  if (Who = 'SY') or (Who = 'BA') or (Who = 'OW') then
  begin
    Result := True;
    Exit;
  end;
  { Read and execute, however icacls spells it; nothing that writes. }
  if AllowReaders and ((Who = 'BU') or (Who = 'LS')) then
    Result := (Rights = '0X1200A9') or (Rights = 'FRFX') or (Rights = 'FXFR') or (Rights = 'GRGX') or
      (Rights = 'GXGR');
end;

{ Judges what icacls /save /T wrote for a folder: lines in pairs, a name and then its permissions "D:flags(..)(..)". }
{ True only if there is at least one permission line, the first (the folder itself) is protected from inheritance }
{ and gives SYSTEM and Administrators full control (and, for state, Users and LocalService read), and no line }
{ anywhere names any other account or a deny entry. Why says what was wrong. }
function AclTextOk(const Text: String; AllowReaders: Boolean; var Why: String): Boolean;
var
  Rest, Line, Flags, Ace, Who, Seen: String;
  P, Q, Lines: Integer;
  Full: Boolean;
begin
  Result := False;
  Why := 'nothing could be read back';
  Rest := Text;
  Lines := 0;
  while Rest <> '' do
  begin
    P := Pos(#10, Rest);
    if P = 0 then
    begin
      Line := Rest;
      Rest := '';
    end
    else
    begin
      Line := Copy(Rest, 1, P - 1);
      Rest := Copy(Rest, P + 1, Length(Rest));
    end;
    Line := Trim(Line);
    if Copy(Line, 1, 2) <> 'D:' then
      Continue;
    Lines := Lines + 1;
    { An integrity label, if any, follows the list as "S:..."; it grants nothing. }
    P := Pos(')S:', Line);
    if P > 0 then
      Line := Copy(Line, 1, P);
    P := Pos('(', Line);
    if P = 0 then
    begin
      Why := 'an empty permission list: ' + Line;
      Exit;
    end;
    Flags := Copy(Line, 3, P - 3);
    Line := Copy(Line, P, Length(Line));
    Seen := '';
    while Line <> '' do
    begin
      Q := Pos(')', Line);
      if (Line[1] <> '(') or (Q = 0) then
      begin
        Why := 'a permission list that can''t be read: ' + Line;
        Exit;
      end;
      Ace := Copy(Line, 2, Q - 2);
      Line := Copy(Line, Q + 1, Length(Line));
      Who := '';
      Full := False;
      if not AceOk(Ace, AllowReaders, Who, Full) then
      begin
        Why := 'an entry that must not be there: (' + Ace + ')';
        Exit;
      end;
      if Full or (Who = 'BU') or (Who = 'LS') then
        Seen := Seen + Who + ' ';
    end;
    if Lines = 1 then
    begin
      if Pos('P', Flags) = 0 then
      begin
        Why := 'the folder still inherits permissions (' + Flags + ')';
        Exit;
      end;
      if (Pos('SY ', Seen) = 0) or (Pos('BA ', Seen) = 0) then
      begin
        Why := 'SYSTEM or Administrators lack full control';
        Exit;
      end;
      if AllowReaders and ((Pos('BU ', Seen) = 0) or (Pos('LS ', Seen) = 0)) then
      begin
        Why := 'Users or LocalService can''t read';
        Exit;
      end;
    end;
  end;
  if Lines = 0 then
    Exit;
  Why := '';
  Result := True;
end;

{ Reads a folder's permissions (and those of everything in it) back and judges them. Leaf is helper or state. }
function FolderClosed(const Leaf: String; AllowReaders: Boolean): Boolean;
var
  Path, Saved, Why, Text: String;
begin
  Path := DataDir + '\' + Leaf;
  if AclTestDir <> '' then
    Saved := AclTestDir + '\' + Leaf + '.acl'
  else
  begin
    Saved := ExpandConstant('{tmp}\') + Leaf + '.acl';
    DeleteFile(Saved);
    { /L: a link found inside is looked at itself, never followed. }
    if Run(Sys('icacls.exe'), '"' + Path + '" /save "' + Saved + '" /T /L /Q', DataDir) <> 0 then
      DeleteFile(Saved);
  end;
  Text := LoadAclFile(Saved);
  Result := AclTextOk(Text, AllowReaders, Why);
  if Result then
    Log('permissions of ' + Path + ': as expected')
  else
  begin
    Log('permissions of ' + Path + ': NOT as expected: ' + Why);
    StringChangeEx(Text, #10, ' | ', True);
    Log('read back: ' + Copy(Text, 1, 1500));
  end;
end;

{ Renames what is in the way to <path>.old-<n>. False if it is still there afterwards. }
function MoveAside(const Path: String): Boolean;
var
  N: Integer;
  Dest: String;
begin
  for N := 1 to 99 do
  begin
    Dest := Path + '.old-' + IntToStr(N);
    if not PathTaken(Dest) then
    begin
      if RenameFile(Path, Dest) then
        Log('not made by this installer, so set aside: ' + Path + ' -> ' + Dest)
      else
        Log('could not set aside ' + Path);
      Break;
    end;
  end;
  Result := not PathTaken(Path);
end;

{ True if a new folder has nothing in it, as it must: whatever got in while it was being closed isn't ours. }
function FolderEmpty(const Path: String): Boolean;
var
  Found: TFindRec;
begin
  Result := True;
  if FindFirst(Path + '\*', Found) then
  begin
    try
      repeat
        if (Found.Name <> '.') and (Found.Name <> '..') then
          Result := False;
      until not FindNext(Found);
    finally
      FindClose(Found);
    end;
  end;
end;

{ Makes sure Leaf (helper or state) is a closed folder of ours. Fresh is set when it was newly made. }
function PrepareFolder(const Leaf: String; Ours, AllowReaders: Boolean; var Fresh: Boolean): Boolean;
var
  Path, Grant: String;
begin
  Result := False;
  Fresh := False;
  Path := DataDir + '\' + Leaf;
  if PathTaken(Path) then
  begin
    { Kept only if ours, a real folder and still closed, judged before anything is changed. }
    if not (Ours and IsRealFolder(Path) and FolderClosed(Leaf, AllowReaders)) then
      if not MoveAside(Path) then
        Exit;
  end;
  if not PathTaken(Path) then
  begin
    if not CreateDir(Path) then
    begin
      Log('could not create ' + Path);
      Exit;
    end;
    Fresh := True;
  end;
  if not IsRealFolder(Path) then
    Exit;
  { Owner first (an owner can always change permissions), for everything inside too. }
  if Run(Sys('icacls.exe'), '"' + Path + '" /setowner *S-1-5-32-544 /T /L /Q', DataDir) <> 0 then
    Exit;
  Grant := ' *S-1-5-18:(OI)(CI)F *S-1-5-32-544:(OI)(CI)F';
  if AllowReaders then
    Grant := Grant + ' *S-1-5-32-545:(OI)(CI)RX *S-1-5-19:(OI)(CI)RX';
  { A new folder has only inherited entries, and a kept one was just read as having ours only: with the inherited }
  { ones gone and ours set again, the list is exactly ours. }
  if Run(Sys('icacls.exe'), '"' + Path + '" /inheritance:r /grant:r' + Grant + ' /Q', DataDir) <> 0 then
    Exit;
  { Everything inside: only what the folder hands down. }
  if not FolderEmpty(Path) then
    if Run(Sys('icacls.exe'), '"' + Path + '\*" /reset /T /L /Q', DataDir) <> 0 then
      Exit;
  Result := FolderClosed(Leaf, AllowReaders);
end;

{ Users may replace position.ini, and anyone could have made either file before the first install. A link there would }
{ have the permissions below set on what it leads to, so anything but a plain file is renamed (/L in the commands: the }
{ link itself, should one appear in between). }
procedure SetAsideUnlessFile(const Path: String);
begin
  if PathTaken(Path) and ((WinGetFileAttributes(Path) and (FA_FOLDER or FA_REPARSE)) <> 0) then
    if not MoveAside(Path) then
      RaiseException('Not a plain file, and it can''t be renamed: ' + Path);
end;

{ Creates feeder.ini on first install only, so a reinstall or upgrade keeps the feeder's UUID and settings as they }
{ are. A new one names no host: the feeder then sends nowhere until the PC is linked to an oceania.watch account }
{ (the tray's Account tab) or the owner enters a host of their own in Settings. }
procedure WriteConfigIfAbsent;
var
  IniPath: String;
begin
  IniPath := DataDir + '\feeder.ini';
  SetAsideUnlessFile(IniPath);
  if FileExists(IniPath) then
  begin
    Log('keeping existing ' + IniPath);
    { Whoever made it, only administrators change it: their folder's permissions, and no others. }
    Run(Sys('icacls.exe'), '"' + IniPath + '" /setowner *S-1-5-32-544 /L /Q', DataDir);
    Run(Sys('icacls.exe'), '"' + IniPath + '" /reset /L /Q', DataDir);
    Exit;
  end;
  if not SaveStringToFile(IniPath,
       '[feeder]' + #13#10 +
       'host={#FeedHost}' + #13#10 +
       'port={#FeedPort}' + #13#10 +
       'uuid=' + NewUuid + #13#10 +
       'gain=auto' + #13#10, False) then
    RaiseException('Could not write ' + IniPath);
end;

{ position.ini holds the antenna position (lat, lon, alt...). Logged-in users (S-1-5-4, INTERACTIVE) may modify }
{ this one file, so the Antenna position page saves without an admin prompt. The services read only lat, lon }
{ and alt from it; host, port and uuid stay in feeder.ini, which only administrators can change. }
procedure WritePositionIfAbsent;
var
  PosPath: String;
begin
  PosPath := DataDir + '\position.ini';
  SetAsideUnlessFile(PosPath);
  if not FileExists(PosPath) then
    if not SaveStringToFile(PosPath, '[position]' + #13#10, False) then
      RaiseException('Could not write ' + PosPath);
  Run(Sys('icacls.exe'), '"' + DataDir + '\position.ini" /grant *S-1-5-4:M /L /C /Q', DataDir);
end;

{ Returns False when the folders could not be made safe: the helper service is then not installed. }
function PrepareHelperFolders: Boolean;
var
  Ours, FreshHelper, FreshState: Boolean;
  Marker: Cardinal;
  H, Toml: String;
begin
  Result := False;
  AclTestDir := AclTestParam;
  if AclTestDir <> '' then
    Log('TEST: permissions are read from ' + AclTestDir + ', not from the folders');
  Marker := 0;
  Ours := RegQueryDWordValue(HKLM, MarkerKey, MarkerName, Marker) and (Marker = 1);
  if Ours then
    Log('helper folders: this installer made them before; kept if still closed')
  else
    Log('helper folders: not made by this installer before; anything found there is set aside');
  { The data folder itself: owner Administrators, and the permissions a new folder under ProgramData gets, in case }
  { someone made it before the first install and kept rights to rename what is in it. Not what is inside. }
  Run(Sys('icacls.exe'), '"' + DataDir + '" /setowner *S-1-5-32-544 /L /Q', DataDir);
  Run(Sys('icacls.exe'), '"' + DataDir + '" /reset /L /Q', DataDir);
  H := DataDir + '\helper';
  if not PrepareFolder('helper', Ours, False, FreshHelper) then
    Exit;
  if FreshHelper and not FolderEmpty(H) then
  begin
    Log('the new ' + H + ' is not empty');
    Exit;
  end;
  if not PathTaken(H + '\state') then
    CreateDir(H + '\state');
  if not IsRealFolder(H + '\state') then
  begin
    Log(H + '\state is not a folder');
    Exit;
  end;
  if not PrepareFolder('state', Ours, True, FreshState) then
    Exit;
  if FreshState and not FolderEmpty(DataDir + '\state') then
  begin
    Log('the new ' + DataDir + '\state is not empty');
    Exit;
  end;
  { helper.toml names the server a linked feeder uses. Written only into the closed folder and only when there is }
  { none; oceania-feeder adds the token and UUID when the PC is linked and keeps the server line. }
  Toml := H + '\helper.toml';
  if FileExists(Toml) then
    Log('keeping existing ' + Toml)
  else if PathTaken(Toml) or not SaveStringToFile(Toml, 'server = "{#FeedServer}"' + #13#10, False) then
  begin
    Log('could not write ' + Toml);
    Exit;
  end;
  if not RegWriteDWordValue(HKLM, MarkerKey, MarkerName, 1) then
    Log('could not note the folders in the registry: the next install will set them aside and start again');
  Result := True;
end;

{ Registers oceania-feeder.exe as a service that keeps one Role's programs running, then starts it. }
function AddService(const Name, Display, Descr, Role, Account: String): Boolean;
var
  App: String;
begin
  App := ExpandConstant('{app}');
  Result := Run(Sys('sc.exe'), 'create ' + Name + ' binPath= "\"' + App + '\oceania-feeder.exe\" service ' + Role + '"' +
    ' start= auto DisplayName= "' + Display + '"' + Account, App) = 0;
  if not Result then
  begin
    SuppressibleMsgBox('The ' + Display + ' service could not be registered. See the setup log.', mbError, MB_OK, IDOK);
    Exit;
  end;
  Run(Sys('sc.exe'), 'description ' + Name + ' "' + Descr + '"', App);
  { Windows' default service permissions, plus start (RP) and stop (WP) for logged-in users (IU), so the tray can }
  { free a serial receiver to test it without an admin prompt. }
  Run(Sys('sc.exe'), 'sdset ' + Name + ' D:(A;;CCLCSWRPWPDTLOCRRC;;;SY)(A;;CCDCLCSWRPWPDTLOCRSDRCWDWO;;;BA)' +
    '(A;;CCLCSWRPWPLOCRRC;;;IU)(A;;CCLCSWLOCRRC;;;SU)S:(AU;FA;CCDCLCSWRPWPDTLOCRSDRCWDWO;;;WD)', App);
  Run(Sys('sc.exe'), 'failure ' + Name + ' reset= 86400 actions= restart/60000/restart/60000/restart/60000', App);
  if Run(Sys('sc.exe'), 'start ' + Name, App) <> 0 then
    SuppressibleMsgBox('The ' + Display + ' service was installed but did not start. See the logs in:' + #13#10 +
      DataDir + '\logs', mbError, MB_OK, IDOK);
end;

procedure InstallService(HelperOk: Boolean);
var
  App, Account: String;
begin
  { What needs the feeder's token: the connection to oceania.watch, ships and drones. As LocalSystem, which with }
  { Administrators is all that can read it. Left out when its folder could not be closed to other users. }
  if HelperOk then
    AddService('{#HelperSvcName}', '{#AppName} Helper',
      'Carries this feeder''s data to oceania.watch over TLS once the PC is linked to an account.', 'helper', '')
  else
    SuppressibleMsgBox('The folder that keeps this PC''s link to oceania.watch could not be protected, so the ' +
      'link service was not installed and this PC cannot be linked. Run the installer again; if this message ' +
      'comes back, send us the setup log.', mbError, MB_OK, IDOK);
  App := ExpandConstant('{app}');
  if HasSwitch('LOCALSYSTEM') then
    Account := ''
  else
  begin
    { Inno's Permissions parameter has no LocalService, so grant it by SID (S-1-5-19) with icacls. }
    Run(Sys('icacls.exe'), '"' + DataDir + '\logs" /grant *S-1-5-19:(OI)(CI)M /T /C /Q', App);
    Run(Sys('icacls.exe'), '"' + DataDir + '\run" /grant *S-1-5-19:(OI)(CI)M /T /C /Q', App);
    Account := ' obj= "NT AUTHORITY\LocalService" password= ""';
  end;
  { What decodes radio signals, without the token: readsb, MLAT, a serial receiver and AIS-catcher. }
  AddService('{#SvcName}', '{#AppName}', 'Receives aircraft and ships with this PC''s receivers, for oceania.watch once this PC is linked.',
    'feeder', Account);
end;

{ Two feeders on one PC would fight over the dongle and the ports, and this one doesn't take over the other's }
{ settings: the one called ADSB Feeder has to go first. }
function InitializeSetup: Boolean;
begin
  Result := not RegKeyExists(HKLM, 'Software\Microsoft\Windows\CurrentVersion\Uninstall\{#OldUninstKey}');
  if not Result then
    SuppressibleMsgBox('An older version of the feeder, "ADSB Feeder", is installed on this PC. Uninstall it first ' +
      '(Windows Settings, Apps, Installed apps), then run this installer again and link the PC to your account again.',
      mbError, MB_OK, IDOK);
end;

procedure CurStepChanged(CurStep: TSetupStep);
var
  HelperOk: Boolean;
begin
  if CurStep = ssInstall then
  begin
    StopTray;
    MoveRunningTray;
    RemoveService;
  end;
  if CurStep = ssPostInstall then
  begin
    WriteConfigIfAbsent;
    WritePositionIfAbsent;
    HelperOk := PrepareHelperFolders;
    if not HasSwitch('NOSERVICE') then
      InstallService(HelperOk);
  end;
end;

{ Uninstall removes the services, the program files and the firewall rules Settings made for an ANTSDR }
{ (tray\win.rs). feeder.ini, position.ini, the account link (helper, state) and the logs are left in place; the }
{ USB driver was never this installer's. }
procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usUninstall then
  begin
    StopTray;
    MoveRunningTray;
    RemoveService;
    Run(Sys('netsh.exe'), 'advfirewall firewall delete rule name="{#AppName} ANTSDR"', ExpandConstant('{sys}'));
  end;
end;
