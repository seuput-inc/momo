; Momo's one-click, per-user setup (electron-builder.win.yml `nsis.include`).
;
; Builds before the switch to one click used electron-builder's assisted
; installer. Its default, "Only for me", is a per-user install that needs
; nothing here: the one-click template reads that install's folder from HKCU
; and runs its uninstaller itself. Its other choice, "Anyone who uses this
; computer", installed Momo for all users under Program Files (HKLM). A
; per-user setup never touches that copy, so it would stay beside the new one
; with a second Start-menu shortcut and uninstall entry. Only then does
; customInit remove it first, through that copy's own uninstaller, elevated
; once (the only UAC prompt this setup can raise). A visible setup asks before
; that; a silent one (/S, the updater) goes ahead, as the assisted installer
; elevated its own silent updates. Settings, sessions and omp
; (%APPDATA%\momo, %USERPROFILE%\.omp) are never touched.
;
; check64BitAndSetRegView has already run, so HKLM reads the 64-bit view the
; x64 assisted installer wrote.

!macro customInit
  ReadRegStr $R0 HKLM "${INSTALL_REGISTRY_KEY}" InstallLocation
  ReadRegStr $R1 HKLM "${UNINSTALL_REGISTRY_KEY}" UninstallString
  ${If} $R1 != ""
  ${AndIf} $R0 != ""
  ${AndIf} ${FileExists} "$R0\${UNINSTALL_FILENAME}"
    ${IfNot} ${Silent}
    ${AndIfNot} ${isUpdated}
      MessageBox MB_OKCANCEL|MB_ICONINFORMATION "Momo is installed for all users in $R0.$\r$\n$\r$\nThis setup installs Momo for you only, so it first removes that copy with its own uninstaller. Windows asks for permission once.$\r$\n$\r$\nYour settings, sessions and omp stay as they are." IDOK +2
      Quit
    ${EndIf}
    ; A temp copy runs with _?= so it waits in place and can delete the original.
    InitPluginsDir
    CopyFiles /SILENT "$R0\${UNINSTALL_FILENAME}" "$PLUGINSDIR\all-users-uninstaller.exe"
    ${StdUtils.ExecShellWaitEx} $R2 $R3 "$PLUGINSDIR\all-users-uninstaller.exe" "runas" "/S /allusers /KEEP_APP_DATA _?=$R0"
    ${If} $R2 == "ok"
      ${StdUtils.WaitForProcEx} $R4 $R3
    ${EndIf}
    ReadRegStr $R1 HKLM "${UNINSTALL_REGISTRY_KEY}" UninstallString
    ${If} $R1 != ""
      ${IfNot} ${Silent}
      ${AndIfNot} ${isUpdated}
        MessageBox MB_OK|MB_ICONSTOP "The all-users Momo in $R0 was not removed (Windows permission was declined, or its uninstaller failed).$\r$\n$\r$\nNothing was installed and your data was not changed. Remove Momo in Settings > Apps, then run this setup again."
      ${EndIf}
      SetErrorLevel 2
      Quit
    ${EndIf}
  ${EndIf}
!macroend

