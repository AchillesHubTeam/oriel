; Chroma installer (per-user, no admin rights).
; Built in CI: makensis /DSTAGE=<staged app dir> /DVERSION=<x.y.z> installer\chroma.nsi
; Silent install (used by the in-app updater): chroma-setup.exe /S

Unicode true
RequestExecutionLevel user
SetCompressor /SOLID lzma

!ifndef STAGE
  !define STAGE "release-staging\app"
!endif
!ifndef VERSION
  !define VERSION "0.2.0"
!endif
!ifndef OUTFILE
  !define OUTFILE "..\release-assets\chroma-setup-${VERSION}.exe"
!endif

!include "MUI2.nsh"

Name "Chroma ${VERSION}"
OutFile "${OUTFILE}"
InstallDir "$LOCALAPPDATA\Programs\Chroma"
InstallDirRegKey HKCU "Software\Chroma" "InstallDir"

!ifndef ICONFILE
  !define ICONFILE "${STAGE}\chroma.ico"
!endif
!define MUI_ICON "${ICONFILE}"
!define MUI_UNICON "${ICONFILE}"
!define MUI_ABORTWARNING
!define MUI_FINISHPAGE_RUN "$INSTDIR\chroma.exe"
!define MUI_FINISHPAGE_RUN_TEXT "Launch Chroma"

!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

Section "Chroma" SecMain
  ; Stop a running instance so files can be replaced (silent updates
  ; quit the app first; this covers manual installs too).
  nsExec::ExecToLog 'taskkill /IM chroma.exe /F'
  nsExec::ExecToLog 'taskkill /IM cef-rs-helper.exe /F'
  Sleep 500

  SetOutPath "$INSTDIR"
  File /r "${STAGE}\*.*"

  CreateDirectory "$SMPROGRAMS\Chroma"
  CreateShortcut "$SMPROGRAMS\Chroma\Chroma.lnk" "$INSTDIR\chroma.exe" "" "$INSTDIR\chroma.ico" 0
  CreateShortcut "$DESKTOP\Chroma.lnk" "$INSTDIR\chroma.exe" "" "$INSTDIR\chroma.ico" 0

  WriteRegStr HKCU "Software\Chroma" "InstallDir" "$INSTDIR"
  WriteRegStr HKCU "Software\Chroma" "Version" "${VERSION}"
  WriteUninstaller "$INSTDIR\uninstall.exe"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Chroma" "DisplayName" "Chroma"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Chroma" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Chroma" "Publisher" "AchillesHubTeam"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Chroma" "DisplayIcon" "$INSTDIR\chroma.ico"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Chroma" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Chroma" "QuietUninstallString" '"$INSTDIR\uninstall.exe" /S'
  WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Chroma" "NoModify" 1
  WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Chroma" "NoRepair" 1
SectionEnd

Section "Uninstall"
  nsExec::ExecToLog 'taskkill /IM chroma.exe /F'
  nsExec::ExecToLog 'taskkill /IM cef-rs-helper.exe /F'
  Sleep 500

  Delete "$SMPROGRAMS\Chroma\Chroma.lnk"
  RMDir "$SMPROGRAMS\Chroma"
  Delete "$DESKTOP\Chroma.lnk"
  DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Chroma"
  DeleteRegKey HKCU "Software\Chroma"
  RMDir /r "$INSTDIR"
SectionEnd
