; Installateur Windows de l'IDEuh natif (ideuh-native), sans Tauri. Voir native/README.md.
;
;   makensis -INPUTCHARSET UTF8 -DVERSION=X.Y.Z -DEXE=chemin\ideuh-native.exe [-DOUTFILE=...] installer.nsi
;
; Il REMPLACE l'installateur que Tauri v2 générait : les utilisateurs le reçoivent par la mise à jour
; intégrée de la version Tauri. Toutes les valeurs ci-dessous doivent donc rester les siennes.
;
; Source : gabarit NSIS de tauri-bundler 2.10.1, celui de `@tauri-apps/cli` 2.12.1
; (la CLI avec laquelle la CI construisait les versions Tauri 0.4.x). Étiquette
; `tauri-cli-v2.12.1` de https://github.com/tauri-apps/tauri, dossier
; crates/tauri-bundler/src/bundle/windows/nsis/ : installer.nsi, utils.nsh, mod.rs.
;
; - PRODUCTNAME "IDEuh"          : `productName` de la configuration Tauri 0.4.x.
; - BUNDLEID "fr.jibaymcs.ideuh" : `identifier` du même fichier.
; - MANUFACTURER "jibaymcs"      : mod.rs, `publisher()` (absent ici), sinon
;                                  `bundle_id.split('.').nth(1)`.
; - Mode "currentUser"           : mod.rs, `install_mode` par défaut (aucune section `nsis`).
;                                  installer.nsi : `RequestExecutionLevel user`, HKCU.
; - Dossier                      : installer.nsi, `.onInit` : "$LOCALAPPDATA\${PRODUCTNAME}",
;                                  puis RestorePreviousInstallLocation (valeur par défaut de
;                                  HKCU "Software\jibaymcs\IDEuh").
; - Clé de désinstallation       : installer.nsi, UNINSTKEY =
;                                  "Software\Microsoft\Windows\CurrentVersion\Uninstall\${PRODUCTNAME}"
; - Exécutable "ideuh.exe"       : installer.nsi, "$INSTDIR\${MAINBINARYNAME}.exe". mod.rs prend le
;                                  nom du binaire cargo (`main_binary.name()`), "ideuh"
;                                  (crate de la version Tauri), faute de `mainBinaryName`.
; - Raccourcis                   : pas de `start_menu_folder`, donc "$SMPROGRAMS\IDEuh.lnk" et
;                                  "$DESKTOP\IDEuh.lnk", AppUserModelID = BUNDLEID.
;
; Options (celles du gabarit et du plugin de mise à jour 2.13.3) :
;   /P       passif : progression seule, aucune question (sauf IDEuh encore ouvert)
;   /S       silencieux : aucune fenêtre ; échoue (code 1) si IDEuh reste ouvert
;   /R       relance IDEuh après une installation passive ou silencieuse
;   /UPDATE  mise à jour : les raccourcis ne sont pas recréés
;   /ARGS …  arguments de la relance ; tout ce qui suit lui appartient
;   /NS      pas de raccourci
;   /D=…     dossier d'installation (NSIS, en dernier)

Unicode true
ManifestDPIAware true
ManifestDPIAwareness PerMonitorV2
SetCompressor /SOLID lzma

!ifndef VERSION
  !error "Définir la version : -DVERSION=X.Y.Z"
!endif
!ifndef EXE
  !error "Définir l'exécutable à installer : -DEXE=chemin/ideuh-native.exe"
!endif
!ifndef VERSIONWITHBUILD
  ; VIProductVersion exige quatre nombres.
  !define VERSIONWITHBUILD "${VERSION}.0"
!endif
!ifndef OUTFILE
  !define OUTFILE "IDEuh-${VERSION}-x64-setup.exe"
!endif

!define PRODUCTNAME "IDEuh"
!define MANUFACTURER "jibaymcs"
!define BUNDLEID "fr.jibaymcs.ideuh"
!define MAINBINARY "ideuh.exe"
!define UNINSTKEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\${PRODUCTNAME}"
!define MANUKEY "Software\${MANUFACTURER}"
!define MANUPRODUCTKEY "${MANUKEY}\${PRODUCTNAME}"
!define PLACEHOLDER_INSTALL_DIR "placeholder\${PRODUCTNAME}"

