// @vitest-environment jsdom
import "@testing-library/jest-dom/vitest"

import { act, cleanup, render, waitFor } from "@testing-library/react"
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest"

import type { AgentConnection, DeviceInfo, KeyEffectEntry } from "@/lib/types"
import { api, resetApi } from "@/test/api-mock"
import { emitBackend, resetBackend } from "@/test/tauri"

import { KEY_EFFECTS_EVENT, useKeyEffectOverlays } from "./use-key-effect-overlays"

vi.mock("@/lib/api", async () => (await import("@/test/api-mock")).apiModule)
vi.mock("@tauri-apps/api/event", async () => (await import("@/test/tauri")).eventModule)

let reducedMotion = false

beforeAll(() => {
  window.matchMedia = vi.fn().mockImplementation((query: string) => ({
    matches: query.includes("reduced-motion") ? reducedMotion : false,
    addEventListener: vi.fn(),
    removeEventListener: vi.fn(),
  }))
})
beforeEach(() => {
  resetApi()
  resetBackend()
  reducedMotion = false
  api.watchKeyEffects.mockResolvedValue(7)
  // Two flashes of 40 ms on, 40 ms off: over after 160 ms.
  api.previewKeyEffect.mockResolvedValue({
    frames: [
      { image: "on-1", durationMs: 40 },
      { image: "off-1", durationMs: 40 },
      { image: "on-2", durationMs: 40 },
      { image: "off-2", durationMs: 40 },
      { image: "end", durationMs: 0 },
    ],
    looping: false,
    durationMs: 160,
    still: "still",
  })
})
afterEach(cleanup)

const agent = (capabilities: string[]) =>
  ({ running: true, capabilities, status: null }) as unknown as AgentConnection
const device = {
  id: { model: "elgato.stream-deck-mk2", serial: "SIM-1" },
  state: "connected",
} as unknown as DeviceInfo

function Mirror({ connection }: { connection: AgentConnection }) {
  const overlays = useKeyEffectOverlays({
    agent: connection,
    device,
    layoutId: "layout-1",
    pageId: "page-1",
    keyPixels: 144,
  })
  return (
    <div>
      {[...overlays].map(([key, node]) => (
        <div key={key} data-key={key}>
          {node}
        </div>
      ))}
    </div>
  )
}

const entry = (patch: Partial<KeyEffectEntry> = {}): KeyEffectEntry => ({
  control: { kind: "key", index: 3 },
  instance: "fx-1",
  layer: "completion",
  spec: {
    type: "flash",
    color: "#22c55e",
    count: 2,
    onMs: 50,
    offMs: 50,
    thickness: 6,
    radius: 8,
  },
  elapsedMs: 0,
  ...patch,
})

const shown = () =>
  document.querySelector<HTMLImageElement>("[data-slot=key-effect-overlay]")?.getAttribute("src")

describe("the device mirror's key effects", () => {
  it("watches the page and plays each key's effect from where it is until it ends", async () => {
    render(<Mirror connection={agent(["keyEffects"])} />)
    await waitFor(() => {
      expect(api.watchKeyEffects).toHaveBeenCalledWith(
        { model: "elgato.stream-deck-mk2", serial: "SIM-1" },
        "layout-1",
        "page-1",
      )
    })
    act(() => {
      emitBackend(KEY_EFFECTS_EVENT, { watch: 7, kind: "effects", effects: [entry()] })
    })
    await waitFor(() => {
      expect(shown()).toBe("on-1")
    })
    // Only the border, drawn at the key's size, with the device's timing.
    expect(api.previewKeyEffect).toHaveBeenCalledWith(entry().spec, 144, true)
    expect(document.querySelector("[data-key]")?.getAttribute("data-key")).toBeTruthy()
    await waitFor(() => {
      expect(shown()).toBe("off-1")
    })
    // Over: the key's own image again.
    await waitFor(() => {
      expect(shown()).toBeUndefined()
    })
  })

  it("starts an effect that has run a while at its place", async () => {
    render(<Mirror connection={agent(["keyEffects"])} />)
    await waitFor(() => {
      expect(api.watchKeyEffects).toHaveBeenCalled()
    })
    act(() => {
      emitBackend(KEY_EFFECTS_EVENT, {
        watch: 7,
        kind: "effects",
        effects: [entry({ elapsedMs: 85 })],
      })
    })
    await waitFor(() => {
      expect(shown()).toBe("on-2")
    })
    // Another watch's events are not this page's.
    act(() => {
      emitBackend(KEY_EFFECTS_EVENT, { watch: 6, kind: "effects", effects: [] })
    })
    expect(shown()).toBe("on-2")
    // Cleared: gone.
    act(() => {
      emitBackend(KEY_EFFECTS_EVENT, { watch: 7, kind: "effects", effects: [] })
    })
    expect(shown()).toBeUndefined()
  })

  it("shows one still frame while the effect lasts when motion is reduced", async () => {
    reducedMotion = true
    render(<Mirror connection={agent(["keyEffects"])} />)
    await waitFor(() => {
      expect(api.watchKeyEffects).toHaveBeenCalled()
    })
    act(() => {
      emitBackend(KEY_EFFECTS_EVENT, { watch: 7, kind: "effects", effects: [entry()] })
    })
    await waitFor(() => {
      expect(shown()).toBe("still")
    })
    await waitFor(() => {
      expect(shown()).toBeUndefined()
    })
  })

  it("asks nothing of an agent without key effects", async () => {
    render(<Mirror connection={agent(["keyStates"])} />)
    await new Promise((resolve) => setTimeout(resolve, 20))
    expect(api.watchKeyEffects).not.toHaveBeenCalled()
  })
})
