Unicode true
!include "MUI2.nsh"
!include "x64.nsh"
!ifndef BIN_DIR
  !define BIN_DIR "..\\target\\x86_64-pc-windows-gnu\\release"
!endif
!ifndef OUT_FILE
  !define OUT_FILE "Tezgah-0.1.0-Kurulum-x64.exe"
!endif
Name "Tezgâh"
OutFile "${OUT_FILE}"
InstallDir "$LOCALAPPDATA\Programs\Tezgah"
InstallDirRegKey HKCU "Software\Tezgah" "InstallDir"
RequestExecutionLevel user
SetCompressor /SOLID lzma
ShowInstDetails show
ShowUninstDetails show

VIProductVersion "0.1.0.0"
VIAddVersionKey /LANG=1055 "ProductName" "Tezgâh"
VIAddVersionKey /LANG=1055 "FileDescription" "Tezgâh Windows x64 Kurulumu"
VIAddVersionKey /LANG=1055 "FileVersion" "0.1.0"
VIAddVersionKey /LANG=1055 "LegalCopyright" "Tezgâh"

!define MUI_ICON "tezgah.ico"
!define MUI_ABORTWARNING
!define MUI_FINISHPAGE_RUN "$INSTDIR\tezgah-masa.exe"
!define MUI_FINISHPAGE_RUN_TEXT "Tezgâh’ı aç"
!define MUI_WELCOMEPAGE_TITLE "Tezgâh Kurulumu"
!define MUI_WELCOMEPAGE_TEXT "Yerel proje derleme ve paketleme aracı.$\r$\n$\r$\nDerleyeceğiniz projeye göre Python, Node.js, Rust veya Android araçları ayrıca gerekebilir."
!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "Turkish"

Function .onInit
  ${IfNot} ${RunningX64}
    MessageBox MB_ICONSTOP "Bu kurulum Windows x64 içindir."
    Abort
  ${EndIf}
FunctionEnd

Section "Tezgâh"
  SetOutPath "$INSTDIR"
  File "${BIN_DIR}/tezgah.exe"
  File "${BIN_DIR}/tezgah-masa.exe"
  File "../BASLA.md"
  WriteUninstaller "$INSTDIR\Kaldir.exe"
  CreateDirectory "$SMPROGRAMS\Tezgah"
  CreateShortcut "$SMPROGRAMS\Tezgah\Tezgah.lnk" "$INSTDIR\tezgah-masa.exe"
  CreateShortcut "$SMPROGRAMS\Tezgah\Kaldir.lnk" "$INSTDIR\Kaldir.exe"
  WriteRegStr HKCU "Software\Tezgah" "InstallDir" "$INSTDIR"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Tezgah" "DisplayName" "Tezgâh"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Tezgah" "DisplayVersion" "0.1.0"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Tezgah" "UninstallString" '"$INSTDIR\Kaldir.exe"'
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Tezgah" "DisplayIcon" "$INSTDIR\tezgah-masa.exe"
  WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Tezgah" "NoModify" 1
  WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Tezgah" "NoRepair" 1
SectionEnd

Section "Uninstall"
  Delete "$SMPROGRAMS\Tezgah\Tezgah.lnk"
  Delete "$SMPROGRAMS\Tezgah\Kaldir.lnk"
  RMDir "$SMPROGRAMS\Tezgah"
  Delete "$INSTDIR\tezgah.exe"
  Delete "$INSTDIR\tezgah-masa.exe"
  Delete "$INSTDIR\BASLA.md"
  Delete "$INSTDIR\Kaldir.exe"
  RMDir "$INSTDIR"
  DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Tezgah"
  DeleteRegKey HKCU "Software\Tezgah"
SectionEnd