; Attentes (ms) de la sortie d'IDEuh. Après une mise à jour, l'application qui a lancé
; l'installateur est encore en train de se fermer.
!define WAIT_UNATTENDED 30000
!define WAIT_INTERACTIVE 2000
!define WAIT_AFTER_CLOSE 15000

!include MUI2.nsh
!include FileFunc.nsh
!include LogicLib.nsh
!include x64.nsh
!include "Win\COM.nsh"
!include "Win\Propkey.nsh"

Name "${PRODUCTNAME}"
OutFile "${OUTFILE}"
InstallDir "${PLACEHOLDER_INSTALL_DIR}"
RequestExecutionLevel user

VIProductVersion "${VERSIONWITHBUILD}"
VIAddVersionKey "ProductName" "${PRODUCTNAME}"
VIAddVersionKey "FileDescription" "${PRODUCTNAME}"
VIAddVersionKey "CompanyName" "${MANUFACTURER}"
VIAddVersionKey "LegalCopyright" "MIT"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "ProductVersion" "${VERSION}"

Var PassiveMode
Var UpdateMode
Var NoShortcutMode
Var Restart
Var RestartArgs
Var OldMainBinaryName
Var DeleteAppDataCheckbox
Var DeleteAppDataCheckboxState

!define MUI_ICON "${__FILEDIR__}/icon.ico"
!define MUI_UNICON "${__FILEDIR__}/icon.ico"

!define MUI_PAGE_CUSTOMFUNCTION_PRE SkipIfPassive
!insertmacro MUI_PAGE_WELCOME
!define MUI_PAGE_CUSTOMFUNCTION_PRE SkipIfPassive
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!define MUI_FINISHPAGE_NOAUTOCLOSE
; La case « lire le fichier » sert au raccourci du bureau.
!define MUI_FINISHPAGE_SHOWREADME
!define MUI_FINISHPAGE_SHOWREADME_TEXT "$(createDesktop)"
!define MUI_FINISHPAGE_SHOWREADME_FUNCTION CreateDesktopShortcut
!define MUI_FINISHPAGE_RUN
!define MUI_FINISHPAGE_RUN_FUNCTION RunMainBinary
!define MUI_PAGE_CUSTOMFUNCTION_PRE SkipIfPassive
!insertmacro MUI_PAGE_FINISH

!define MUI_PAGE_CUSTOMFUNCTION_SHOW un.ConfirmShow
!define MUI_PAGE_CUSTOMFUNCTION_LEAVE un.ConfirmLeave
!define MUI_PAGE_CUSTOMFUNCTION_PRE un.SkipIfPassive
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES

; La première est la langue de repli ; NSIS choisit sinon celle de Windows.
!insertmacro MUI_LANGUAGE "English"
!insertmacro MUI_LANGUAGE "French"

LangString createDesktop ${LANG_ENGLISH} "Create a desktop shortcut"
LangString createDesktop ${LANG_FRENCH} "Créer un raccourci sur le bureau"
LangString appAskClose ${LANG_ENGLISH} "${PRODUCTNAME} is running.$\n$\nClick OK to ask it to close: if work is in progress, ${PRODUCTNAME} will ask you to confirm. Nothing is force-closed.$\nIf no window is left, end the terminals or agents started by ${PRODUCTNAME}, then click OK."
LangString appAskClose ${LANG_FRENCH} "${PRODUCTNAME} est en cours d'exécution.$\n$\nCliquez sur OK pour lui demander de se fermer : si un travail est en cours, ${PRODUCTNAME} vous demandera de confirmer. Rien n'est fermé de force.$\nS'il ne reste aucune fenêtre, arrêtez les terminaux ou agents lancés par ${PRODUCTNAME}, puis cliquez sur OK."
LangString appRunning ${LANG_ENGLISH} "${PRODUCTNAME} is still running. Close it, then start again."
LangString appRunning ${LANG_FRENCH} "${PRODUCTNAME} est toujours en cours d'exécution. Fermez-le, puis recommencez."
LangString copyFailed ${LANG_ENGLISH} "${MAINBINARY} could not be written."
LangString copyFailed ${LANG_FRENCH} "Impossible d'écrire ${MAINBINARY}."
LangString deleteAppData ${LANG_ENGLISH} "Delete my data (settings, tabs, caches)"
LangString deleteAppData ${LANG_FRENCH} "Supprimer mes données (réglages, onglets, caches)"

