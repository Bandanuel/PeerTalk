Unicode true
RequestExecutionLevel user
Name "PeerTalk"
OutFile "..\PeerTalk-Setup.exe"
InstallDir "$LOCALAPPDATA\Programs\PeerTalk"
Icon "ui\app.ico"
UninstallIcon "ui\app.ico"
SetCompressor /SOLID lzma
!include "MUI2.nsh"
!include "FileFunc.nsh"
!include "LogicLib.nsh"
!define MUI_ICON "ui\app.ico"
!define MUI_UNICON "ui\app.ico"
!define MUI_ABORTWARNING
!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!define MUI_FINISHPAGE_RUN "$INSTDIR\PeerTalk.exe"
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "Russian"
Section
  SetShellVarContext current
  SetOutPath "$INSTDIR"
  ReadINIStr $0 "$INSTDIR\installed.ini" "PeerTalk" "version"
  StrCmp $0 "0.1.0" install
  StrCmp $0 "0.1.1" install
  StrCmp $0 "0.2.0" install
  StrCmp $0 "0.3.0" install
  StrCmp $0 "0.4.0" install
  StrCmp $0 "0.4.1" install
  IfFileExists "$INSTDIR\PeerTalk.exe" collision
  IfFileExists "$INSTDIR\installed.ini" collision
  IfFileExists "$INSTDIR\Uninstall-PeerTalk.exe" collision install
  collision:
  MessageBox MB_ICONSTOP "Эта папка содержит одноимённые файлы. Выберите другую папку."
  Abort
  install:
  File "..\PeerTalk.exe"
  WriteINIStr "$INSTDIR\installed.ini" "PeerTalk" "version" "0.4.1"
  WriteUninstaller "$INSTDIR\Uninstall-PeerTalk.exe"
  ${GetParameters} $0
  ${GetOptions} $0 "/NOINTEGRATION" $1
  ${If} ${Errors}
  WriteINIStr "$INSTDIR\installed.ini" "PeerTalk" "shortcuts" "yes"
  CreateShortcut "$SMPROGRAMS\PeerTalk.lnk" "$INSTDIR\PeerTalk.exe"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\PeerTalk" "DisplayName" "PeerTalk"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\PeerTalk" "UninstallString" '$\"$INSTDIR\Uninstall-PeerTalk.exe$\"'
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\PeerTalk" "DisplayIcon" "$INSTDIR\PeerTalk.exe"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\PeerTalk" "DisplayVersion" "0.4.1"
  ${EndIf}
SectionEnd
Section "Uninstall"
  SetShellVarContext current
  ReadINIStr $1 "$INSTDIR\installed.ini" "PeerTalk" "shortcuts"
  ${If} $1 == "yes"
  Delete "$SMPROGRAMS\PeerTalk.lnk"
  ReadRegStr $0 HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "PeerTalk"
  StrCmp $0 '$\"$INSTDIR\PeerTalk.exe$\"' 0 +2
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "PeerTalk"
  DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\PeerTalk"
  ${EndIf}
  Delete "$INSTDIR\PeerTalk.exe"
  Delete "$INSTDIR\installed.ini"
  Delete "$INSTDIR\Uninstall-PeerTalk.exe"
  RMDir "$INSTDIR"
SectionEnd

