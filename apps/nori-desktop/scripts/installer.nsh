!macro NORI_KILL_LEFTOVER_SERVER
  nsExec::Exec `"$SYSDIR\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -NonInteractive -ExecutionPolicy Bypass -Command "Get-CimInstance Win32_Process | Where-Object { $$_.ExecutablePath -and $$_.ExecutablePath.Equals('$INSTDIR\resources\server\nori.exe', [StringComparison]::OrdinalIgnoreCase) } | ForEach-Object { Stop-Process -Id $$_.ProcessId -Force -ErrorAction SilentlyContinue }"`
  Pop $0
!macroend

# customInit runs before uninstallOldVersion and file extraction; customInstall runs too late.
!macro customInit
  !insertmacro NORI_KILL_LEFTOVER_SERVER
!macroend

!macro customUnInstall
  !insertmacro NORI_KILL_LEFTOVER_SERVER
!macroend