; AppUserModelID d'un raccourci. Repris d'utils.nsh (tauri-bundler 2.10.1, MIT ou Apache-2.0).
!macro SetLnkAppUserModelId shortcut
  !insertmacro ComHlpr_CreateInProcInstance ${CLSID_ShellLink} ${IID_IShellLink} r0 ""
  ${If} $0 P<> 0
    ${IUnknown::QueryInterface} $0 '("${IID_IPersistFile}",.r1)'
    ${If} $1 P<> 0
      ${IPersistFile::Load} $1 '("${shortcut}", ${STGM_READWRITE})'
      ${IUnknown::QueryInterface} $0 '("${IID_IPropertyStore}",.r2)'
      ${If} $2 P<> 0
        System::Call 'Oleaut32::SysAllocString(w "${BUNDLEID}") i.r3'
        System::Call '*${SYSSTRUCT_PROPERTYKEY}(${PKEY_AppUserModel_ID})p.r4'
        System::Call '*${SYSSTRUCT_PROPVARIANT}(${VT_BSTR},,&i4 $3)p.r5'
        ${IPropertyStore::SetValue} $2 '($4,$5)'
        System::Call 'Oleaut32::SysFreeString($3)'
        System::Free $4
        System::Free $5
        ${IPropertyStore::Commit} $2 ""
        ${IUnknown::Release} $2 ""
        ${IPersistFile::Save} $1 '("${shortcut}",1)'
      ${EndIf}
      ${IUnknown::Release} $1 ""
    ${EndIf}
    ${IUnknown::Release} $0 ""
  ${EndIf}
!macroend

; Pousse 1 si le raccourci vise `target`, sinon 0 (IsShortcutTarget du même utils.nsh).
!macro IsShortcutTarget shortcut target
  StrCpy $3 0
  !insertmacro ComHlpr_CreateInProcInstance ${CLSID_ShellLink} ${IID_IShellLink} r0 ""
  ${If} $0 P<> 0
    ${IUnknown::QueryInterface} $0 '("${IID_IPersistFile}", .r1)'
    ${If} $1 P<> 0
      ${IPersistFile::Load} $1 '("${shortcut}", ${STGM_READ})'
      System::Alloc ${NSIS_MAX_STRLEN}
      Pop $2
      ; 260 : MAX_PATH ; 4 : SLGP_RAWPATH.
      ${IShellLink::GetPath} $0 '(.r2, 260, 0, 4)'
      ${If} $2 == "${target}"
        StrCpy $3 1
      ${EndIf}
      System::Free $2
      ${IUnknown::Release} $1 ""
    ${EndIf}
    ${IUnknown::Release} $0 ""
  ${EndIf}
  Push $3
!macroend

; Arrêt sur échec. En passif, `Abort` laisserait la fenêtre ouverte sur « installation interrompue ».
!macro QuitOrAbort message
  ${If} $PassiveMode = 1
    Quit
  ${EndIf}
  Abort "${message}"
!macroend

