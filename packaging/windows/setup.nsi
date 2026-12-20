Unicode true
RequestExecutionLevel user
ManifestDPIAware true
SetCompressor /SOLID lzma
!include "MUI2.nsh"
!include "x64.nsh"
!define UNKEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\ATK.ChromaBridge"
Name "ATK Bridge"
OutFile "${STAGE}\ATK-Bridge-Setup-x64.exe"
InstallDir "$LOCALAPPDATA\Programs\ATKBridge"
VIProductVersion "0.1.0.0"
VIAddVersionKey "ProductName" "ATK Bridge"
VIAddVersionKey "FileDescription" "ATK Bridge 安装程序"
VIAddVersionKey "FileVersion" "0.1.0"
VIAddVersionKey "LegalCopyright" "Copyright 2026 ATK.ChromaBridge contributors"
!define MUI_ABORTWARNING
!define MUI_WELCOMEPAGE_TITLE "安装 ATK Bridge"
!define MUI_WELCOMEPAGE_TEXT "将为当前用户安装灯光控制界面、托盘后台及 RP2040-Zero 烧录固件。$\r$\n$\r$\n支持读取本机 LampArray 驱动和 RP2040-Zero 灯阵，并内置 RP2040-Zero UF2 烧录功能。默认不安装内核驱动，可在组件页按需勾选。$\r$\n$\r$\n更新前，请在系统托盘中退出旧版 ATK Bridge。"
!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_COMPONENTS
!insertmacro MUI_PAGE_INSTFILES
!define MUI_FINISHPAGE_RUN "$INSTDIR\ATK Bridge.exe"
!define MUI_FINISHPAGE_RUN_TEXT "启动 ATK Bridge"
!define MUI_FINISHPAGE_RUN_NOTCHECKED
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "SimpChinese"

!macro CheckClosed
  System::Call 'kernel32::OpenMutexW(i 0x100000, i 0, w "Local\ATK.ChromaBridge.Host") p.r0'
  ${If} $0 == 0
    System::Call 'kernel32::OpenMutexW(i 0x100000, i 0, w "Local\ATK.ChromaBridge.App") p.r0'
  ${EndIf}
  ${If} $0 != 0
    System::Call 'kernel32::CloseHandle(p r0)'
    MessageBox MB_ICONSTOP "请从系统托盘退出 ATK Bridge，再重试。" /SD IDOK
    SetErrorLevel 2
    Abort
  ${EndIf}
!macroend

Function .onInit
  ${IfNot} ${RunningX64}
    MessageBox MB_ICONSTOP "需要 64 位 Windows。" /SD IDOK
    Abort
  ${EndIf}
  SetRegView 64
  !insertmacro CheckClosed
FunctionEnd

Section "ATK Bridge 主程序与 RP2040-Zero 固件" SEC_CORE
  SectionIn RO
  SetOutPath "$INSTDIR"
  SetOverwrite on
  File "${STAGE}\ATK Bridge.exe"
  File "${APP}\atkbridge-host.exe"
  File "${APP}\atkbridge-ui.exe"
  File "${CRT}\vcruntime140.dll"
  File /oname=LICENSE.txt "..\..\LICENSE"
  SetOutPath "$INSTDIR\firmware"
  File "${FW}\ATK-Zero-Lab.uf2"
  SetOutPath "$INSTDIR\driver"
  File "..\..\drivers\ATK.VirtualLampArray\package-abi-v2\ATK.VirtualLampArray.inf"
  File "..\..\drivers\ATK.VirtualLampArray\package-abi-v2\ATK.VirtualLampArray.sys"
  File "..\..\drivers\ATK.VirtualLampArray\package-abi-v2\atk.virtuallamparray.cat"
  SetOutPath "$INSTDIR"
  WriteUninstaller "$INSTDIR\Uninstall.exe"
  CreateShortcut "$SMPROGRAMS\ATK Bridge.lnk" "$INSTDIR\ATK Bridge.exe"
  WriteRegStr HKCU "${UNKEY}" "DisplayName" "ATK Bridge"
  WriteRegStr HKCU "${UNKEY}" "DisplayVersion" "0.1.0"
  WriteRegStr HKCU "${UNKEY}" "DisplayIcon" "$INSTDIR\ATK Bridge.exe"
  WriteRegStr HKCU "${UNKEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNKEY}" "UninstallString" '"$INSTDIR\Uninstall.exe"'
  WriteRegDWORD HKCU "${UNKEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNKEY}" "NoRepair" 1
SectionEnd

Section /o "安装虚拟 LampArray 驱动 (可选，需管理员与测试签名)" SEC_DRIVER
  ExecWait '"$SYSDIR\pnputil.exe" /add-driver "$INSTDIR\driver\ATK.VirtualLampArray.inf" /install' $0
  ${If} $0 != 0
    DetailPrint "pnputil 返回 $0（若宿主机未开启测试签名，请改用 RP2040-Zero USB 方案）"
  ${EndIf}
SectionEnd

Function un.onInit
  SetRegView 64
  !insertmacro CheckClosed
FunctionEnd

Section "Uninstall"
  ReadRegStr $0 HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "ATK.ChromaBridge.Host"
  ${If} $0 == '"$INSTDIR\atkbridge-host.exe"'
    DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "ATK.ChromaBridge.Host"
  ${EndIf}
  Delete "$SMPROGRAMS\ATK Bridge.lnk"
  Delete "$INSTDIR\firmware\ATK-Zero-Lab.uf2"
  RMDir "$INSTDIR\firmware"
  Delete "$INSTDIR\driver\ATK.VirtualLampArray.inf"
  Delete "$INSTDIR\driver\ATK.VirtualLampArray.sys"
  Delete "$INSTDIR\driver\atk.virtuallamparray.cat"
  RMDir "$INSTDIR\driver"
  Delete "$INSTDIR\atkbridge-host.exe"
  Delete "$INSTDIR\atkbridge-ui.exe"
  Delete "$INSTDIR\ATK Bridge.exe"
  Delete "$INSTDIR\vcruntime140.dll"
  Delete "$INSTDIR\LICENSE.txt"
  Delete "$INSTDIR\Uninstall.exe"
  RMDir "$INSTDIR"
  DeleteRegKey HKCU "${UNKEY}"
SectionEnd
