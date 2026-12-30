; Oinas GPUI Windows Installer (NSIS 3, per-user, Unicode)
Unicode True
ManifestDPIAware true
RequestExecutionLevel user
SetCompressor /SOLID lzma

!include "MUI2.nsh"
!include "FileFunc.nsh"
!include "LogicLib.nsh"
!include "Win\COM.nsh"

!ifndef APP_VERSION
  !define APP_VERSION "0.0.0"
!endif
!ifndef VI_VERSION
  !define VI_VERSION "0.0.0.0"
!endif
!ifndef ARCH
  !define ARCH "x64"
!endif
!ifndef SOURCE_DIR
  !error "SOURCE_DIR must be defined"
!endif
!ifndef OUT_FILE
  !error "OUT_FILE must be defined"
!endif
!ifndef ICON_FILE
  !error "ICON_FILE must be defined"
!endif

!define APP_NAME "Oinas"
!define APP_EXE "${APP_NAME}.exe"
!define PUBLISHER "${APP_NAME}"
!define REPO_URL "https://github.com/Ariember/Oinas"
!define LEGACY_NAME "Kettu"
!define LEGACY_UNINST_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\${LEGACY_NAME}"
!define RUN_KEY "Software\Microsoft\Windows\CurrentVersion\Run"
!define RUN_VALUE "${LEGACY_NAME} GPUI"
!define UNINST_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\${APP_NAME}"
!define APP_KEY "Software\${APP_NAME}"
!define PROTOCOL_SCHEME "kettu"
!define PROTOCOL_KEY "Software\Classes\${PROTOCOL_SCHEME}"

Name "${APP_NAME} ${APP_VERSION}"
OutFile "${OUT_FILE}"
InstallDir "$LOCALAPPDATA\Programs\${APP_NAME}"
InstallDirRegKey HKCU "${APP_KEY}" "InstallDir"
BrandingText "${APP_NAME} ${APP_VERSION} (${ARCH})"

VIProductVersion "${VI_VERSION}"
VIAddVersionKey "ProductName" "${APP_NAME}"
VIAddVersionKey "CompanyName" "${PUBLISHER}"
VIAddVersionKey "FileDescription" "${APP_NAME} Setup"
VIAddVersionKey "FileVersion" "${APP_VERSION}"
VIAddVersionKey "ProductVersion" "${APP_VERSION}"
VIAddVersionKey "LegalCopyright" "Copyright (c) Kettu Contributors (AGPL-3.0-only)"

!define MUI_ABORTWARNING
!define MUI_ICON "${ICON_FILE}"
!define MUI_UNICON "${ICON_FILE}"
!define MUI_FINISHPAGE_RUN "$INSTDIR\${APP_EXE}"

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH

!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES

!insertmacro MUI_LANGUAGE "English"
!insertmacro MUI_LANGUAGE "SimpChinese"

; Only upgrade this fork's GPUI installation. The Electron app also uses the old name.
Var LegacyDir
Function .onInit
  ReadRegStr $0 HKCU "${LEGACY_UNINST_KEY}" "URLInfoAbout"
  ReadRegStr $1 HKCU "${LEGACY_UNINST_KEY}" "InstallLocation"
  ${If} $0 == "https://github.com/Ariember/${LEGACY_NAME}"
  ${AndIf} $1 != ""
  ${AndIf} ${FileExists} "$1\runtime\desktop.cjs"
  ${AndIf} ${FileExists} "$1\${LEGACY_NAME}.exe"
    StrCpy $LegacyDir "$1"
    ReadRegStr $0 HKCU "${APP_KEY}" "InstallDir"
    ${If} $0 == ""
    ${AndIf} $INSTDIR == "$LOCALAPPDATA\Programs\${APP_NAME}"
      StrCpy $INSTDIR "$LegacyDir"
    ${EndIf}
  ${EndIf}
FunctionEnd

; An Electron shortcut can have the same name. Check its target without resolving it.
!macro DeleteLegacyShortcut path target
  !insertmacro ComHlpr_CreateInProcInstance ${CLSID_ShellLink} ${IID_IShellLink} r0 ""
  ${If} $0 P<> 0
    ${IUnknown::QueryInterface} $0 '("${IID_IPersistFile}",.r1)'
    ${If} $1 P<> 0
      ${IPersistFile::Load} $1 '("${path}",${STGM_READ}).r2'
      ${If} $2 = 0
        ${IShellLink::GetPath} $0 '(.r3,${NSIS_MAX_STRLEN},0,4).r2'
        ${If} $2 = 0
        ${AndIf} $3 == "${target}"
          Delete "${path}"
        ${EndIf}
      ${EndIf}
      ${IUnknown::Release} $1 ""
    ${EndIf}
    ${IUnknown::Release} $0 ""
  ${EndIf}
!macroend

