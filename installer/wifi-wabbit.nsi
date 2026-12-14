; wifi-wabbit – Windows installer (NSIS 3). Also builds on Linux:
;
;   makensis -DVERSION=0.7.0 -DSTAGE=<folder with wifi-wabbit.exe, README.md, CSV.md, LICENSE.txt, THIRD-PARTY-LICENSES.md> \
;            [-DOUTFILE=<setup.exe>] [-DICON=<wifi-wabbit.ico>] installer/wifi-wabbit.nsi
;
; The icon (default: assets/icon/generated/windows/wifi-wabbit.ico; relative paths are relative to this file, because
; makensis works in the script folder) is the icon of setup.exe and Uninstall.exe, is installed next to the program
; and used for the shortcuts and the entry in Add/Remove Programs.
;
; The version is passed in by the build (CI takes it from Cargo.toml): this file holds no copy of it.
;
; Installation       for the current user (no administrator rights: %LOCALAPPDATA%\Programs\wifi-wabbit)
;                    or for all users (C:\Program Files\wifi-wabbit) – chosen on a page of the installer.
; Silent             setup.exe /S [/CurrentUser | /AllUsers] [/D=C:\target\folder] [/DESKTOP]
;                    /DESKTOP = desktop shortcut
; Folder             For all users the folder page asks once more when the folder is not below Program Files: elsewhere
;                    (the root of C:\ for example) ordinary users can usually write, and could replace the program
;                    that an administrator later starts. Installing there anyway is possible. A silent installation
;                    is not asked (no page, no question).
; Uninstall          Add/Remove Programs, or "Uninstall.exe /S". Log files stay where they are.
;
; Logs are NOT written into the installation folder (Program Files is read-only for users):
; the program uses %LOCALAPPDATA%\wifi-wabbit\logs (see apps/desktop/src/main.rs).

Unicode true

!ifndef VERSION
  !error "Pass the version: makensis -DVERSION=x.y.z -DSTAGE=<folder> installer/wifi-wabbit.nsi"
!endif
; VERSION is numbers only (the file version of setup.exe); RELEASE is what the setup shows and how it is named:
; the same, or with the label of a pre-release (-DRELEASE=0.9.0-rc1)
!ifndef RELEASE
  !define RELEASE "${VERSION}"
!endif
!ifndef STAGE
  !error "Pass the folder with the files: -DSTAGE=<folder with wifi-wabbit.exe, README.md, CSV.md, LICENSE.txt, THIRD-PARTY-LICENSES.md>"
!endif
!ifndef OUTFILE
  !define OUTFILE "wifi-wabbit-${RELEASE}-windows-x86_64-setup.exe"
!endif
!ifndef ICON
  !define ICON "../assets/icon/generated/windows/wifi-wabbit.ico"
!endif

!define APP "wifi-wabbit"
!define UNINSTALL_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\${APP}"

Name "${APP} ${RELEASE}"
OutFile "${OUTFILE}"
SetCompressor /SOLID lzma
ManifestDPIAware true

; file properties of setup.exe (needs four numbers)
!pragma warning disable 9100
!searchparse "${VERSION}" "" V_MAJOR "." V_MINOR "." V_PATCH
VIProductVersion "${V_MAJOR}.${V_MINOR}.${V_PATCH}.0"
VIAddVersionKey "ProductName" "${APP}"
VIAddVersionKey "FileDescription" "${APP} setup"
VIAddVersionKey "FileVersion" "${RELEASE}"
VIAddVersionKey "ProductVersion" "${RELEASE}"
VIAddVersionKey "LegalCopyright" "Copyright (c) 2026 Markus Bossert (BSD 2-Clause License)"

!include MUI2.nsh
!include LogicLib.nsh
!include x64.nsh

; --- per user / all users ---
!define MULTIUSER_EXECUTIONLEVEL Highest
!define MULTIUSER_MUI
!define MULTIUSER_INSTALLMODE_COMMANDLINE
!define MULTIUSER_USE_PROGRAMFILES64
!define MULTIUSER_INSTALLMODE_INSTDIR "${APP}"
!define MULTIUSER_INSTALLMODE_INSTDIR_REGISTRY_KEY "Software\${APP}"
!define MULTIUSER_INSTALLMODE_INSTDIR_REGISTRY_VALUENAME "InstallDir"
!define MULTIUSER_INSTALLMODE_DEFAULT_REGISTRY_KEY "${UNINSTALL_KEY}"
!define MULTIUSER_INSTALLMODE_DEFAULT_REGISTRY_VALUENAME "UninstallString"
!include MultiUser.nsh