; ---------------------------------------------------------------------------------------------------------------------
; The update keeps the old folder until the new one is complete (the move from the Electron app is this same setup run by
; that app's own updater, over the same folder; every update after it too).
;
; electron-builder's one-click setup runs the old uninstaller first and only then unpacks the new files, so an unpack
; that fails (a full disk, a file another program holds, a setup that is cut off) leaves nothing installed. Here
; `customCheckAppRunning` (the step right before the old uninstaller; it keeps electron-builder's own check) first sets
; the old folder aside as <install>.move-backup by rename. Never copy a locked tree and let the old uninstaller
; remove whatever it can. customInstall (after files, registry entries and shortcuts) checks that the
; new folder holds what the app needs: the shell, the core, the page and the preload. Complete: the backup is deleted. Not: the
; partial folder is moved aside, the old one comes back with its uninstall entry's values, the setup fails (exit code 2) and,
; for an automatic update, starts the old app again. A setup cut off before it could check leaves the backup beside a
; partial folder; the next run of the setup puts the backup back first and starts from the old app.
;
; With the folder renamed, the old uninstaller (found through the registry) is not there to run: electron-builder
; carries on (a warning, not an error) and the new files overwrite the entry, the shortcuts and the `InstallLocation`
; that name the same paths. Nothing but the folder and those values changes, so there is nothing else to restore.
;
; OMP_MOVE_TEST is defined only by scripts/shell-move (the dry run of the update from v0.127.0), which includes this file
; from its own: it logs the setup's environment, can make the unpack incomplete on purpose and starts the app through a
; launcher that carries the test profile, since the setup starts the app through Explorer, which has none of the
; setup's environment. It is not defined in a release build.
; ---------------------------------------------------------------------------------------------------------------------

; electron-builder includes these two only while it has no `customCheckAppRunning` to use (allowOnlyOneInstallerInstance.nsh
; asks `!ifmacrondef customCheckAppRunning`); the macro below keeps electron-builder's own check, so it needs them too.
!include "getProcessInfo.nsh"
Var pid

!ifndef BUILD_UNINSTALLER
  Var /GLOBAL ompBackup
  Var /GLOBAL ompCopy
  Var /GLOBAL ompBackupMode
  Var /GLOBAL ompOldName
  Var /GLOBAL ompOldVersion
  Var /GLOBAL ompOldUninstall
  Var /GLOBAL ompOldQuiet
  Var /GLOBAL ompOldIcon
  Var /GLOBAL ompOldSize
  Var /GLOBAL ompStart
  Var /GLOBAL ompUserData
  Var /GLOBAL ompMarker
  Var /GLOBAL ompArgs
  Var /GLOBAL ompSeen
  Var /GLOBAL ompWaited
  Var /GLOBAL ompScan
  Var /GLOBAL ompFailed
  Var /GLOBAL ompCount
  Var /GLOBAL ompRetry
  Var /GLOBAL ompMissing
!endif

; An interrupted copy by an older setup may already occupy the backup name.
; Never replace a working installation with such a folder. The executable,
; uninstaller and renderer are common to the previous and current layouts.
!macro ompCheckBackup FOLDER
  ${ifNot} ${FileExists} "${FOLDER}\${APP_EXECUTABLE_FILENAME}"
  ${orIfNot} ${FileExists} "${FOLDER}\${UNINSTALL_FILENAME}"
  ${orIfNot} ${FileExists} "${FOLDER}\resources\app\out\renderer\index.html"
    !insertmacro ompLog "backup-incomplete: keeping the installed app"
    SetErrorLevel 2
    Quit
  ${endIf}
  ; A missing preload is itself a failure on a native installation. Do not
  ; interpret that absence as evidence of an older Electron layout.
  ${if} ${FileExists} "${FOLDER}\momo-tauri.build.json"
  ${orIf} ${FileExists} "${FOLDER}\resources\momo-bin\momo-core.exe"
  ${orIf} ${FileExists} "${FOLDER}\resources\app\out\preload\tauri.js"
    ${ifNot} ${FileExists} "${FOLDER}\resources\momo-bin\momo-core.exe"
    ${orIfNot} ${FileExists} "${FOLDER}\resources\app\out\preload\tauri.js"
      !insertmacro ompLog "backup-incomplete: missing core or preload"
      SetErrorLevel 2
      Quit
    ${endIf}
  ${endIf}
!macroend

; Only a completed rename publishes a rollback source. Retire it by rename
; too, so interruption during recursive deletion cannot publish half a copy.
!macro ompScratchFolder
  GetFullPathName $R8 "$INSTDIR\.."
  ClearErrors
  GetTempFileName $ompCopy "$R8"
  ${ifNot} ${Errors}
    Delete "$ompCopy"
  ${endIf}
  ${if} ${Errors}
    !insertmacro ompLog "backup-failed: no scratch path beside the installation"
    SetErrorLevel 2
    Quit
  ${endIf}
!macroend

!macro ompRetireBackup
  !insertmacro ompScratchFolder
  !insertmacro ompRename "$ompBackup" "$ompCopy" "retire"
  ${if} ${Errors}
    !insertmacro ompLog "backup-retained: could not retire the previous installation"
  ${else}
    RMDir /r "$ompCopy"
  ${endIf}
!macroend

; The installer, rollback and recovery use the same bounded wait for handles to drain.
; Return the result explicitly since logging and loop bookkeeping can change the error flag.
!macro ompRename SOURCE DEST STEP
  ${For} $ompRetry 0 20
    ClearErrors
    Rename "${SOURCE}" "${DEST}"
    ${ifNot} ${Errors}
      ${ExitFor}
    ${endIf}
    ${if} $ompRetry == 0
      !insertmacro ompLog "${STEP}: rename refused, retrying for 10 s"
    ${endIf}
    ${if} $ompRetry < 20
      Sleep 500
    ${endIf}
  ${Next}
  ${if} $ompRetry > 20
    !insertmacro ompLog "${STEP}: rename still blocked"
    SetErrors
  ${else}
    ClearErrors
  ${endIf}
!macroend

; Never recursively delete the live tree. If it is locked, even a failed recovery
; must leave the current tree and the known-good backup intact.
!macro ompPutBack
  SetOutPath "$TEMP"
  StrCpy $ompCopy ""
  ${if} ${FileExists} "$INSTDIR\*.*"
    !insertmacro ompScratchFolder
    !insertmacro ompRename "$INSTDIR" "$ompCopy" "set-aside"
    ${if} ${Errors}
      !insertmacro ompLog "restore-failed: previous installation retained in backup"
      SetErrorLevel 2
      Quit
    ${endIf}
  ${endIf}
  !insertmacro ompRename "$ompBackup" "$INSTDIR" "restore"
  ${if} ${Errors}
    ${if} $ompCopy != ""
      !insertmacro ompRename "$ompCopy" "$INSTDIR" "undo set-aside"
    ${endIf}
    !insertmacro ompLog "restore-failed: earlier backup retained"
    SetErrorLevel 2
    Quit
  ${endIf}
  ${if} $ompCopy != ""
    RMDir /r "$ompCopy"
  ${endIf}
  !insertmacro ompLog "restored previous installation"
!macroend

!macro ompKeepOldFolder
  !ifndef BUILD_UNINSTALLER
    StrCpy $ompBackup "$INSTDIR.move-backup"
    StrCpy $ompBackupMode ""
    ; A move cut off earlier left its backup beside a partial folder: the old app comes back first.
    ${if} ${FileExists} "$ompBackup\*.*"
      !insertmacro ompCheckBackup "$ompBackup"
      !insertmacro ompPutBack
    ${endIf}
    ${if} ${FileExists} "$INSTDIR\${APP_EXECUTABLE_FILENAME}"
    ${andIf} ${FileExists} "$INSTDIR\${UNINSTALL_FILENAME}"
      ReadRegStr $ompOldName SHELL_CONTEXT "${UNINSTALL_REGISTRY_KEY}" DisplayName
      ReadRegStr $ompOldVersion SHELL_CONTEXT "${UNINSTALL_REGISTRY_KEY}" DisplayVersion
      ReadRegStr $ompOldUninstall SHELL_CONTEXT "${UNINSTALL_REGISTRY_KEY}" UninstallString
      ReadRegStr $ompOldQuiet SHELL_CONTEXT "${UNINSTALL_REGISTRY_KEY}" QuietUninstallString
      ReadRegStr $ompOldIcon SHELL_CONTEXT "${UNINSTALL_REGISTRY_KEY}" DisplayIcon
      ReadRegDWORD $ompOldSize SHELL_CONTEXT "${UNINSTALL_REGISTRY_KEY}" EstimatedSize
      SetOutPath "$TEMP"
      !insertmacro ompRename "$INSTDIR" "$ompBackup" "backup"
      ${if} ${Errors}
        !insertmacro ompLog "backup-failed: keeping the installed app; close Momo and run setup again"
        ${if} ${isUpdated}
          !insertmacro ompUserDataDir
          !insertmacro ompRecordFailure
          ${if} ${isForceRun}
            !ifndef OMP_MOVE_TEST
              ${StdUtils.ExecShellAsUser} $0 "$INSTDIR\${APP_EXECUTABLE_FILENAME}" "open" ""
            !endif
          ${endIf}
        ${endIf}
        SetErrorLevel 2
        Quit
      ${endIf}
      StrCpy $ompBackupMode "renamed"
      !insertmacro ompLog "backup: previous installation set aside"
      ClearErrors
      CreateDirectory "$INSTDIR"
      ${if} ${Errors}
        !insertmacro ompLog "install-failed: cannot create destination"
        !insertmacro ompUserDataDir
        !insertmacro ompRecordFailure
        !insertmacro ompRestoreOldFolder "incomplete"
      ${endIf}
    ${endIf}
  !endif
!macroend

; Record setup phases with epoch seconds and package version in %TEMP%\momo-setup.log.
!macro ompLog TEXT
  !ifndef BUILD_UNINSTALLER
    FileOpen $R8 "$TEMP\momo-setup.log" a
    ${if} $R8 != ""
      FileSeek $R8 0 END
      ${StdUtils.Time} $R9
      FileWrite $R8 "[$R9 v${VERSION}] ${TEXT}$\r$\n"
      FileClose $R8
    ${endIf}
  !endif
!macroend

; electron-builder's one-click setup shows SpiderBanner ("Installing…") whenever it is not silent, which is every update
; (v0.131.0's updater passes no /S; installSection.nsh shows it with no define to turn it off), and never closes it: at
; Quit, NSIS calls the plugin's unload callback (SpiderBanner.c DestroyMe, a SendMessage WM_CLOSE to the banner's window)
; and then frees the DLL, while the banner's own thread (BannerThread, never joined) may still be returning through it.
; That thread then runs in unmapped code: 0xc0000005 in `SpiderBanner.dll_unloaded` after everything was installed and
; the new app had started (3 of 16 updates on windows-latest runners, 17 Nov 2026; no error window, no failed update).
; Pinning the module (GetModuleHandleEx with GET_MODULE_HANDLE_EX_FLAG_PIN) keeps it mapped until the process ends, however
; often it is freed; ExitProcess ends every other thread before anything is unmapped, so the banner's thread can never
; run in freed code, however slow the computer. This runs first in customCheckAppRunning, the first hook after the Show.
; A pinned DLL cannot be deleted while its setup runs, so NSIS leaves that setup's plugin folder ($PLUGINSDIR, a
; `%TEMP%\ns*.tmp`) behind. Each setup writes its own folder's path to `<userData>\setup-banner-dir.txt`, and the next
; one removes the folder recorded there, and only while it is under %TEMP% and holds nothing but SpiderBanner.dll: a
; name pattern would also match other NSIS setups' folders.
!macro ompPinBanner
  !ifndef BUILD_UNINSTALLER
    !ifdef ONE_CLICK
      ${IfNot} ${Silent}
        !insertmacro ompUserDataDir
        !insertmacro ompReadText "$ompUserData\setup-banner-dir.txt"
        ; One %TEMP% has two spellings, the 8.3 one (`C:\Users\RUNNER~1\…`, $TEMP's when the TEMP variable is spelled so)
        ; and the long one, so each path is compared in its long spelling: a record written in the other spelling (another
        ; launch's environment) still names a folder under $TEMP\ns. $R4 is $TEMP, $R5 $PLUGINSDIR and $R3 the record, each
        ; long when the system can tell (an existing folder), else as written.
        StrCpy $R4 $TEMP
        System::Call 'kernel32::GetLongPathName(t "$TEMP", t .R4, i ${NSIS_MAX_STRLEN}) i .R6'
        ${if} $R6 == 0
        ${orIf} $R4 == ""
          StrCpy $R4 $TEMP
        ${endIf}
        StrCpy $R5 $PLUGINSDIR
        System::Call 'kernel32::GetLongPathName(t "$PLUGINSDIR", t .R5, i ${NSIS_MAX_STRLEN}) i .R6'
        ${if} $R6 == 0
        ${orIf} $R5 == ""
          StrCpy $R5 $PLUGINSDIR
        ${endIf}
        StrCpy $R3 $R7
        ${if} $R7 != ""
          System::Call 'kernel32::GetLongPathName(t R7, t .R3, i ${NSIS_MAX_STRLEN}) i .R6'
          ${if} $R6 == 0
          ${orIf} $R3 == ""
            StrCpy $R3 $R7
          ${endIf}
        ${endIf}
        StrLen $R2 "$R4\ns"
        StrCpy $R1 $R3 $R2
        ${if} $R7 != ""
        ${andIf} $R3 != $R5
        ${andIf} $R1 == "$R4\ns"
        ${andIf} ${FileExists} "$R7\SpiderBanner.dll"
          StrCpy $R2 0
          FindFirst $R0 $R1 "$R7\*.*"
          ${DoWhile} $R1 != ""
            ${if} $R1 != "."
            ${andIf} $R1 != ".."
            ${andIf} $R1 != "SpiderBanner.dll"
              IntOp $R2 $R2 + 1
            ${endIf}
            FindNext $R0 $R1
          ${Loop}
          FindClose $R0
          ${if} $R2 == 0
            Delete "$R7\SpiderBanner.dll"
            RMDir "$R7"
          ${endIf}
        ${endIf}
        System::Call 'kernel32::GetModuleHandleEx(i 1, t "SpiderBanner.dll", *p .R5) i .R6'
        ${if} $R6 == 0
          !insertmacro ompLog "banner: SpiderBanner.dll was not pinned"
        ${else}
          CreateDirectory "$ompUserData"
          FileOpen $R8 "$ompUserData\setup-banner-dir.txt" w
          ${if} $R8 != ""
            FileWrite $R8 "$PLUGINSDIR"
            FileClose $R8
          ${endIf}
        ${endIf}
      ${endIf}
    !endif
  !endif
!macroend

; REASON is `incomplete` (the unpack came out without what the app needs) or `start-failed` (the new app did not come up).
!macro ompRestoreOldFolder REASON
  !ifndef BUILD_UNINSTALLER
    DetailPrint "The new app did not come up (${REASON}): putting the old app back"
    !insertmacro ompLog "${REASON}: putting the old app back ($ompBackupMode)"
    ${if} $ompBackupMode != ""
      !insertmacro ompPutBack
      WriteRegStr SHELL_CONTEXT "${UNINSTALL_REGISTRY_KEY}" DisplayName "$ompOldName"
      WriteRegStr SHELL_CONTEXT "${UNINSTALL_REGISTRY_KEY}" DisplayVersion "$ompOldVersion"
      WriteRegStr SHELL_CONTEXT "${UNINSTALL_REGISTRY_KEY}" UninstallString "$ompOldUninstall"
      WriteRegStr SHELL_CONTEXT "${UNINSTALL_REGISTRY_KEY}" QuietUninstallString "$ompOldQuiet"
      WriteRegStr SHELL_CONTEXT "${UNINSTALL_REGISTRY_KEY}" DisplayIcon "$ompOldIcon"
      ${if} $ompOldSize != ""
        WriteRegDWORD SHELL_CONTEXT "${UNINSTALL_REGISTRY_KEY}" EstimatedSize $ompOldSize
      ${endIf}
    ${endIf}
    ; Only a setup a person started by hand says so, and only when the files were incomplete. An update's rollback
    ; shows nothing: the old app starts again and the next launch's `swap result … rolled back` line in its update log
    ; reports it (a dialog shown to a person whose update went wrong is a failed move). A new app that did not come up
    ; never gets a dialog either: it has nothing to ask the person.
    !if "${REASON}" == "incomplete"
      ${IfNot} ${Silent}
      ${AndIfNot} ${isUpdated}
        MessageBox MB_OK|MB_ICONSTOP "Momo could not be updated: the new files were not complete. Your settings and sessions were not changed."
      ${endIf}
    !endif
    ; The old app comes back running: after an automatic update as it came back from every update before, and after a
    ; new app that did not start whoever began the setup.
    ${if} $ompBackupMode != ""
    !if "${REASON}" == "incomplete"
    ${andIf} ${isUpdated}
    !endif
      !ifdef OMP_MOVE_TEST
        ${StdUtils.ExecShellAsUser} $0 "$launchLink" "open" ""
      !else
        ${StdUtils.ExecShellAsUser} $0 "$INSTDIR\${APP_EXECUTABLE_FILENAME}" "open" ""
      !endif
    ${endIf}
    SetErrorLevel 2
    Quit
  !endif
!macroend

; The app's userData folder: the test profile when the setup's environment names one, else Electron's default.
!macro ompUserDataDir
  !ifndef BUILD_UNINSTALLER
    ReadEnvStr $ompUserData MOMO_TEST_USER_DATA_DIR
    ${if} $ompUserData == ""
      StrCpy $ompUserData "$APPDATA\momo"
    ${endIf}
    StrCpy $ompFailed "$ompUserData\update-start-failed.json"
  !endif
!macroend

; The text of FILE (its first line, 4096 characters) in $R7, empty when it is not there.
!macro ompReadText FILE
  StrCpy $R7 ""
  ${if} ${FileExists} "${FILE}"
    FileOpen $R8 "${FILE}" r
    ${if} $R8 != ""
      FileRead $R8 $R7 4096
      FileClose $R8
    ${endIf}
  ${endIf}
!macroend

; Does the start marker (userData\app-started.json, one line {version, pid, at}, written by the shell once the first window's page
; loaded) carry NEEDLE? Sets $ompSeen to 1 when it does.
!macro ompMarkerHas NEEDLE
  StrLen $R3 "${NEEDLE}"
  StrLen $R2 $R7
  IntOp $R2 $R2 - $R3
  ${For} $ompScan 0 $R2
    StrCpy $R5 $R7 $R3 $ompScan
    ${if} $R5 == "${NEEDLE}"
      StrCpy $ompSeen "1"
      ${ExitFor}
    ${endIf}
  ${Next}
!macroend

; The new app starts here, not after the setup: an update that left a shell which cannot start would leave nothing to
; use. The backup of the old folder stays until the new shell wrote app-started.json for this version (waiting up to
; 120 s); without it the new app's processes end, the old folder and its uninstall entry come back, the old app starts and
; the setup exits 2 with `start-failed` in %TEMP%\momo-setup.log. A setup that does not start the app after it
; installs (silent, no --force-run) cannot ask it to prove anything, so it has nothing to wait for. Once the proof came
; the setup ends (ompSkipTemplateStart), so the template's own start never runs.
!macro ompStartAndVerify
  !ifndef BUILD_UNINSTALLER
    StrCpy $ompStart "0"
    !ifdef RUN_AFTER_FINISH
      ${IfNot} ${Silent}
        StrCpy $ompStart "1"
      ${endIf}
    !endif
    ${if} ${isForceRun}
      StrCpy $ompStart "1"
    ${endIf}
    ${if} $ompBackupMode != ""
    ${andIf} $ompStart == "1"
      !insertmacro ompUserDataDir
      StrCpy $ompMarker "$ompUserData\app-started.json"
      Delete "$ompMarker"
      ${if} ${FileExists} "$ompMarker"
        !insertmacro ompLog "start-failed: could not clear stale app-started.json"
        !insertmacro ompRecordFailure
        !insertmacro ompRestoreOldFolder "start-failed"
      ${endIf}
      ${if} ${isUpdated}
        StrCpy $ompArgs "--updated"
      ${else}
        StrCpy $ompArgs ""
      ${endIf}
      ${StdUtils.ExecShellAsUser} $0 "$launchLink" "open" "$ompArgs"
      StrCpy $ompSeen "0"
      ${For} $ompWaited 1 120
        ${if} ${FileExists} "$ompMarker"
          StrCpy $R7 ""
          FileOpen $R8 "$ompMarker" r
          ${if} $R8 != ""
            FileRead $R8 $R7 4096
            FileClose $R8
          ${endIf}
          !insertmacro ompMarkerHas '$\"version$\":$\"${VERSION}$\"'
          ${if} $ompSeen != "1"
            !insertmacro ompMarkerHas '$\"version$\": $\"${VERSION}$\"'
          ${endIf}
          ${if} $ompSeen == "1"
            ${ExitFor}
          ${endIf}
        ${endIf}
        Sleep 1000
        ; Nothing of the new app runs any more (a shell that exits at once does not need the whole wait): ten seconds are
        ; given for the start to show up, since it goes through Explorer. Check every 5 s so repeated PowerShell/WMI
        ; spawns do not compete with the newly starting app or stretch the wait well past 120 s.
        ${if} $ompWaited > 10
          IntOp $R5 $ompWaited % 5
          ${if} $R5 == 0
            !insertmacro FIND_PROCESS "${APP_EXECUTABLE_FILENAME}" $R4
            ${if} $R4 != 0
              ${ExitFor}
            ${endIf}
          ${endIf}
        ${endIf}
      ${Next}
      ${if} $ompSeen == "1"
        !insertmacro ompRetireBackup
        Delete "$ompFailed"
      ${else}
        !insertmacro ompRecordFailure
        !insertmacro ompLog "start-failed: no app-started.json for ${VERSION} (waited $ompWaited s)"
        !insertmacro KILL_PROCESS "${APP_EXECUTABLE_FILENAME}" 1
        Sleep 3000
        !insertmacro ompRestoreOldFolder "start-failed"
      ${endIf}
      !insertmacro ompSkipTemplateStart
    ${elseIf} $ompBackupMode != ""
      !insertmacro ompRetireBackup
    ${endIf}
  !endif
!macroend

; The app this setup started runs and proved its start. electron-builder's one-click template starts the app once more
; after customInstall (installSection.nsh `doStartApp`, when the setup is not silent or has --force-run, which every
; update has): a second Momo.exe --updated that only handed its arguments to the first and exited (`shell.handedOver`
; in tauri-shell.jsonl twice an update on Windows, a launch with no `shell.ended`). The setup ends here as that
; template ends after its start (`quitSuccess`: exit code 0).
!macro ompSkipTemplateStart
  !ifndef BUILD_UNINSTALLER
    !ifdef ONE_CLICK
      !insertmacro ompLog "started: ${VERSION} proved its start; the setup does not start it again"
      SetErrorLevel 0
      Quit
    !endif
  !endif
!macroend

; A version that already failed on this machine (its start, or an unpack that came out incomplete) is not tried again by
; an automatic update: the record `update-start-failed.json` ({"version","count","at"}, one line; release 1's main writes
; the same file) names the version this setup installs, so the setup leaves the old app where it is, starts it and exits 2
; (`start-failed-before: skipped`). A person's own run of the setup installs anyway. A record of another version is stale
; and goes.
!macro ompSkipRepeatedFailure
  !ifndef BUILD_UNINSTALLER
    ${if} ${isUpdated}
      ClearErrors
      ${GetParameters} $R0
      ${GetOptions} $R0 "--retry-failed" $R1
      ${if} ${Errors}
        !insertmacro ompUserDataDir
        !insertmacro ompReadText "$ompFailed"
        StrCpy $ompSeen "0"
        !insertmacro ompMarkerHas '$\"version$\":$\"${VERSION}$\"'
        ${if} $ompSeen == "1"
          !insertmacro ompLog "start-failed-before: skipped (${VERSION} failed to start earlier); the previous app stays"
          !ifdef OMP_MOVE_TEST
            !insertmacro ompMoveTestAfterInstall
            ${StdUtils.ExecShellAsUser} $0 "$launchLink" "open" ""
          !else
            ${StdUtils.ExecShellAsUser} $0 "$INSTDIR\${APP_EXECUTABLE_FILENAME}" "open" ""
          !endif
          SetErrorLevel 2
          Quit
        ${elseIf} ${FileExists} "$ompFailed"
          Delete "$ompFailed"
        ${endIf}
      ${endIf}
    ${endIf}
  !endif
!macroend

; The failure of this version is written down before the old app comes back: count + 1 when the record names this version.
!macro ompRecordFailure
  !ifndef BUILD_UNINSTALLER
    !insertmacro ompReadText "$ompFailed"
    StrCpy $ompCount 1
    StrCpy $ompSeen "0"
    !insertmacro ompMarkerHas '$\"version$\":$\"${VERSION}$\"'
    ${if} $ompSeen == "1"
      StrCpy $ompSeen "0"
      !insertmacro ompMarkerHas '$\"count$\":'
      ${if} $ompSeen == "1"
        IntOp $R5 $ompScan + 8
        StrCpy $R6 $R7 4 $R5
        IntOp $ompCount $R6 + 1
      ${endIf}
    ${endIf}
    ${StdUtils.Time} $R6
    CreateDirectory "$ompUserData"
    FileOpen $R8 "$ompFailed" w
    ${if} $R8 != ""
      FileWrite $R8 '{$\"version$\":$\"${VERSION}$\",$\"count$\":$ompCount,$\"at$\":$R6000}'
      FileClose $R8
    ${endIf}
  !endif
!macroend

; Check the actual bytes the shell needs. Antivirus can briefly deny reads just
; after extraction. A zero-byte or unreadable file must never pass a silent quit.
!macro ompRequireFile FILE
  ${if} $ompMissing == ""
    StrCpy $ompMissing "${FILE}"
    ClearErrors
    FileOpen $R6 "${FILE}" r
    ${ifNot} ${Errors}
      FileReadByte $R6 $R7
      ${ifNot} ${Errors}
        StrCpy $ompMissing ""
      ${endIf}
      FileClose $R6
    ${endIf}
  ${endIf}
!macroend

; An incomplete unpack is written down like a start that failed (ompRecordFailure): the old app's updater reads the same
; file and holds that version, and an automatic setup of it is skipped (ompSkipRepeatedFailure), so it is not retried at
; every safe point.
!macro ompCheckNewFolder
  !ifndef BUILD_UNINSTALLER
    !ifdef OMP_MOVE_TEST
      !insertmacro ompMoveTestBeforeCheck
      !insertmacro ompMoveTestAfterInstall
    !endif
    ${For} $ompRetry 0 10
      StrCpy $ompMissing ""
      !insertmacro ompRequireFile "$INSTDIR\${APP_EXECUTABLE_FILENAME}"
      !insertmacro ompRequireFile "$INSTDIR\${UNINSTALL_FILENAME}"
      !insertmacro ompRequireFile "$INSTDIR\resources\momo-bin\momo-core.exe"
      !insertmacro ompRequireFile "$INSTDIR\resources\momo-bin\momo.exe"
      !insertmacro ompRequireFile "$INSTDIR\resources\app\out\preload\tauri.js"
      !insertmacro ompRequireFile "$INSTDIR\resources\app\out\renderer\index.html"
      ${if} $ompMissing == ""
        ${ExitFor}
      ${endIf}
      ${if} $ompRetry < 10
        Sleep 500
      ${endIf}
    ${Next}
    ${if} $ompMissing == ""
      !insertmacro ompLog "verified installed files after $ompRetry retries"
      !insertmacro ompStartAndVerify
    ${else}
      ${GetFileName} "$ompMissing" $R6
      !insertmacro ompLog "incomplete: missing, empty or unreadable $R6"
      !insertmacro ompUserDataDir
      !insertmacro ompRecordFailure
      !insertmacro ompRestoreOldFolder "incomplete"
    ${endIf}
  !endif
!macroend

; A PSModulePath inherited from PowerShell 7 breaks Windows PowerShell 5.1 (which electron-builder's
; IS_POWERSHELL_AVAILABLE / FIND_PROCESS / KILL_PROCESS invoke), forcing a fallback to `taskkill /IM Momo.exe` that
; leaves node.exe, momo-core.exe and the preview browser locking $INSTDIR. Clearing it here protects upgrades even
; when launched by an older Momo build or from a PowerShell 7 shell.
!macro ompCleanPowerShellEnv
  System::Call 'kernel32::SetEnvironmentVariable(t "PSModulePath", p 0)'
!macroend

; During an in-app update (--updated), Momo starts this setup before running its own quit chain (teardown -> close
; -> settle -> core shutdown -> node stop, bounded by its 30 s quit watchdog). Electron-builder's _CHECK_APP_RUNNING
; only waits 1.3 s before killing processes and ~5 s before popping a modal `appCannotBeClosed` dialog that can
; stall behind SpiderBanner. Wait up to 35 s for processes under $INSTDIR to finish exiting cleanly, then force-stop
; any stragglers. A manual install confirms exit after the close prompt.
!macro ompWaitForAppExit
  !ifndef BUILD_UNINSTALLER
    ${if} ${isUpdated}
    ${orIf} ${FileExists} "$INSTDIR\${APP_EXECUTABLE_FILENAME}"
    ${orIf} ${FileExists} "$INSTDIR.move-backup\*.*"
      ${if} $IsPowerShellAvailable == 0
        System::Call 'kernel32::SetEnvironmentVariable(t "OMP_INSTALL_DIR", t "$INSTDIR")'
        nsExec::Exec /TIMEOUT=50000 `"$PowerShellPath" -NoProfile -NonInteractive -ExecutionPolicy Bypass -Command "$$d = $$env:OMP_INSTALL_DIR; if (-not $$d) { exit 3 }; if (-not $$d.EndsWith('\')) { $$d += '\' }; $$q = { @(Get-CimInstance Win32_Process -EA Stop | ? { $$_.ExecutablePath -and $$_.ExecutablePath.StartsWith($$d, [StringComparison]::OrdinalIgnoreCase) }) }; $$end = (Get-Date).AddSeconds(35); do { $$p = @(& $$q); if ($$p.Count -eq 0) { exit 0 }; Start-Sleep -Milliseconds 500 } while ((Get-Date) -lt $$end); $$p | % { Stop-Process -Id $$_.ProcessId -Force -EA SilentlyContinue }; $$end = (Get-Date).AddSeconds(5); do { if (@(& $$q).Count -eq 0) { exit 2 }; Start-Sleep -Milliseconds 250 } while ((Get-Date) -lt $$end); exit 1"`
        Pop $R0
        ${if} $R0 == 2
          !insertmacro ompLog "wait-exit: processes remained after 35 s and were force-stopped"
        ${elseIf} $R0 != 0
          !insertmacro ompLog "wait-exit: cannot confirm process exit (rc=$R0); keeping the installed app"
          SetErrorLevel 2
          Quit
        ${else}
          !insertmacro ompLog "wait-exit: no installed processes remain"
        ${endIf}
      ${else}
        ; The template's tasklist fallback sees only Momo.exe, not momo-core or helpers.
        !insertmacro ompLog "wait-exit: PowerShell unavailable; keeping the installed app"
        SetErrorLevel 2
        Quit
      ${endIf}
    ${endIf}
  !endif
!macroend

!macro customCheckAppRunning
  !ifndef BUILD_UNINSTALLER
    ${if} ${isUpdated}
      ${if} ${Silent}
        !insertmacro ompLog "begin update (silent)"
      ${else}
        !insertmacro ompLog "begin update (visible)"
      ${endIf}
    ${else}
      !insertmacro ompLog "begin standalone setup"
    ${endIf}
  !endif
  !insertmacro ompPinBanner
  !insertmacro ompCleanPowerShellEnv
  !insertmacro IS_POWERSHELL_AVAILABLE
  ; A manual install keeps the builder's close prompt. The updater already
  ; asked Momo to quit and only waits for processes inside this exact folder.
  ${ifNot} ${isUpdated}
    !insertmacro _CHECK_APP_RUNNING
  ${endIf}
  !insertmacro ompWaitForAppExit
  !insertmacro ompSkipRepeatedFailure
  !insertmacro ompKeepOldFolder
!macroend

; Handle NSIS aborts between the backup and customInstall (e.g. writing the
; embedded uninstaller). A killed setup cannot call back. Its next run uses
; the same checked recovery path in ompKeepOldFolder.
!macro customHeader
  !ifndef BUILD_UNINSTALLER
    Function .onInstFailed
      ${if} $ompBackupMode == "renamed"
        !insertmacro ompLog "install-failed: NSIS aborted after backup"
        !insertmacro ompUserDataDir
        !insertmacro ompRecordFailure
        !insertmacro ompRestoreOldFolder "incomplete"
      ${endIf}
    FunctionEnd
  !endif
!macroend

!macro customInstall
  !insertmacro ompCheckNewFolder
!macroend