Section "${APP_NAME}" SecMain
  SectionIn RO
  ; Remove any previous runtime copy so upgrades never leave stale worker files behind.
  RMDir /r "$INSTDIR\runtime"

  SetOutPath "$INSTDIR"
  File /r "${SOURCE_DIR}\*.*"

  WriteUninstaller "$INSTDIR\Uninstall.exe"

  ${If} $INSTDIR == $LegacyDir
    ; Keep the value name so a startup item disabled in Task Manager stays disabled.
    ReadRegStr $0 HKCU "${RUN_KEY}" "${RUN_VALUE}"
    ${If} $0 == '"$INSTDIR\${LEGACY_NAME}.exe" --live --opened-at-login'
      WriteRegStr HKCU "${RUN_KEY}" "${RUN_VALUE}" '"$INSTDIR\${APP_EXE}" --live --opened-at-login'
    ${EndIf}
    !insertmacro DeleteLegacyShortcut "$DESKTOP\${LEGACY_NAME}.lnk" "$INSTDIR\${LEGACY_NAME}.exe"
    !insertmacro DeleteLegacyShortcut "$SMPROGRAMS\${LEGACY_NAME}\${LEGACY_NAME}.lnk" "$INSTDIR\${LEGACY_NAME}.exe"
    !insertmacro DeleteLegacyShortcut "$SMPROGRAMS\${LEGACY_NAME}\Uninstall ${LEGACY_NAME}.lnk" "$INSTDIR\Uninstall.exe"
    Delete "$INSTDIR\${LEGACY_NAME}.exe"
    RMDir "$SMPROGRAMS\${LEGACY_NAME}"
    DeleteRegKey HKCU "${LEGACY_UNINST_KEY}"
    ReadRegStr $0 HKCU "Software\${LEGACY_NAME}" "InstallDir"
    ${If} $0 == $LegacyDir
      DeleteRegValue HKCU "Software\${LEGACY_NAME}" "InstallDir"
      DeleteRegKey /ifempty HKCU "Software\${LEGACY_NAME}"
    ${EndIf}
  ${EndIf}

  ; Start Menu and Desktop shortcuts.
  CreateDirectory "$SMPROGRAMS\${APP_NAME}"
  CreateShortcut "$SMPROGRAMS\${APP_NAME}\${APP_NAME}.lnk" "$INSTDIR\${APP_EXE}" "" "$INSTDIR\${APP_EXE}" 0
  CreateShortcut "$SMPROGRAMS\${APP_NAME}\Uninstall ${APP_NAME}.lnk" "$INSTDIR\Uninstall.exe"
  CreateShortcut "$DESKTOP\${APP_NAME}.lnk" "$INSTDIR\${APP_EXE}" "" "$INSTDIR\${APP_EXE}" 0

  ; Remember install path and register in Windows Installed Apps (per-user).
  WriteRegStr HKCU "${APP_KEY}" "InstallDir" "$INSTDIR"
  WriteRegStr HKCU "${UNINST_KEY}" "DisplayName" "${APP_NAME}"
  WriteRegStr HKCU "${UNINST_KEY}" "DisplayVersion" "${APP_VERSION}"
  WriteRegStr HKCU "${UNINST_KEY}" "Publisher" "${PUBLISHER}"
  WriteRegStr HKCU "${UNINST_KEY}" "URLInfoAbout" "${REPO_URL}"
  WriteRegStr HKCU "${UNINST_KEY}" "DisplayIcon" "$INSTDIR\${APP_EXE}"
  WriteRegStr HKCU "${UNINST_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINST_KEY}" "UninstallString" '"$INSTDIR\Uninstall.exe"'
  WriteRegStr HKCU "${UNINST_KEY}" "QuietUninstallString" '"$INSTDIR\Uninstall.exe" /S'
  WriteRegDWORD HKCU "${UNINST_KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINST_KEY}" "NoRepair" 1

  ; Register kettu:// custom URL protocol handler (per-user, HKCU).
  WriteRegStr HKCU "${PROTOCOL_KEY}" "" "URL:${APP_NAME} Protocol"
  WriteRegStr HKCU "${PROTOCOL_KEY}" "URL Protocol" ""
  WriteRegStr HKCU "${PROTOCOL_KEY}\DefaultIcon" "" "$INSTDIR\${APP_EXE},0"
  WriteRegStr HKCU "${PROTOCOL_KEY}\shell\open\command" "" '"$INSTDIR\${APP_EXE}" "%1"'

  ${GetSize} "$INSTDIR" "/S=0K" $0 $1 $2
  IntFmt $0 "0x%08X" $0
  WriteRegDWORD HKCU "${UNINST_KEY}" "EstimatedSize" "$0"
SectionEnd

Section "Uninstall"
  Delete "$DESKTOP\${APP_NAME}.lnk"
  RMDir /r "$SMPROGRAMS\${APP_NAME}"

  DeleteRegKey HKCU "${UNINST_KEY}"
  DeleteRegKey HKCU "${APP_KEY}"
  DeleteRegKey HKCU "${PROTOCOL_KEY}"

  RMDir /r "$INSTDIR\runtime"
  Delete "$INSTDIR\${APP_EXE}"
  Delete "$INSTDIR\LICENSE"
  Delete "$INSTDIR\LICENSE-EXCEPTION"
  Delete "$INSTDIR\rust-notices.txt"
  Delete "$INSTDIR\Uninstall.exe"
  RMDir "$INSTDIR"
SectionEnd
