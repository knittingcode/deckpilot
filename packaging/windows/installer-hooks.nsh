; DeckPilot's hooks for the NSIS installer Tauri generates
; (apps/desktop/src-tauri/tauri.conf.json, bundle > windows > nsis >
; installerHooks). The macros are expanded inside the generated
; installer.nsi, where $INSTDIR, $UpdateMode and LogicLib are defined.
;
; Uninstalling removes the agent's start-at-login entry of this
; installation. The agent writes it as the value "DeckPilot Agent" of the
; per-user Run key (apps/agent/src/autostart.rs); the generated uninstaller
; only removes a value named after the product ("DeckPilot"), so without
; this hook the entry stayed and pointed at a deleted agent at every login.
;
; - Only when uninstalling, never for an update: the updater runs the old
;   uninstaller with /UPDATE before the new version is installed, and
;   start at login must survive it.
; - Only an entry that starts this installation's agent
;   ($INSTDIR\deckpilot-agent.exe, the path quoted or not, followed by
;   nothing or by arguments). An entry of another installation (the MSI,
;   another folder) is left alone.
; - The Task Manager's enabled/disabled flag of the same name
;   (Explorer\StartupApproved\Run) goes with it.
; - Nothing else: the data directory (%APPDATA%\io.github.knittingcode.
;   deckpilot: configuration, backups, plugins, logs) and the database key
;   in the Credential Manager stay, as before. Only the uninstaller's own
;   "delete the application data" box, unticked by default, removes data.
;
; tools/ci/check-nsis-uninstall.ps1 runs these cases against the built
; installer in the Packaging workflow.

!define DECKPILOT_RUN_KEY "Software\Microsoft\Windows\CurrentVersion\Run"
!define DECKPILOT_STARTUP_APPROVED_KEY "Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run"
!define DECKPILOT_AUTOSTART_VALUE "DeckPilot Agent"

!macro NSIS_HOOK_POSTUNINSTALL
  ${If} $UpdateMode <> 1
    Push $R0
    Push $R1
    Push $R2
    Push $R3
    Push $R4
    ReadRegStr $R0 HKCU "${DECKPILOT_RUN_KEY}" "${DECKPILOT_AUTOSTART_VALUE}"
    StrCpy $R1 "$INSTDIR\deckpilot-agent.exe"
    StrLen $R2 $R1
    ; $R4: 1 when the entry starts this installation's agent.
    StrCpy $R4 0
    ; Unquoted: the path, then the end or a space.
    StrCpy $R3 $R0 $R2
    ${If} $R3 == $R1
      StrCpy $R3 $R0 1 $R2
      ${If} $R3 == ""
      ${OrIf} $R3 == " "
        StrCpy $R4 1
      ${EndIf}
    ${EndIf}
    ; Quoted: a quote, the path, a quote.
    StrCpy $R3 $R0 1
    ${If} $R3 == '"'
      StrCpy $R3 $R0 $R2 1
      ${If} $R3 == $R1
        IntOp $R3 $R2 + 1
        StrCpy $R3 $R0 1 $R3
        ${If} $R3 == '"'
          StrCpy $R4 1
        ${EndIf}
      ${EndIf}
    ${EndIf}
    ${If} $R4 = 1
      DeleteRegValue HKCU "${DECKPILOT_RUN_KEY}" "${DECKPILOT_AUTOSTART_VALUE}"
      DeleteRegValue HKCU "${DECKPILOT_STARTUP_APPROVED_KEY}" "${DECKPILOT_AUTOSTART_VALUE}"
    ${EndIf}
    Pop $R4
    Pop $R3
    Pop $R2
    Pop $R1
    Pop $R0
  ${EndIf}
!macroend