; --- pages ---
!define MUI_ICON "${ICON}"
!define MUI_UNICON "${ICON}"
!define MUI_ABORTWARNING
!define MUI_COMPONENTSPAGE_SMALLDESC
!define MUI_FINISHPAGE_RUN
!define MUI_FINISHPAGE_RUN_TEXT "$(TXT_RUN)"
!define MUI_FINISHPAGE_RUN_FUNCTION LaunchApp

!insertmacro MUI_PAGE_WELCOME
!insertmacro MULTIUSER_PAGE_INSTALLMODE
!insertmacro MUI_PAGE_COMPONENTS
!define MUI_PAGE_CUSTOMFUNCTION_LEAVE DirLeave
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH

!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES

!insertmacro MUI_LANGUAGE "English"
!insertmacro MUI_LANGUAGE "German"

LangString TXT_MAIN ${LANG_ENGLISH} "wifi-wabbit"
LangString TXT_MAIN ${LANG_GERMAN} "wifi-wabbit"
LangString TXT_DESKTOP ${LANG_ENGLISH} "Desktop shortcut"
LangString TXT_DESKTOP ${LANG_GERMAN} "Desktop-Verknüpfung"
LangString DESC_MAIN ${LANG_ENGLISH} "The program, the README, the CSV reference and the licenses, the Start menu entry and the uninstaller."
LangString DESC_MAIN ${LANG_GERMAN} "Das Programm, die README, die CSV-Referenz und die Lizenzen, der Startmenü-Eintrag und das Deinstallationsprogramm."
LangString DESC_DESKTOP ${LANG_ENGLISH} "Adds a shortcut to the desktop."
LangString DESC_DESKTOP ${LANG_GERMAN} "Legt eine Verknüpfung auf dem Desktop an."
LangString TXT_RUN ${LANG_ENGLISH} "Start wifi-wabbit"
LangString TXT_RUN ${LANG_GERMAN} "wifi-wabbit starten"
LangString MSG_NEED64 ${LANG_ENGLISH} "wifi-wabbit needs 64-bit Windows."
LangString MSG_NEED64 ${LANG_GERMAN} "wifi-wabbit benötigt ein 64-Bit-Windows."
LangString MSG_DIR_OPEN ${LANG_ENGLISH} "The folder$\r$\n$\r$\n$INSTDIR$\r$\n$\r$\nis not below Program Files. In a folder that ordinary users can write to, a user could replace wifi-wabbit.exe with another program, which an administrator would then start.$\r$\n$\r$\nInstall for all users into Program Files, or choose a folder that only administrators can write to.$\r$\n$\r$\nInstall into this folder anyway?"
LangString MSG_DIR_OPEN ${LANG_GERMAN} "Der Ordner$\r$\n$\r$\n$INSTDIR$\r$\n$\r$\nliegt nicht unter Program Files. In einem Ordner, in den normale Benutzer schreiben dürfen, könnte ein Benutzer wifi-wabbit.exe durch ein anderes Programm ersetzen, das dann ein Administrator startet.$\r$\n$\r$\nInstallieren Sie für alle Benutzer nach Program Files oder wählen Sie einen Ordner, in den nur Administratoren schreiben dürfen.$\r$\n$\r$\nTrotzdem in diesen Ordner installieren?"
LangString MSG_LOGS_KEPT ${LANG_ENGLISH} "Log and CSV files in %LOCALAPPDATA%\wifi-wabbit were kept."
LangString MSG_LOGS_KEPT ${LANG_GERMAN} "Protokoll- und CSV-Dateien in %LOCALAPPDATA%\wifi-wabbit wurden nicht gelöscht."

; --- installation ---
Section "$(TXT_MAIN)" SecMain
  SectionIn RO
  SetOutPath "$INSTDIR"
  File "${STAGE}\wifi-wabbit.exe"
  File "${STAGE}\README.md"
  File "${STAGE}\CSV.md"
  File "${STAGE}\LICENSE.txt"
  File "${STAGE}\THIRD-PARTY-LICENSES.md"
  File "${ICON}"
  WriteUninstaller "$INSTDIR\Uninstall.exe"

  CreateShortcut "$SMPROGRAMS\${APP}.lnk" "$INSTDIR\wifi-wabbit.exe" "" "$INSTDIR\wifi-wabbit.ico"

  ; $SHCTX = HKLM for all users, HKCU for the current user (set by MultiUser)
  WriteRegStr SHCTX "Software\${APP}" "InstallDir" "$INSTDIR"
  WriteRegStr SHCTX "Software\${APP}" "Version" "${RELEASE}"
  WriteRegStr SHCTX "${UNINSTALL_KEY}" "DisplayName" "${APP}"
  WriteRegStr SHCTX "${UNINSTALL_KEY}" "DisplayVersion" "${RELEASE}"
  WriteRegStr SHCTX "${UNINSTALL_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr SHCTX "${UNINSTALL_KEY}" "DisplayIcon" "$INSTDIR\wifi-wabbit.ico"
  WriteRegStr SHCTX "${UNINSTALL_KEY}" "UninstallString" '"$INSTDIR\Uninstall.exe" /$MultiUser.InstallMode'
  WriteRegStr SHCTX "${UNINSTALL_KEY}" "QuietUninstallString" '"$INSTDIR\Uninstall.exe" /$MultiUser.InstallMode /S'
  WriteRegDWORD SHCTX "${UNINSTALL_KEY}" "NoModify" 1
  WriteRegDWORD SHCTX "${UNINSTALL_KEY}" "NoRepair" 1
  SectionGetSize ${SecMain} $0
  WriteRegDWORD SHCTX "${UNINSTALL_KEY}" "EstimatedSize" $0