; Fermeture d'IDEuh, pour l'installateur et le désinstallateur. Aucun processus n'est tué :
; l'application décide elle-même, et protège le travail en cours.
!macro CloseFunctions un
  ; $R9 = 1 si l'exécutable installé tourne (fenêtre, mais aussi `ideuh.exe --mcp` ou `--hook`) :
  ; Windows refuse alors de l'ouvrir en écriture.
  Function ${un}CheckRunning
    StrCpy $R9 0
    IfFileExists "$INSTDIR\${MAINBINARY}" 0 done
    ClearErrors
    FileOpen $R8 "$INSTDIR\${MAINBINARY}" a
    IfErrors running
    FileClose $R8
    Goto done
    running:
      StrCpy $R9 1
    done:
    ClearErrors
  FunctionEnd

  ; Attend jusqu'à $R7 millisecondes la sortie d'IDEuh ; résultat dans $R9.
  Function ${un}WaitClosed
    ${Do}
      Call ${un}CheckRunning
      ${If} $R9 = 0
      ${OrIf} $R7 <= 0
        ${ExitDo}
      ${EndIf}
      Sleep 250
      IntOp $R7 $R7 - 250
    ${Loop}
  FunctionEnd

  ; WM_CLOSE (0x10) à chaque fenêtre visible d'un processus de l'exécutable installé : le même
  ; message que son bouton de fermeture.
  Function ${un}RequestClose
    StrCpy $R1 0 ; fenêtre précédente
    StrCpy $R2 0 ; fenêtres retenues, empilées
    StrCpy $R6 0 ; garde-fou : l'ordre des fenêtres peut changer pendant le parcours
    ${Do}
      System::Call 'user32::FindWindowExW(p 0, p R1, p 0, p 0) p.R1'
      IntOp $R6 $R6 + 1
      ${If} $R1 P= 0
      ${OrIf} $R6 > 10000
        ${ExitDo}
      ${EndIf}
      System::Call 'user32::IsWindowVisible(p R1) i.R3'
      ${If} $R3 = 0
        ${Continue}
      ${EndIf}
      System::Call 'user32::GetWindowThreadProcessId(p R1, *i .R3) i'
      ; 0x1000 : PROCESS_QUERY_LIMITED_INFORMATION.
      System::Call 'kernel32::OpenProcess(i 0x1000, i 0, i R3) p.R4'
      ${If} $R4 P= 0
        ${Continue}
      ${EndIf}
      StrCpy $R5 ${NSIS_MAX_STRLEN}
      System::Call 'kernel32::QueryFullProcessImageNameW(p R4, i 0, w .R8, *i R5) i.R3'
      System::Call 'kernel32::CloseHandle(p R4)'
      ${If} $R3 <> 0
      ${AndIf} $R8 == "$INSTDIR\${MAINBINARY}"
        Push $R1
        IntOp $R2 $R2 + 1
      ${EndIf}
    ${Loop}
    ${DoWhile} $R2 > 0
      Pop $R1
      System::Call 'user32::PostMessageW(p R1, i 0x10, p 0, p 0)'
      IntOp $R2 $R2 - 1
    ${Loop}
  FunctionEnd

  ; Ne rend la main qu'IDEuh fermé ; sinon abandonne sans rien avoir modifié.
  Function ${un}EnsureClosed
    ${If} ${Silent}
    ${OrIf} $UpdateMode = 1
      StrCpy $R7 ${WAIT_UNATTENDED}
    ${Else}
      StrCpy $R7 ${WAIT_INTERACTIVE}
    ${EndIf}
    Call ${un}WaitClosed
    ${If} $R9 = 0
      Return
    ${EndIf}

    ${If} ${Silent}
      SetErrorLevel 1
      Abort "$(appRunning)"
    ${EndIf}

    ${Do}
      MessageBox MB_OKCANCEL|MB_ICONEXCLAMATION "$(appAskClose)" /SD IDCANCEL IDOK ask
      SetErrorLevel 1
      !insertmacro QuitOrAbort "$(appRunning)"
      ask:
      Call ${un}RequestClose
      StrCpy $R7 ${WAIT_AFTER_CLOSE}
      Call ${un}WaitClosed
    ${LoopUntil} $R9 = 0
    BringToFront
  FunctionEnd
!macroend
!insertmacro CloseFunctions ""
!insertmacro CloseFunctions "un."

