// @vitest-environment jsdom
import "@testing-library/jest-dom/vitest"

import { act, renderHook, waitFor } from "@testing-library/react"
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"

import { i18n } from "@/i18n"
import { moduleInfo } from "@/lib/test-fixtures"
import type { ModuleInfo } from "@/lib/types"
import { DATA_CHANGED_EVENT, EDITING_PROFILE_EVENT, WINDOW_INSTANCE } from "@/lib/window-sync"
import { api, resetApi } from "@/test/api-mock"
import { agentConnection, profiles } from "@/test/fixtures"
import { emitBackend, eventModule, resetBackend } from "@/test/tauri"

import { useAppData } from "./app-data"

vi.mock("@/lib/api", async () => {
  const mock = (await import("@/test/api-mock")).apiModule
  const real = await vi.importActual<typeof import("@/lib/api")>("@/lib/api")
  return { ...real, ...mock }
})
vi.mock("@tauri-apps/api/event", async () => (await import("@/test/tauri")).eventModule)

beforeEach(() => {
  resetApi()
  resetBackend()
  eventModule.emit.mockClear()
  localStorage.clear()
  // Inside Tauri, where windows announce their changes.
  Object.assign(window, { __TAURI_INTERNALS__: {} })
  api.listProfiles.mockResolvedValue(profiles())
  api.listModules.mockResolvedValue([])
  api.agentStatus.mockResolvedValue(agentConnection())
  api.updateState.mockRejectedValue(new Error("no updater"))
})
afterEach(() => {
  delete (window as { __TAURI_INTERNALS__?: unknown }).__TAURI_INTERNALS__
})

async function listening() {
  await waitFor(() => {
    expect(emitBackend(DATA_CHANGED_EVENT, { source: WINDOW_INSTANCE })).toBeGreaterThan(0)
  })
}

describe("app data across windows", () => {
  it("announces its changes and reloads on the other windows' announcements", async () => {
    const { result } = renderHook(() => useAppData())
    await listening()
    await waitFor(() => {
      expect(result.current.profiles.status).toBe("ready")
    })
    const loads = api.listProfiles.mock.calls.length
    const modules = api.listModules.mock.calls.length

    act(() => {
      result.current.refresh()
      result.current.setModules([])
    })
    expect(eventModule.emit).toHaveBeenCalledWith(DATA_CHANGED_EVENT, {
      source: WINDOW_INSTANCE,
    })
    expect(eventModule.emit).toHaveBeenCalledWith(DATA_CHANGED_EVENT, {
      modules: true,
      source: WINDOW_INSTANCE,
    })

    // Another window enabled a module.
    act(() => {
      emitBackend(DATA_CHANGED_EVENT, { modules: true, source: "settings-window" })
    })
    await waitFor(() => {
      expect(api.listModules.mock.calls.length).toBe(modules + 1)
    })
    await waitFor(() => {
      expect(api.listProfiles.mock.calls.length).toBeGreaterThan(loads + 1)
    })
  })

  it("follows another window's profile choice unless it refuses it", async () => {
    let accept = true
    const { result } = renderHook(() => useAppData({ acceptEditing: () => accept }))
    await listening()
    act(() => {
      result.current.setEditingProfileId("work")
    })
    expect(eventModule.emit).toHaveBeenLastCalledWith(EDITING_PROFILE_EVENT, {
      id: "work",
      source: WINDOW_INSTANCE,
    })
    act(() => {
      emitBackend(EDITING_PROFILE_EVENT, { id: "home", source: "settings-window" })
    })
    expect(result.current.editing).toBe("home")

    // Unsaved changes: refused, and the other window is told this one's choice.
    accept = false
    act(() => {
      emitBackend(EDITING_PROFILE_EVENT, { id: "work", source: "settings-window" })
    })
    expect(result.current.editing).toBe("home")
    expect(eventModule.emit).toHaveBeenLastCalledWith(EDITING_PROFILE_EVENT, {
      id: "home",
      source: WINDOW_INSTANCE,
    })
  })
})

describe("the built-in modules' texts", () => {
  afterEach(async () => {
    await i18n.changeLanguage("en")
  })

  it("follow the window's language, the manifests' English otherwise", async () => {
    api.listModules.mockResolvedValue([
      moduleInfo({
        id: "terminal",
        name: "Terminal",
        description:
          "Runs programs in interactive terminal sessions that you see and answer in Terminals.",
        pages: [{ id: "terminals", title: "Terminals", order: 30 } as ModuleInfo["pages"][number]],
        config: [
          {
            key: "allowSessions",
            label: "Allow keys to start terminal sessions",
            description: "Lets “Run in terminal” start the allowed programs on this computer.",
            kind: { type: "boolean" },
            required: true,
          },
        ],
        actionTypes: [
          {
            id: "terminal.run",
            name: "Run in terminal",
            description: "Runs a program.",
            category: "Terminal",
            requiresProject: false,
            parameters: [],
          },
        ],
      }),
      moduleInfo({ id: "notifications", name: "Notifications" }),
      // A plugin's module keeps the plugin's own texts.
      moduleInfo({
        id: "system",
        name: "Acme System",
        plugin: { state: "enabled" } as ModuleInfo["plugin"],
      }),
    ])
    const { result } = renderHook(() => useAppData())
    await waitFor(() => {
      expect(result.current.modules?.length).toBe(3)
    })
    expect(result.current.modules?.[0]?.pages[0]?.title).toBe("Terminals")

    await act(async () => {
      await i18n.changeLanguage("pl")
    })
    const [terminal, notifications, plugin] = result.current.modules ?? []
    expect(terminal?.name).toBe("Terminal")
    expect(terminal?.description).toBe(
      "Uruchamia programy w interaktywnych sesjach terminala, które widzisz i obsługujesz w widoku Terminale.",
    )
    expect(terminal?.pages[0]?.title).toBe("Terminale")
    expect(terminal?.config[0]?.label).toBe("Zezwól klawiszom na uruchamianie sesji terminala")
    // A manifest text whose English is not the catalog's (the manifest
    // changed, its translation did not): the manifest's, never a stale one.
    expect(terminal?.config[0]?.description).toBe(
      "Lets “Run in terminal” start the allowed programs on this computer.",
    )
    expect(terminal?.actionTypes[0]?.description).toBe("Runs a program.")
    expect(terminal?.actionTypes[0]?.name).toBe("Uruchom w terminalu")
    expect(notifications?.name).toBe("Powiadomienia")
    expect(plugin?.name).toBe("Acme System")
  })
})
