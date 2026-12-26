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
