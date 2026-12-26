!macro NORI_KILL_LEFTOVER_SERVER
  Push $R4
  Push $R5
  Push $R6
  Push $R7
  Push $R8
  Push $R9

  # Strip trailing backslashes so drive-root INSTDIR (D:\) does not produce D:\\resources\...
  StrCpy $R5 "$INSTDIR"
  nori_instdir_strip_loop:
    StrLen $R6 $R5
    IntCmp $R6 2 nori_instdir_strip_done nori_instdir_strip_done
    IntOp $R6 $R6 - 1
    StrCpy $R7 $R5 1 $R6
    StrCmp $R7 "\" nori_instdir_strip_cut nori_instdir_strip_done
  nori_instdir_strip_cut:
    StrCpy $R5 $R5 $R6
    Goto nori_instdir_strip_loop
  nori_instdir_strip_done:

  # Escape single quotes in $INSTDIR for PowerShell single-quoted strings (e.g. O'Brien -> O''Brien).
  StrCpy $R9 "$R5\resources\server\nori.exe"
  StrCpy $R8 ""
  StrLen $R5 $R9
  StrCpy $R6 0
  nori_quote_loop:
    IntCmp $R6 $R5 nori_quote_done
    StrCpy $R7 $R9 1 $R6
    StrCmp $R7 "'" nori_quote_escape nori_quote_append
  nori_quote_escape:
    StrCpy $R8 "$R8''"
    Goto nori_quote_next
  nori_quote_append:
    StrCpy $R8 "$R8$R7"
  nori_quote_next:
    IntOp $R6 $R6 + 1
    Goto nori_quote_loop
  nori_quote_done:

  nsExec::Exec `"$SYSDIR\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -NonInteractive -ExecutionPolicy Bypass -Command "Get-CimInstance Win32_Process -ErrorAction SilentlyContinue | Where-Object { $$_.ExecutablePath -and $$_.ExecutablePath.Equals('$R8', [StringComparison]::OrdinalIgnoreCase) } | ForEach-Object { Stop-Process -Id $$_.ProcessId -Force -ErrorAction SilentlyContinue }"`
  Pop $R4
  # Best-effort cleanup: log non-zero PowerShell exit codes and continue install/uninstall.
  IntCmp $R4 0 nori_cleanup_ok
    DetailPrint "Nori leftover server cleanup incomplete (PowerShell exit code $R4); continuing."
  nori_cleanup_ok:

  Pop $R9
  Pop $R8
  Pop $R7
  Pop $R6
  Pop $R5
  Pop $R4
!macroend

# customInit runs before uninstallOldVersion and file extraction; customInstall runs too late.
!macro customInit
  !insertmacro NORI_KILL_LEFTOVER_SERVER
!macroend

!macro customUnInstall
  !insertmacro NORI_KILL_LEFTOVER_SERVER
!macroend
