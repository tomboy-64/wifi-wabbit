; wifi-wabbit – Windows installer (NSIS 3). Also builds on Linux:
;
;   makensis -DVERSION=0.7.0 -DSTAGE=<folder with wifi-wabbit.exe, README.md, README-de.md> \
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
; Silent             setup.exe /S [/CurrentUser | /AllUsers] [/D=C:\target\folder] [/DESKTOP] [/DNSLOG]
;                    /DESKTOP = desktop shortcut, /DNSLOG = enable the DNS client log (all users only)
; Uninstall          Add/Remove Programs, or "Uninstall.exe /S". Log files stay where they are.
;
; Logs are NOT written into the installation folder (Program Files is read-only for users):
; the program uses %LOCALAPPDATA%\wifi-wabbit\logs (see apps/desktop/src/main.rs).

Unicode true

!ifndef VERSION
  !error "Pass the version: makensis -DVERSION=x.y.z -DSTAGE=<folder> installer/wifi-wabbit.nsi"
!endif
!ifndef STAGE
  !error "Pass the folder with the files: -DSTAGE=<folder with wifi-wabbit.exe, README.md, README-de.md>"
!endif
!ifndef OUTFILE
  !define OUTFILE "wifi-wabbit-${VERSION}-windows-x86_64-setup.exe"
!endif
!ifndef ICON
  !define ICON "../assets/icon/generated/windows/wifi-wabbit.ico"
!endif

!define APP "wifi-wabbit"
!define UNINSTALL_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\${APP}"

Name "${APP} ${VERSION}"
OutFile "${OUTFILE}"
SetCompressor /SOLID lzma
ManifestDPIAware true

; file properties of setup.exe (needs four numbers); no copyright holder is named in the project
!pragma warning disable 9100
!searchparse "${VERSION}" "" V_MAJOR "." V_MINOR "." V_PATCH
VIProductVersion "${V_MAJOR}.${V_MINOR}.${V_PATCH}.0"
VIAddVersionKey "ProductName" "${APP}"
VIAddVersionKey "FileDescription" "${APP} setup"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "ProductVersion" "${VERSION}"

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
!define MULTIUSER_INSTALLMODE_FUNCTION OnInstallMode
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
LangString TXT_DNS ${LANG_ENGLISH} "Enable DNS latency measurement (administrator)"
LangString TXT_DNS ${LANG_GERMAN} "DNS-Latenzmessung aktivieren (Administrator)"
LangString DESC_MAIN ${LANG_ENGLISH} "The program, the README files, the Start menu entry and the uninstaller."
LangString DESC_MAIN ${LANG_GERMAN} "Das Programm, die README-Dateien, der Startmenü-Eintrag und das Deinstallationsprogramm."
LangString DESC_DESKTOP ${LANG_ENGLISH} "Adds a shortcut to the desktop."
LangString DESC_DESKTOP ${LANG_GERMAN} "Legt eine Verknüpfung auf dem Desktop an."
LangString DESC_DNS ${LANG_ENGLISH} "Turns on the Windows event log Microsoft-Windows-DNS-Client/Operational, the source of the DNS latency card (the program has a button for the same step). Only for an installation for all users. Uninstalling does not turn the log off again, other programs may use it."
LangString DESC_DNS ${LANG_GERMAN} "Schaltet das Windows-Ereignisprotokoll Microsoft-Windows-DNS-Client/Operational ein, die Quelle der DNS-Latenz-Karte (das Programm hat dafür auch eine Schaltfläche). Nur bei einer Installation für alle Benutzer. Das Deinstallieren schaltet das Protokoll nicht wieder aus, andere Programme können es nutzen."
LangString TXT_RUN ${LANG_ENGLISH} "Start wifi-wabbit"
LangString TXT_RUN ${LANG_GERMAN} "wifi-wabbit starten"
LangString MSG_NEED64 ${LANG_ENGLISH} "wifi-wabbit needs 64-bit Windows."
LangString MSG_NEED64 ${LANG_GERMAN} "wifi-wabbit benötigt ein 64-Bit-Windows."
LangString MSG_DNS_FAILED ${LANG_ENGLISH} "The DNS client log could not be enabled (exit code below). The program offers the same step as a button."
LangString MSG_DNS_FAILED ${LANG_GERMAN} "Das DNS-Client-Protokoll ließ sich nicht einschalten (Exit-Code unten). Das Programm bietet denselben Schritt als Schaltfläche an."
LangString MSG_LOGS_KEPT ${LANG_ENGLISH} "Log and CSV files in %LOCALAPPDATA%\wifi-wabbit were kept."
LangString MSG_LOGS_KEPT ${LANG_GERMAN} "Protokoll- und CSV-Dateien in %LOCALAPPDATA%\wifi-wabbit wurden nicht gelöscht."

