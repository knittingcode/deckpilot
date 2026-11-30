// @vitest-environment jsdom
// The library's "Run <script>" entries (the Scripts plugin's run action,
// one per script of the profile) are offered only while the plugin is on:
// a disabled plugin still lists its action, but a key put on it would do
// nothing.
import "@testing-library/jest-dom/vitest"

import { cleanup, screen } from "@testing-library/react"
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest"

import { LayoutEditor } from "@/layout-editor/editor"
import { pluginModules } from "@/lib/plugin-actions"
import { RUN_SCRIPT, SCRIPTS_PLUGIN } from "@/lib/plugin-features"
import type { DeviceLayout, DeviceModel, StoredScript } from "@/lib/types"
import type { PluginState, PluginSummary } from "@/plugins/types"
import { api, resetApi } from "@/test/api-mock"
import { installDomStubs } from "@/test/dom"
import { ACTION_TYPES, builtInModules, profileView, savedByAgent } from "@/test/fixtures"
import { renderWithApp } from "@/test/render"
import { resetToasts } from "@/test/toast"

vi.mock("@/lib/api", async () => (await import("@/test/api-mock")).apiModule)
vi.mock("sonner", async () => (await import("@/test/toast")).sonnerModule)

function scriptsPlugin(state: PluginState): PluginSummary {
  const enabled = state === "enabled"
  return {
    id: SCRIPTS_PLUGIN,
    name: "Scripts",
    publisher: "DeckPilot",
    version: "0.1.0",
    state,
    origin: { type: "bundled" },
    actions: [
      {
        action: "run",
        actionType: RUN_SCRIPT,
        name: "Run script",
        available: enabled,
        ...(enabled ? {} : { unavailableReason: "the plugin is disabled" }),
        definition: {
          id: RUN_SCRIPT,
          name: "Run script",
          description: "Runs a script.",
          category: "Scripts",
          parameters: [
            {
              key: "script",
              label: "Script",
              kind: { type: "text", multiline: false },
              required: true,
            },
          ],
          requiresProject: false,
        },
      },
    ],
  }
}

const deploy: StoredScript = {
  script: {
    id: "s-deploy",
    name: "Deploy",
    source: "deckpilot.log('hi')",
    revision: 1,
    settings: { timeoutMs: 60_000, stopOnError: false, memoryMiB: 64, description: "" },
  },
  trust: "trusted",
  grants: null,
  createdAt: 1,
  updatedAt: 1,
}

const mk2: DeviceModel = {
  id: "elgato.streamdeck.mk2",
  vendor: "Elgato",
  name: "Stream Deck MK.2",
  usb: null,
  capabilities: { keys: { rows: 3, columns: 5, image: null }, encoders: null, touch: null },
  support: "verified",
  verification: [],
}

const layout: DeviceLayout = {
  id: "layout",
  name: "Main",
  model: mk2.id,
  homePage: "home",
  explicitTree: true,
  pages: [{ id: "home", name: "Home", bindings: [] }],
}

beforeAll(() => {
  installDomStubs()
  Element.prototype.hasPointerCapture = () => false
  Element.prototype.releasePointerCapture = () => undefined
  Element.prototype.scrollIntoView = () => undefined
})
beforeEach(() => {
  vi.stubEnv("VITE_DECKPILOT_PLUGINS", "1")
  resetApi()
  resetToasts()
  api.previewLayout.mockResolvedValue([])
  api.listIcons.mockResolvedValue([])
  api.listActionTypes.mockResolvedValue([ACTION_TYPES.openUrl])
  api.getGestureDefaults.mockResolvedValue({ doubleClickMs: 350, longPressMs: 800 })
  api.saveLayout.mockImplementation((_, saved) => Promise.resolve(savedByAgent(saved)))
  api.listScripts.mockResolvedValue([deploy])
})
afterEach(() => {
  cleanup()
  vi.unstubAllEnvs()
})

function renderEditor(state: PluginState) {
  return renderWithApp(
    <LayoutEditor
      profileId="profile-1"
      view={profileView({ layouts: [layout] })}
      model={mk2}
      saved={layout}
      onDirtyChange={vi.fn()}
      onSaved={vi.fn()}
    />,
    { modules: builtInModules(), pluginModules: pluginModules([scriptsPlugin(state)]) },
  )
}

describe("Run <script> entries in the library", () => {
  it("are offered while the Scripts plugin is on", async () => {
    renderEditor("enabled")
    expect(await screen.findByLabelText("Drag Run Deploy onto a control")).toBeInTheDocument()
  })

  it("are not offered while it is disabled", async () => {
    renderEditor("disabled")
    // The library is there, with the core's entries.
    expect(
      await screen.findByLabelText("Drag New folder onto an empty control"),
    ).toBeInTheDocument()
    expect(screen.queryByText("Run Deploy")).not.toBeInTheDocument()
    expect(api.listScripts).not.toHaveBeenCalled()
  })
})