; Sépare la ligne de commande à /ARGS : avant, les options de l'installateur ($R0) ; après, les
; arguments d'IDEuh ($RestartArgs), qui ne doivent pas être lus comme des options.
Function SplitParameters
  ${GetParameters} $R0
  StrCpy $RestartArgs ""
  StrLen $R1 $R0
  StrCpy $R2 0
  ${DoWhile} $R2 < $R1
    StrCpy $R3 $R0 5 $R2
    ${If} $R3 == "/ARGS"
      IntOp $R4 $R2 + 5
      StrCpy $R3 $R0 1 $R4
      ${If} $R3 == " "
      ${OrIf} $R3 == ""
        IntOp $R4 $R4 + 1
        StrCpy $RestartArgs $R0 "" $R4
        ${If} $R2 = 0
          StrCpy $R0 ""
        ${Else}
          StrCpy $R0 $R0 $R2
        ${EndIf}
        ${ExitDo}
      ${EndIf}
    ${EndIf}
    IntOp $R2 $R2 + 1
  ${Loop}
FunctionEnd

!macro ReadFlag options flag var
  ClearErrors
  ${GetOptions} "${options}" "${flag}" $R1
  ${IfNot} ${Errors}
    StrCpy ${var} 1
  ${EndIf}
!macroend

; Comme le gabarit : HKCU, et vue 64 bits du registre.
!macro SetContext
  SetShellVarContext current
  ${If} ${RunningX64}
    SetRegView 64
  ${EndIf}
!macroend

Function .onInit
  Call SplitParameters
  !insertmacro ReadFlag $R0 "/P" $PassiveMode
  !insertmacro ReadFlag $R0 "/R" $Restart
  !insertmacro ReadFlag $R0 "/NS" $NoShortcutMode
  !insertmacro ReadFlag $R0 "/UPDATE" $UpdateMode
  !insertmacro SetContext

  ${If} $INSTDIR == "${PLACEHOLDER_INSTALL_DIR}"
    StrCpy $INSTDIR "$LOCALAPPDATA\${PRODUCTNAME}"
    ReadRegStr $R1 HKCU "${MANUPRODUCTKEY}" ""
    ${If} $R1 != ""
      StrCpy $INSTDIR $R1
    ${EndIf}
  ${EndIf}
FunctionEnd

; L'exécutable installé est intact ou remis en place. En passif, c'est IDEuh qui a lancé la mise à
; jour et s'est fermé : avec /R, l'ancienne version est relancée.
Function CopyFailed
  SetErrorLevel 1
  ${If} $PassiveMode = 1
  ${AndIf} $Restart = 1
  ${AndIf} ${FileExists} "$INSTDIR\${MAINBINARY}"
    Call RunMainBinary
  ${EndIf}
  !insertmacro QuitOrAbort "$(copyFailed)"
FunctionEnd

; Remplace l'exécutable installé par la copie complète. L'ancien est mis de côté jusqu'à la réussite,
; puis supprimé ; en cas d'échec, il reprend sa place. Aucun fichier temporaire ne reste.
Function ReplaceMainBinary
  ; Coupée entre les deux `Rename`, une installation précédente n'a laissé que `.old` : il reprend
  ; d'abord sa place. `.old` n'est supprimé que si l'exécutable est là.
  ${If} ${FileExists} "$INSTDIR\${MAINBINARY}"
    Delete "$INSTDIR\${MAINBINARY}.old"
  ${ElseIf} ${FileExists} "$INSTDIR\${MAINBINARY}.old"
    Rename "$INSTDIR\${MAINBINARY}.old" "$INSTDIR\${MAINBINARY}"
  ${EndIf}
  ClearErrors
  ${If} ${FileExists} "$INSTDIR\${MAINBINARY}"
    Rename "$INSTDIR\${MAINBINARY}" "$INSTDIR\${MAINBINARY}.old"
    ${If} ${Errors}
      Delete "$INSTDIR\${MAINBINARY}.new"
      Call CopyFailed
    ${EndIf}
  ${EndIf}

  ClearErrors
  Rename "$INSTDIR\${MAINBINARY}.new" "$INSTDIR\${MAINBINARY}"
  ${If} ${Errors}
    ${If} ${FileExists} "$INSTDIR\${MAINBINARY}.old"
      Rename "$INSTDIR\${MAINBINARY}.old" "$INSTDIR\${MAINBINARY}"
    ${EndIf}
    Delete "$INSTDIR\${MAINBINARY}.new"
    Call CopyFailed
  ${EndIf}

  ; Le nouvel exécutable est en place.
  Delete "$INSTDIR\${MAINBINARY}.old"
