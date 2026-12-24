; Installs Murmur RS for the current user. Built by scripts/bundle-windows.sh, which passes VERSION.
Unicode true
!include "MUI2.nsh"
!define NAME "Murmur RS"
!define KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\${NAME}"
Name "${NAME}"
OutFile "..\..\dist\Murmur RS ${VERSION} setup.exe"
InstallDir "$LOCALAPPDATA\Programs\${NAME}"
RequestExecutionLevel user
SetCompressor /SOLID lzma
!define MUI_ICON "murmur.ico"
!define MUI_UNICON "murmur.ico"
!insertmacro MUI_PAGE_INSTFILES
!define MUI_FINISHPAGE_RUN "$INSTDIR\murmur-rs.exe"
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

!macro CloseMurmur
  ; Not /T: an update's installer was started by Murmur, so that would end this as well.
  nsExec::Exec 'taskkill /F /IM murmur-rs.exe'
  Sleep 1000
!macroend

Section
  !insertmacro CloseMurmur
  RMDir /r "$INSTDIR\engines"
  SetOutPath "$INSTDIR"
  File "..\..\target\x86_64-pc-windows-msvc\release\murmur-rs.exe"
  File /r "..\licenses"
  SetOutPath "$INSTDIR\engines"
  File /r "..\..\vendor-bin\windows\transcribe"
  File /r "..\..\vendor-bin\windows\llama"
  SetOutPath "$INSTDIR"

  ; The engines need Microsoft's Visual C++ runtime. Most PCs have it; installing it asks for an administrator.
  SetRegView 64
  ReadRegDWORD $0 HKLM "SOFTWARE\Microsoft\VisualStudio\14.0\VC\Runtimes\x64" "Installed"
  SetRegView 32
  ReadRegDWORD $1 HKLM "SOFTWARE\Microsoft\VisualStudio\14.0\VC\Runtimes\x64" "Installed"
  ${If} $0 != 1
  ${AndIf} $1 != 1
    DetailPrint "Installing the Microsoft Visual C++ runtime..."
    File "/oname=$PLUGINSDIR\vc_redist.x64.exe" "..\..\vendor-bin\windows\vcredist\vc_redist.x64.exe"
    ExecShellWait "" "$PLUGINSDIR\vc_redist.x64.exe" "/install /quiet /norestart"
  ${EndIf}

  CreateShortcut "$SMPROGRAMS\${NAME}.lnk" "$INSTDIR\murmur-rs.exe"
  WriteUninstaller "$INSTDIR\uninstall.exe"
  WriteRegStr HKCU "${KEY}" "DisplayName" "${NAME}"
  WriteRegStr HKCU "${KEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${KEY}" "DisplayIcon" "$INSTDIR\murmur-rs.exe"
  WriteRegStr HKCU "${KEY}" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegDWORD HKCU "${KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${KEY}" "NoRepair" 1

  ; An update installs without a window and brings Murmur back itself.
  IfSilent 0 +2
    Exec '"$INSTDIR\murmur-rs.exe"'
SectionEnd

; Your recordings, notes, models and settings stay.
Section "Uninstall"
  !insertmacro CloseMurmur
  RMDir /r "$INSTDIR\engines"
  RMDir /r "$INSTDIR\licenses"
  Delete "$INSTDIR\murmur-rs.exe"
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"
  Delete "$SMPROGRAMS\${NAME}.lnk"
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "${NAME}"
  DeleteRegKey HKCU "${KEY}"
SectionEnd
