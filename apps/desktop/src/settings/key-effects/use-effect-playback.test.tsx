// @vitest-environment jsdom
import { act, cleanup, renderHook } from "@testing-library/react"
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest"

import type { KeyEffectPreview } from "@/lib/types"

import { useEffectPlayback } from "./use-effect-playback"

vi.mock("@/lib/api", async () => (await import("@/test/api-mock")).apiModule)

beforeAll(() => {
  window.matchMedia = vi.fn().mockImplementation(() => ({
    matches: false,
    addEventListener: vi.fn(),
    removeEventListener: vi.fn(),
  }))
})
beforeEach(() => {
  vi.useFakeTimers()
})
afterEach(() => {
  cleanup()
  vi.useRealTimers()
})

const flashes: KeyEffectPreview = {
  frames: [
    { image: "on-1", durationMs: 200 },
    { image: "off-1", durationMs: 200 },
    { image: "on-2", durationMs: 200 },
    { image: "off-2", durationMs: 200 },
    { image: "end", durationMs: 0 },
  ],
  looping: false,
  durationMs: 800,
  still: "still",
}

describe("effect playback", () => {
  it("runs no timer while there is nothing to play", () => {
    let renders = 0
    renderHook(() => {
      renders += 1
      return useEffectPlayback(null, "fx-1")
    })
    const before = renders
    expect(vi.getTimerCount()).toBe(0)
    act(() => {
      vi.advanceTimersByTime(2_000)
    })
    expect(renders).toBe(before)
  })

  it("plays from where the effect is once its frames arrive", () => {
    const { result, rerender } = renderHook(
      ({ preview }: { preview: KeyEffectPreview | null }) => useEffectPlayback(preview, "fx-1"),
      { initialProps: { preview: null as KeyEffectPreview | null } },
    )
    expect(result.current).toBeNull()
    // The frames took 450 ms: the effect is in its third phase by then.
    act(() => {
      vi.advanceTimersByTime(450)
    })
    rerender({ preview: flashes })
    act(() => {
      vi.advanceTimersByTime(0)
    })
    expect(result.current).toBe("on-2")
    act(() => {
      vi.advanceTimersByTime(400)
    })
    expect(result.current).toBeNull()
    expect(vi.getTimerCount()).toBe(0)
  })
})
