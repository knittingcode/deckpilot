import { afterEach, describe, expect, it, vi } from "vitest"

import { connectionsAvailable } from "./availability"

afterEach(() => {
  vi.unstubAllEnvs()
  vi.resetModules()
})

/** The settings pages of a build with these flags (the registry reads them once). */
async function pageIds(plugins: string, connections: string): Promise<string[]> {
  vi.stubEnv("VITE_DECKPILOT_PLUGINS", plugins)
  vi.stubEnv("VITE_DECKPILOT_CONNECTIONS", connections)
  vi.resetModules()
  const { settingsPages } = await import("@/settings/registry")
  return settingsPages([]).map((p) => p.id)
}

describe("connections availability (plugin API 1.14)", () => {
  it("is off in default and release builds", () => {
    expect(import.meta.env.VITE_DECKPILOT_CONNECTIONS).toBeUndefined()
    expect(connectionsAvailable()).toBe(false)
    // A release build: plugins on, connections not.
    vi.stubEnv("VITE_DECKPILOT_PLUGINS", "1")
    expect(connectionsAvailable()).toBe(false)
    for (const value of ["", "0", "true"]) {
      vi.stubEnv("VITE_DECKPILOT_CONNECTIONS", value)
      expect(connectionsAvailable()).toBe(false)
    }
    // Connections without plugins: still off.
    vi.stubEnv("VITE_DECKPILOT_PLUGINS", "")
    vi.stubEnv("VITE_DECKPILOT_CONNECTIONS", "1")
    expect(connectionsAvailable()).toBe(false)
  })

  it("is on only with both flags", () => {
    vi.stubEnv("VITE_DECKPILOT_PLUGINS", "1")
    vi.stubEnv("VITE_DECKPILOT_CONNECTIONS", "1")
    expect(connectionsAvailable()).toBe(true)
  })

  // Three fresh imports of the registry: a cold transform can take a while.
  it("leaves Settings › Connections out of a release build", { timeout: 30_000 }, async () => {
    expect(await pageIds("1", "")).not.toContain("connections")
    expect(await pageIds("", "")).not.toContain("connections")
    expect(await pageIds("1", "1")).toContain("connections")
  })
})
