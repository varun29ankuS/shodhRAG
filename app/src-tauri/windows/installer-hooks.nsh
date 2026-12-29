; Shodh.exe can stay in use for a moment after Shodh was closed: its process is still going
; away, or an antivirus reads the file. An install without questions (an update, or /S) then
; stopped at once with exit code 2, as the program it found could not be closed; or, with no
; program to be found, skipped the file and reported success over the old app. So it is closed
; here, again and again for up to 15 seconds, until the file can be written; and a silent
; install that still cannot stops before it changes anything. With a person at the installer
; only a moment is waited: whether an open Shodh is closed is theirs to say, just after this.
!macro NSIS_HOOK_PREINSTALL
  Push $R7
  Push $R8
  Push $R9
  StrCpy $R7 "free"
  ${If} ${FileExists} "$INSTDIR\${MAINBINARYNAME}.exe"
    StrCpy $R7 "in use"
    StrCpy $R8 8
    ${If} ${Silent}
    ${OrIf} $PassiveMode = 1
      StrCpy $R8 60
    ${EndIf}
    ${Do}
      ClearErrors
      ; Opens the file for writing and writes nothing.
      FileOpen $R9 "$INSTDIR\${MAINBINARYNAME}.exe" a
      ${IfNot} ${Errors}
        FileClose $R9
        StrCpy $R7 "free"
        ${ExitDo}
      ${EndIf}
      ${If} ${Silent}
      ${OrIf} $PassiveMode = 1
        !insertmacro RestartManager_ShutdownFile "$INSTDIR\${MAINBINARYNAME}.exe" $R9
      ${EndIf}
      Sleep 250
      IntOp $R8 $R8 - 1
    ${LoopUntil} $R8 <= 0
    ClearErrors
  ${EndIf}
  ${If} $R7 == "in use"
  ${AndIf} ${Silent}
    Abort
  ${EndIf}
  Pop $R9
  Pop $R8
  Pop $R7
!macroend

; What the uninstaller removes that Shodh itself wrote for its notifications
; (src/notifications/win_toast.rs): the class Windows calls for a click, and the
; app's identity in the notification centre. An update keeps both: the new
; version writes them again.
!macro NSIS_HOOK_POSTUNINSTALL
  ${If} $UpdateMode <> 1
    DeleteRegKey HKCU "Software\Classes\CLSID\{6F1C2A7E-9B54-4E0B-A3D7-58C0E4B1D92A}"
    DeleteRegKey HKCU "Software\Classes\AppUserModelId\${BUNDLEID}"
  ${EndIf}
!macroend
