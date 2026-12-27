; The installer NOAH and people use. Built by `cargo xtask installer`, which passes VERSION, DIST and OUT.
; /S  quiet    /R  open the program afterwards (NOAH, when it was open before an update)
Unicode true
!include MUI2.nsh
!include FileFunc.nsh
!include LogicLib.nsh

!define PRODUCT "Cast"
; What the program was called before 0.5.0. Its folder and its place in the registry keep that name, so that
; an update replaces what is there and NOAH finds it.
!define KEPT "CastNoah"
!define AUTHOR "Thanakorn Ruenayu"
!define UNINSTALL "Software\Microsoft\Windows\CurrentVersion\Uninstall\${KEPT}"

Name "${PRODUCT}"
OutFile "${OUT}"
InstallDir "$LOCALAPPDATA\Programs\${KEPT}"
RequestExecutionLevel user
SetCompressor /SOLID lzma
VIProductVersion "${VERSION}.0"
VIAddVersionKey "ProductName" "${PRODUCT}"
VIAddVersionKey "FileDescription" "${PRODUCT} installer"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "ProductVersion" "${VERSION}"
VIAddVersionKey "LegalCopyright" "© 2026 ${AUTHOR} (github.com/thanakorn-official)"
VIAddVersionKey "CompanyName" "${AUTHOR}"

!define MUI_ICON "..\crates\host\assets\icon.ico"
!define MUI_UNICON "..\crates\host\assets\icon.ico"
!define MUI_FINISHPAGE_RUN "$INSTDIR\castnoah.exe"
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "Thai"
!insertmacro MUI_LANGUAGE "English"

LangString OPEN ${LANG_THAI} "ปิด Cast ก่อน แล้วลองใหม่"
LangString OPEN ${LANG_ENGLISH} "Close Cast first, then try again."

LangString ADB ${LANG_THAI} "กำลังโหลด Android SDK Platform-Tools จาก Google ถ้าคอมยังไม่มี"
LangString ADB ${LANG_ENGLISH} "Downloading Android SDK Platform-Tools from Google, unless this PC has them"
LangString LATER ${LANG_THAI} "ยังโหลดไม่ได้ Cast จะโหลดเองเมื่อเปิด"
LangString LATER ${LANG_ENGLISH} "Not downloaded. Cast will do it when it is opened."

; Never ends the program by force: a virtual display that vanishes at once can freeze every screen. The
; window is asked to close, as its own button does, and given time to take its displays down.
!macro CloseProgram UN
Function ${UN}CloseProgram
  ${IfNot} ${FileExists} "$INSTDIR\castnoah.exe"
    Return
  ${EndIf}
  StrCpy $1 0
  ${Do}
    ClearErrors
    FileOpen $0 "$INSTDIR\castnoah.exe" a
    ${IfNot} ${Errors}
      FileClose $0
      Return
    ${EndIf}
    ${If} $1 == 0
      ; Since 0.4.0 the program can go on without its window, and this one ends it.
      FindWindow $2 "CastNoahTray"
      ${If} $2 == 0
        FindWindow $2 "" "CastNoah"
      ${EndIf}
      ${If} $2 <> 0
        System::Call 'user32::PostMessageW(p r2, i 0x10, p 0, p 0)'
      ${EndIf}
    ${EndIf}
    IntOp $1 $1 + 1
    Sleep 250
  ${LoopUntil} $1 > 80
  ${IfNot} ${Silent}
    MessageBox MB_ICONEXCLAMATION|MB_OK "$(OPEN)"
  ${EndIf}
  SetErrorLevel 2
  Quit
FunctionEnd
!macroend
!insertmacro CloseProgram ""
!insertmacro CloseProgram "un."

Section
  Call CloseProgram
  SetOutPath "$INSTDIR"
  ClearErrors
  File "${DIST}\castnoah.exe"
  File "${DIST}\castnoah.apk"
  File "${DIST}\castnoah.version"
  File "THIRD-PARTY-LICENSES.txt"
  WriteUninstaller "$INSTDIR\uninstall.exe"
  ${If} ${Errors}
    SetErrorLevel 2
    Abort
  ${EndIf}
  ; The shortcut and the program start in the last folder set here. Not in $INSTDIR: the adb server outlives
  ; the program and would hold on to the folder it was started in, so uninstalling could not remove it.
  SetOutPath "$PROFILE"
  Delete "$SMPROGRAMS\${KEPT}.lnk"
  CreateShortcut "$SMPROGRAMS\${PRODUCT}.lnk" "$INSTDIR\castnoah.exe"
  WriteRegStr HKCU "${UNINSTALL}" "DisplayName" "${PRODUCT}"
  WriteRegStr HKCU "${UNINSTALL}" "DisplayIcon" "$INSTDIR\castnoah.exe"
  WriteRegStr HKCU "${UNINSTALL}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UNINSTALL}" "Publisher" "${AUTHOR}"
  WriteRegStr HKCU "${UNINSTALL}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINSTALL}" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegDWORD HKCU "${UNINSTALL}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINSTALL}" "NoRepair" 1
  ${GetSize} "$INSTDIR" "/S=0K" $0 $1 $2
  WriteRegDWORD HKCU "${UNINSTALL}" "EstimatedSize" $0
  ; The device tools come with the program. Without a connection it gets them itself later.
  DetailPrint "$(ADB)"
  nsExec::Exec '"$INSTDIR\castnoah.exe" --get-adb'
  Pop $0
  ${If} $0 != 0
    DetailPrint "$(LATER)"
  ${EndIf}
  ${GetParameters} $0
  ClearErrors
  ${GetOptions} $0 "/R" $1
  ${IfNot} ${Errors}
  ${AndIf} ${Silent}
    Exec '"$INSTDIR\castnoah.exe"'
  ${EndIf}
SectionEnd

; The user's choices stay in %LOCALAPPDATA%\CastNoah.
Section "Uninstall"
  Call un.CloseProgram
  ; What opens it as administrator, if the user chose that. Windows asks for permission then, and only then.
  nsExec::Exec '"$INSTDIR\castnoah.exe" --admin-task off'
  Pop $0
  Delete "$INSTDIR\castnoah.exe"
  Delete "$INSTDIR\castnoah.apk"
  Delete "$INSTDIR\castnoah.version"
  Delete "$INSTDIR\THIRD-PARTY-LICENSES.txt"
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"
  Delete "$SMPROGRAMS\${PRODUCT}.lnk"
  DeleteRegKey HKCU "${UNINSTALL}"
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "${KEPT}"
SectionEnd
