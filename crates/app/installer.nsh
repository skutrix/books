; Additions to the Windows installer that Tauri makes. It includes this file and expands the NSIS_HOOK_ macros.
; `installer-test.ps1` checks them against a real installer.

; Tauri's installer asks whether to uninstall the version that is there, and suggests yes. An update needs no such
; question: Next on the welcome page goes straight to installing, over the old version and in its folder.
!define MUI_PAGE_CUSTOMFUNCTION_LEAVE UpdateInPlace

; The function is in this hook because it is expanded after the names it uses are defined.
!macro NSIS_HOOK_PREFINISHPAGE
  Function UpdateInPlace
    ReadRegStr $0 SHCTX "${UNINSTKEY}" "UninstallString"
    ${If} $0 == ""
      Return
    ${EndIf}
    ; Going back to an older version is not an update, and is still asked about.
    ReadRegStr $0 SHCTX "${UNINSTKEY}" "DisplayVersion"
    nsis_tauri_utils::SemverCompare "${VERSION}" $0
    Pop $0
    ${If} $0 = -1
      Return
    ${EndIf}
    ; Four pages on from the welcome page: past the question, the folder and the start menu, to installing.
    SendMessage $HWNDPARENT 0x408 4 0
    Abort
  FunctionEnd
!macroend

; "Delete the application data" removes these two folders with all that is in them. Early versions kept the books there,
; and an owner can choose a folder inside them. If either holds books or a copy of them, neither is deleted.
!macro NSIS_HOOK_PREUNINSTALL
  ${If} $DeleteAppDataCheckboxState = 1
    StrCpy $R0 ""
    ${Locate} "$APPDATA\${BUNDLEID}" "/L=F /M=books*.db" "un.BooksFound"
    ${If} $R0 == ""
      ${Locate} "$LOCALAPPDATA\${BUNDLEID}" "/L=F /M=books*.db" "un.BooksFound"
    ${EndIf}
    ${If} $R0 != ""
      StrCpy $DeleteAppDataCheckboxState 0
      MessageBox MB_ICONINFORMATION "Your books were kept. They are in this folder:$\n$\n$R0$\n$\nThe application data was not deleted, because the books are in it. If you no longer need them, delete that folder yourself." /SD IDOK
    ${EndIf}
  ${EndIf}
!macroend

Function un.BooksFound
  StrCpy $R0 $R8
  Push "StopLocate"
FunctionEnd