SectionEnd

Section /o "$(TXT_DESKTOP)" SecDesktop
  CreateShortcut "$DESKTOP\${APP}.lnk" "$INSTDIR\wifi-wabbit.exe" "" "$INSTDIR\wifi-wabbit.ico"
SectionEnd

!insertmacro MUI_FUNCTION_DESCRIPTION_BEGIN
  !insertmacro MUI_DESCRIPTION_TEXT ${SecMain} "$(DESC_MAIN)"
  !insertmacro MUI_DESCRIPTION_TEXT ${SecDesktop} "$(DESC_DESKTOP)"
!insertmacro MUI_FUNCTION_DESCRIPTION_END

Function .onInit
  ${IfNot} ${RunningX64}
    MessageBox MB_ICONSTOP "$(MSG_NEED64)" /SD IDOK
    Abort
  ${EndIf}
  SetRegView 64
  !insertmacro MULTIUSER_INIT

  ; silent installs: /DESKTOP picks the optional part
  ${GetParameters} $R0
  ${StrStr} $R1 $R0 "/DESKTOP"
  ${If} $R1 != ""
    SectionSetFlags ${SecDesktop} ${SF_SELECTED}
  ${EndIf}
FunctionEnd

; $R4 = 1 if $INSTDIR is the folder ${FOLDER} or lies below it. The next character must be a backslash or the end, so
; "C:\Program Filesx" is not "C:\Program Files". The comparison ignores case, like Windows.
!macro BelowFolder FOLDER
  StrLen $R1 "${FOLDER}"
  StrCpy $R2 $INSTDIR $R1
  ${If} $R2 == "${FOLDER}"
    StrCpy $R3 $INSTDIR 1 $R1
    ${If} $R3 == "\"
    ${OrIf} $R3 == ""
      StrCpy $R4 1
    ${EndIf}
  ${EndIf}
!macroend

; Leaving the folder page. For all users the folder should be one that only administrators can write to: below
; Program Files it is. Anywhere else the user is asked, and may go on. (A silent installation answers "yes" by itself.)
Function DirLeave
  ${If} $MultiUser.InstallMode == "AllUsers"
    StrCpy $R4 0
    !insertmacro BelowFolder "$PROGRAMFILES64"
    !insertmacro BelowFolder "$PROGRAMFILES32"
    ${If} $R4 == 0
      MessageBox MB_YESNO|MB_ICONEXCLAMATION|MB_DEFBUTTON2 "$(MSG_DIR_OPEN)" /SD IDYES IDYES +2
      Abort ; stay on the folder page
    ${EndIf}
  ${EndIf}
FunctionEnd

; The installer may run elevated; Explorer starts the program with the normal user token.
Function LaunchApp
  Exec '"$WINDIR\explorer.exe" "$INSTDIR\wifi-wabbit.exe"'
FunctionEnd

; --- removal ---
Function un.onInit
  SetRegView 64
  !insertmacro MULTIUSER_UNINIT
FunctionEnd

Section "Uninstall"
  Delete "$INSTDIR\wifi-wabbit.exe"
  Delete "$INSTDIR\README.md"
  Delete "$INSTDIR\CSV.md"
  Delete "$INSTDIR\LICENSE.txt"
  Delete "$INSTDIR\THIRD-PARTY-LICENSES.md"
  Delete "$INSTDIR\wifi-wabbit.ico"
  Delete "$INSTDIR\Uninstall.exe"
  RMDir "$INSTDIR"
  Delete "$SMPROGRAMS\${APP}.lnk"
  Delete "$DESKTOP\${APP}.lnk"
  DeleteRegKey SHCTX "${UNINSTALL_KEY}"
  DeleteRegKey SHCTX "Software\${APP}"
  DetailPrint "$(MSG_LOGS_KEPT)"
SectionEnd