; --- installation ---
Section "$(TXT_MAIN)" SecMain
  SectionIn RO
  SetOutPath "$INSTDIR"
  File "${STAGE}\wifi-wabbit.exe"
  File "${STAGE}\README.md"
  File "${STAGE}\README-de.md"
  File "${ICON}"
  WriteUninstaller "$INSTDIR\Uninstall.exe"

  CreateShortcut "$SMPROGRAMS\${APP}.lnk" "$INSTDIR\wifi-wabbit.exe" "" "$INSTDIR\wifi-wabbit.ico"

  ; $SHCTX = HKLM for all users, HKCU for the current user (set by MultiUser)
  WriteRegStr SHCTX "Software\${APP}" "InstallDir" "$INSTDIR"
  WriteRegStr SHCTX "Software\${APP}" "Version" "${VERSION}"
  WriteRegStr SHCTX "${UNINSTALL_KEY}" "DisplayName" "${APP}"
  WriteRegStr SHCTX "${UNINSTALL_KEY}" "DisplayVersion" "${VERSION}"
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

; The same command as the button "Enable DNS measurement" in the program (backend-windows/src/elevate.rs).
Section /o "$(TXT_DNS)" SecDns
  ${DisableX64FSRedirection}
  nsExec::ExecToLog '"$SYSDIR\wevtutil.exe" sl Microsoft-Windows-DNS-Client/Operational /e:true'
  Pop $0
  ${EnableX64FSRedirection}
  ${If} $0 != 0
    DetailPrint "$(MSG_DNS_FAILED)"
    DetailPrint "wevtutil: $0"
  ${EndIf}
SectionEnd

!insertmacro MUI_FUNCTION_DESCRIPTION_BEGIN
  !insertmacro MUI_DESCRIPTION_TEXT ${SecMain} "$(DESC_MAIN)"
  !insertmacro MUI_DESCRIPTION_TEXT ${SecDesktop} "$(DESC_DESKTOP)"
  !insertmacro MUI_DESCRIPTION_TEXT ${SecDns} "$(DESC_DNS)"
!insertmacro MUI_FUNCTION_DESCRIPTION_END

; Called by MultiUser whenever the install mode is set: the DNS log needs administrator rights.
Function OnInstallMode
  ${If} $MultiUser.InstallMode == "AllUsers"
    SectionSetFlags ${SecDns} 0
  ${Else}
    SectionSetFlags ${SecDns} ${SF_RO}
  ${EndIf}
FunctionEnd

Function .onInit
  ${IfNot} ${RunningX64}
    MessageBox MB_ICONSTOP "$(MSG_NEED64)" /SD IDOK
    Abort
  ${EndIf}
  SetRegView 64
  !insertmacro MULTIUSER_INIT

  ; silent installs: /DESKTOP and /DNSLOG pick the optional parts
  ${GetParameters} $R0
  ${StrStr} $R1 $R0 "/DESKTOP"
  ${If} $R1 != ""
    SectionSetFlags ${SecDesktop} ${SF_SELECTED}
  ${EndIf}
  ${StrStr} $R1 $R0 "/DNSLOG"
  ${If} $R1 != ""
  ${AndIf} $MultiUser.InstallMode == "AllUsers"
    SectionSetFlags ${SecDns} ${SF_SELECTED}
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
  Delete "$INSTDIR\README-de.md"
  Delete "$INSTDIR\wifi-wabbit.ico"
  Delete "$INSTDIR\Uninstall.exe"
  RMDir "$INSTDIR"
  Delete "$SMPROGRAMS\${APP}.lnk"
  Delete "$DESKTOP\${APP}.lnk"
  DeleteRegKey SHCTX "${UNINSTALL_KEY}"
  DeleteRegKey SHCTX "Software\${APP}"
  DetailPrint "$(MSG_LOGS_KEPT)"
SectionEnd