FunctionEnd

Section Install
  Call EnsureClosed
  SetOutPath $INSTDIR

  ; Extraction sous un nom temporaire : l'exécutable installé n'est pas touché tant que la copie
  ; n'est pas complète.
  ClearErrors
  File "/oname=${MAINBINARY}.new" "${EXE}"
  ${If} ${Errors}
    Delete "$INSTDIR\${MAINBINARY}.new"
    Call CopyFailed
  ${EndIf}
  Call ReplaceMainBinary

  WriteUninstaller "$INSTDIR\uninstall.exe"
  WriteRegStr HKCU "${MANUPRODUCTKEY}" "" $INSTDIR

  ReadRegStr $OldMainBinaryName HKCU "${UNINSTKEY}" "MainBinaryName"
  ${If} $OldMainBinaryName != ""
  ${AndIf} $OldMainBinaryName != "${MAINBINARY}"
    Delete "$INSTDIR\$OldMainBinaryName"
  ${EndIf}

  WriteRegStr HKCU "${UNINSTKEY}" "MainBinaryName" "${MAINBINARY}"
  WriteRegStr HKCU "${UNINSTKEY}" "DisplayName" "${PRODUCTNAME}"
  WriteRegStr HKCU "${UNINSTKEY}" "DisplayIcon" "$\"$INSTDIR\${MAINBINARY}$\""
  WriteRegStr HKCU "${UNINSTKEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UNINSTKEY}" "Publisher" "${MANUFACTURER}"
  WriteRegStr HKCU "${UNINSTKEY}" "InstallLocation" "$\"$INSTDIR$\""
  WriteRegStr HKCU "${UNINSTKEY}" "UninstallString" "$\"$INSTDIR\uninstall.exe$\""
  WriteRegDWORD HKCU "${UNINSTKEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINSTKEY}" "NoRepair" 1
  ; Taille en Ko de l'exécutable installé.
  ${GetSize} "$INSTDIR" "/M=${MAINBINARY} /S=0K /G=0" $0 $1 $2
  IntFmt $0 "0x%08X" $0
  WriteRegDWORD HKCU "${UNINSTKEY}" "EstimatedSize" "$0"

  Call CreateStartMenuShortcut
  ; En interactif, c'est la case de la dernière page.
  ${If} $PassiveMode = 1
  ${OrIf} ${Silent}
    Call CreateDesktopShortcut
  ${EndIf}

  ${If} $PassiveMode = 1
    SetAutoClose true
  ${EndIf}
SectionEnd

; En mise à jour, les raccourcis existants visent déjà ce dossier et ce nom : on n'y touche pas, et
; on ne recrée pas ceux que l'utilisateur a supprimés.
Function CreateStartMenuShortcut
  ${If} $UpdateMode = 1
  ${OrIf} $NoShortcutMode = 1
    Return
  ${EndIf}
  CreateShortcut "$SMPROGRAMS\${PRODUCTNAME}.lnk" "$INSTDIR\${MAINBINARY}"
  !insertmacro SetLnkAppUserModelId "$SMPROGRAMS\${PRODUCTNAME}.lnk"
FunctionEnd

Function CreateDesktopShortcut
  ${If} $UpdateMode = 1
  ${OrIf} $NoShortcutMode = 1
    Return
  ${EndIf}
  CreateShortcut "$DESKTOP\${PRODUCTNAME}.lnk" "$INSTDIR\${MAINBINARY}"
  !insertmacro SetLnkAppUserModelId "$DESKTOP\${PRODUCTNAME}.lnk"
FunctionEnd

Function RunMainBinary
  ; Le dossier courant ne doit pas retenir le dossier d'installation.
  SetOutPath $PROFILE
  Exec '"$INSTDIR\${MAINBINARY}" $RestartArgs'
