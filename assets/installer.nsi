; Installs for the current user only, so Windows never asks for an administrator.
Target amd64-unicode
!include MUI2.nsh
!ifndef VERSION
  !define VERSION 0.4.0
!endif
Name "FastClip"
OutFile "..\dist\FastClip Setup.exe"
InstallDir "$LOCALAPPDATA\Programs\FastClip"
RequestExecutionLevel user
SetCompressor /SOLID lzma
BrandingText " "
!define KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\FastClip"
!define MUI_ICON "fastclip.ico"
!define MUI_UNICON "fastclip.ico"
!define MUI_FINISHPAGE_TITLE "FastClip is installed"
!define MUI_FINISHPAGE_TEXT "It sits in the tray and holds the last 30 seconds. Press Alt+F8 to keep them."
!define MUI_FINISHPAGE_RUN "$INSTDIR\fastclip.exe"
!define MUI_FINISHPAGE_RUN_TEXT "Open FastClip"
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"
VIProductVersion "${VERSION}.0"
VIAddVersionKey "ProductName" "FastClip"
VIAddVersionKey "FileDescription" "FastClip Setup"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "LegalCopyright" ""

Section
  SetOutPath "$INSTDIR"
  IfFileExists "$INSTDIR\fastclip.exe" 0 +2
    ExecWait '"$INSTDIR\fastclip.exe" --quit'
  File "..\target\x86_64-pc-windows-gnu\release\fastclip.exe"
  WriteUninstaller "$INSTDIR\uninstall.exe"
  ; Version 0.1 was called Nab: carry its settings over, then remove it.
  IfFileExists "$LOCALAPPDATA\Programs\Nab\uninstall.exe" 0 +7
    ExecWait '"$LOCALAPPDATA\Programs\Nab\nab.exe" --quit'
    ExecWait '"$INSTDIR\fastclip.exe" --adopt'
    ExecWait '"$LOCALAPPDATA\Programs\Nab\uninstall.exe" /S _?=$LOCALAPPDATA\Programs\Nab'
    Delete "$LOCALAPPDATA\Programs\Nab\uninstall.exe"
    RMDir "$LOCALAPPDATA\Programs\Nab"
    SetOutPath "$INSTDIR"
  CreateShortcut "$SMPROGRAMS\FastClip.lnk" "$INSTDIR\fastclip.exe"
  WriteRegStr HKCU "${KEY}" "DisplayName" "FastClip"
  WriteRegStr HKCU "${KEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${KEY}" "Publisher" "FastClip"
  WriteRegStr HKCU "${KEY}" "DisplayIcon" "$INSTDIR\fastclip.exe"
  WriteRegStr HKCU "${KEY}" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegDWORD HKCU "${KEY}" "EstimatedSize" 800
  WriteRegDWORD HKCU "${KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${KEY}" "NoRepair" 1
SectionEnd

; Clips are never touched.
Section Uninstall
  ExecWait '"$INSTDIR\fastclip.exe" --quit'
  ExecWait '"$INSTDIR\fastclip.exe" --disconnect'
  Delete "$INSTDIR\fastclip.exe"
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"
  Delete "$SMPROGRAMS\FastClip.lnk"
  Delete "$LOCALAPPDATA\FastClip\*.txt"
  RMDir /r "$LOCALAPPDATA\FastClip\buffer"
  RMDir /r "$LOCALAPPDATA\FastClip\share"
  RMDir "$LOCALAPPDATA\FastClip"
  Delete "$APPDATA\FastClip\settings.txt"
  RMDir "$APPDATA\FastClip"
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "FastClip"
  DeleteRegKey HKCU "${KEY}"
SectionEnd
