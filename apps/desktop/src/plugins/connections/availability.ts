// Whether this build offers connections of plugins: Settings › Connections
// and "Link remote…" on a project's repositories. Both need plugin API 1.14
// in the agent, which no released agent provides yet (the level is raised
// one step at a time: 1.12, 1.13, then 1.14), and the only plugin with
// connection types, Git Providers, is held until then. Shown before that,
// they would be features that cannot work: an empty page and a dialog with
// no connection to choose.
//
// Off unless the build sets both VITE_DECKPILOT_PLUGINS=1 and
// VITE_DECKPILOT_CONNECTIONS=1 (development and tests of the connections
// UI); release builds set only the first. Read at call time, so tests can
// stub it.
//
// Removing the flag: once a released agent provides plugin API 1.14 and
// bundles Git Providers, drop VITE_DECKPILOT_CONNECTIONS (here and in
// src/vite-env.d.ts), make this the plugins flag alone, and update the
// tests that stub it (availability.test.ts, repositories-editor.test.tsx).

/** The connections UI is built into this app. */
export function connectionsAvailable(): boolean {
  return (
    import.meta.env.VITE_DECKPILOT_PLUGINS === "1" &&
    import.meta.env.VITE_DECKPILOT_CONNECTIONS === "1"
  )
}