FunctionEnd

; /R ne vaut que sans assistant : celui-ci a sa case « lancer ».
Function .onInstSuccess
  ${If} $Restart = 1
    ${If} $PassiveMode = 1
    ${OrIf} ${Silent}
      Call RunMainBinary
    ${EndIf}
  ${EndIf}
FunctionEnd

Function SkipIfPassive
  ${IfThen} $PassiveMode = 1 ${|} Abort ${|}
FunctionEnd

Function un.SkipIfPassive
  ${IfThen} $PassiveMode = 1 ${|} Abort ${|}
FunctionEnd

; La case « supprimer mes données », décochée, sur la page de confirmation (même placement que le
; gabarit, à l'échelle de l'écran).
Function un.ConfirmShow
  FindWindow $1 "#32770" "" $HWNDPARENT
  System::Call "user32::GetDpiForWindow(p r1) i .r2"
  IntOp $5 100 * $2
  IntOp $6 400 * $2
  IntOp $7 25 * $2
  IntOp $5 $5 / 96
  IntOp $6 $6 / 96
  IntOp $7 $7 / 96
  System::Call 'user32::CreateWindowEx(i ${__NSD_CheckBox_EXSTYLE}, w "${__NSD_CheckBox_CLASS}", w "$(deleteAppData)", i ${__NSD_CheckBox_STYLE}, i 0, i r5, i r6, i r7, p r1, i0, i0, i0) p .s'
  Pop $DeleteAppDataCheckbox
  SendMessage $HWNDPARENT ${WM_GETFONT} 0 0 $1
  SendMessage $DeleteAppDataCheckbox ${WM_SETFONT} $1 1
FunctionEnd

Function un.ConfirmLeave
  SendMessage $DeleteAppDataCheckbox ${BM_GETCHECK} 0 0 $DeleteAppDataCheckboxState
FunctionEnd

Function un.onInit
  !insertmacro SetContext
  ${GetParameters} $R0
  !insertmacro ReadFlag $R0 "/P" $PassiveMode
  !insertmacro ReadFlag $R0 "/UPDATE" $UpdateMode
FunctionEnd

!macro un.RemoveShortcut shortcut
  !insertmacro IsShortcutTarget "${shortcut}" "$INSTDIR\${MAINBINARY}"
  Pop $0
  ${If} $0 = 1
    Delete "${shortcut}"
  ${EndIf}
!macroend

Section Uninstall
  Call un.EnsureClosed

  Delete "$INSTDIR\${MAINBINARY}"
  ; Restes d'un remplacement interrompu (voir ReplaceMainBinary).
  Delete "$INSTDIR\${MAINBINARY}.old"
  Delete "$INSTDIR\${MAINBINARY}.new"
  Delete "$INSTDIR\uninstall.exe"
  ; Sans /r : ce que l'utilisateur aurait mis dans le dossier reste.
  RMDir "$INSTDIR"

  ${If} $UpdateMode <> 1
    !insertmacro un.RemoveShortcut "$SMPROGRAMS\${PRODUCTNAME}.lnk"
    !insertmacro un.RemoveShortcut "$DESKTOP\${PRODUCTNAME}.lnk"
    DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "${PRODUCTNAME}"
  ${EndIf}

  DeleteRegKey HKCU "${UNINSTKEY}"

  ; Données de l'utilisateur : seulement la case cochée (jamais en silencieux ni passif, où la page
  ; n'est pas montrée). Mêmes dossiers que le gabarit.
  ${If} $DeleteAppDataCheckboxState = 1
  ${AndIf} $UpdateMode <> 1
    DeleteRegKey HKCU "${MANUPRODUCTKEY}"
    DeleteRegKey /ifempty HKCU "${MANUKEY}"
    RMDir /r "$APPDATA\${BUNDLEID}"
    RMDir /r "$LOCALAPPDATA\${BUNDLEID}"
  ${EndIf}

  ${If} $PassiveMode = 1
  ${OrIf} $UpdateMode = 1
    SetAutoClose true
  ${EndIf}
SectionEnd
