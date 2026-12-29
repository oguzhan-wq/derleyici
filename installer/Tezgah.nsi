Unicode true
!include "MUI2.nsh"
!include "x64.nsh"
!ifndef BIN_DIR
  !define BIN_DIR "..\target\x86_64-pc-windows-gnu\release"
!endif
!define VERSION "0.3.0"
!define REG_APP "Software\Tezgah"
!define REG_UNINSTALL "Software\Microsoft\Windows\CurrentVersion\Uninstall\Tezgah"
!ifndef OUT_FILE
  !define OUT_FILE "Tezgah-${VERSION}-Kurulum-x64.exe"
!endif
Name "Tezgâh"
OutFile "${OUT_FILE}"
InstallDir "$LOCALAPPDATA\Programs\Tezgah"
InstallDirRegKey HKCU "${REG_APP}" "InstallDir"
RequestExecutionLevel user
SetCompressor /SOLID lzma
ShowInstDetails show
ShowUninstDetails show

VIProductVersion "${VERSION}.0"
VIAddVersionKey /LANG=1055 "ProductName" "Tezgâh"
VIAddVersionKey /LANG=1055 "FileDescription" "Tezgâh Windows x64 Kurulumu"
VIAddVersionKey /LANG=1055 "FileVersion" "${VERSION}"
VIAddVersionKey /LANG=1055 "ProductVersion" "${VERSION}"
VIAddVersionKey /LANG=1055 "LegalCopyright" "Tezgâh"

!define MUI_ICON "tezgah.ico"
!define MUI_ABORTWARNING
!define MUI_FINISHPAGE_RUN "$INSTDIR\tezgah-masa.exe"
!define MUI_FINISHPAGE_RUN_TEXT "Tezgâh’ı aç"
!define MUI_WELCOMEPAGE_TITLE "Tezgâh Kurulumu"
!define MUI_WELCOMEPAGE_TEXT "Yerel proje derleme ve paketleme aracı.$\r$\n$\r$\nDerleyeceğiniz projeye göre Python, Node.js, Rust, CMake veya Android araçları ayrıca gerekebilir."
!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "Turkish"

Function .onInit
  ${IfNot} ${RunningX64}
    MessageBox MB_ICONSTOP "Bu kurulum Windows x64 içindir." /SD IDOK
    Abort
  ${EndIf}
FunctionEnd

Section "Tezgâh"
  SetShellVarContext current
  SetOutPath "$INSTDIR"
  File "${BIN_DIR}\tezgah.exe"
  File "${BIN_DIR}\tezgah-masa.exe"
  File "..\BASLA.md"
  WriteUninstaller "$INSTDIR\Kaldir.exe"
  CreateDirectory "$SMPROGRAMS\Tezgah"
  CreateShortcut "$SMPROGRAMS\Tezgah\Tezgah.lnk" "$INSTDIR\tezgah-masa.exe"
  CreateShortcut "$SMPROGRAMS\Tezgah\Kaldir.lnk" "$INSTDIR\Kaldir.exe"
  WriteRegStr HKCU "${REG_APP}" "InstallDir" "$INSTDIR"
  WriteRegStr HKCU "${REG_UNINSTALL}" "DisplayName" "Tezgâh"
  WriteRegStr HKCU "${REG_UNINSTALL}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${REG_UNINSTALL}" "UninstallString" '"$INSTDIR\Kaldir.exe"'
  WriteRegStr HKCU "${REG_UNINSTALL}" "DisplayIcon" "$INSTDIR\tezgah-masa.exe"
  WriteRegStr HKCU "${REG_UNINSTALL}" "InstallLocation" "$INSTDIR"
  WriteRegDWORD HKCU "${REG_UNINSTALL}" "NoModify" 1
  WriteRegDWORD HKCU "${REG_UNINSTALL}" "NoRepair" 1
SectionEnd

Section "Uninstall"
  SetShellVarContext current
  ; Do not unregister another installation or remove user-owned settings.
  ReadRegStr $0 HKCU "${REG_APP}" "InstallDir"
  ${If} $0 == $INSTDIR
    Delete "$SMPROGRAMS\Tezgah\Tezgah.lnk"
    Delete "$SMPROGRAMS\Tezgah\Kaldir.lnk"
    RMDir "$SMPROGRAMS\Tezgah"
    DeleteRegValue HKCU "${REG_APP}" "InstallDir"
    DeleteRegKey /ifempty HKCU "${REG_APP}"
  ${EndIf}
  ReadRegStr $0 HKCU "${REG_UNINSTALL}" "InstallLocation"
  ${If} $0 == $INSTDIR
    DeleteRegValue HKCU "${REG_UNINSTALL}" "DisplayName"
    DeleteRegValue HKCU "${REG_UNINSTALL}" "DisplayVersion"
    DeleteRegValue HKCU "${REG_UNINSTALL}" "UninstallString"
    DeleteRegValue HKCU "${REG_UNINSTALL}" "DisplayIcon"
    DeleteRegValue HKCU "${REG_UNINSTALL}" "InstallLocation"
    DeleteRegValue HKCU "${REG_UNINSTALL}" "NoModify"
    DeleteRegValue HKCU "${REG_UNINSTALL}" "NoRepair"
    DeleteRegKey /ifempty HKCU "${REG_UNINSTALL}"
  ${EndIf}
  ; Never recurse into user projects or cached build outputs.
  Delete "$INSTDIR\tezgah.exe"
  Delete "$INSTDIR\tezgah-masa.exe"
  Delete "$INSTDIR\BASLA.md"
  Delete "$INSTDIR\Kaldir.exe"
  RMDir "$INSTDIR"
SectionEnd
