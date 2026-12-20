Unicode true
RequestExecutionLevel user
SilentInstall silent
AutoCloseWindow true
OutFile "${STAGE}\ATK Bridge.exe"
Name "ATK Bridge"
Section
  SetOutPath "$EXEDIR"
  ClearErrors
  Exec '"$EXEDIR\atkbridge-host.exe"'
  IfErrors failed
  Exec '"$EXEDIR\atkbridge-ui.exe"'
  IfErrors failed
  Quit
failed:
  MessageBox MB_ICONSTOP "无法启动 ATK Bridge，请重新安装。"
  SetErrorLevel 1
SectionEnd
