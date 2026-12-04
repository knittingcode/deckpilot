import { describe, expect, it } from "vitest"

import type { EffectSpec, KeyEffectPreview } from "@/lib/types"
import { LIMITS } from "@/test/key-effects"

import { copyName, defaultSpec, frameAt, nextChangeIn, specProblems, withKind } from "./model"

describe("effect specs", () => {
  it("start from the engine's defaults, ending by themselves for completions", () => {
    expect(defaultSpec("pulse", "#facc15", "running")).toEqual({
      type: "pulse",
      color: "#facc15",
      minOpacity: 18,
      maxOpacity: 100,
      cycleMs: 1400,
      thickness: 4,
      radius: 8,
      easing: "sine",
    })
    expect(defaultSpec("pulse", "#dc2626", "failed")).toMatchObject({ timeoutMs: 3000 })
    expect(defaultSpec("solid", "#dc2626", "running")).not.toHaveProperty("durationMs")
    expect(defaultSpec("flash", "#22c55e", "succeeded")).toMatchObject({
      count: 5,
      onMs: 120,
      offMs: 120,
      thickness: 6,
    })
    for (const kind of ["pulse", "flash", "solid"] as const) {
      for (const state of ["running", "succeeded"] as const) {
        expect(specProblems(defaultSpec(kind, "#000000", state), state, LIMITS)).toEqual([])
      }
    }
  })

  it("report values out of the engine's bounds instead of clamping them", () => {
    const flash = { ...defaultSpec("flash", "#22c55e", "succeeded"), count: 11 }
    expect(specProblems(flash, "succeeded", LIMITS)).toEqual([
      { parameter: "count", min: 1, max: 10 },
    ])
    const long = {
      ...defaultSpec("flash", "#22c55e", "succeeded"),
      count: 10,
      onMs: 2000,
      offMs: 2000,
    }
    expect(specProblems(long, "succeeded", LIMITS)).toEqual([{ problem: "flashTooLong" }])
    const pulse: EffectSpec = {
      type: "pulse",
      color: "#facc15",
      minOpacity: 90,
      maxOpacity: 50,
      cycleMs: 1400,
      thickness: 4,
      radius: 8,
    }
    expect(specProblems(pulse, "running", LIMITS)).toEqual([{ problem: "opacityOrder" }])
    expect(specProblems({ ...pulse, minOpacity: 0, maxOpacity: 9 }, "running", LIMITS)).toEqual([
      { parameter: "maxOpacity", min: 10, max: 100 },
    ])
    expect(
      specProblems(
        { ...defaultSpec("solid", "#123456", "running"), thickness: Number.NaN },
        "running",
        LIMITS,
      ),
    ).toEqual([{ parameter: "thickness", min: 1, max: 12 }])
    expect(specProblems({ ...pulse, minOpacity: 18, color: "red" }, "running", LIMITS)).toEqual([
      { problem: "color" },
    ])
  })

  it("must end by themselves for a completion", () => {
    const endless = defaultSpec("pulse", "#dc2626", "running")
    expect(specProblems(endless, "failed", LIMITS)).toEqual([{ problem: "mustEnd" }])
    expect(specProblems(endless, "running", LIMITS)).toEqual([])
  })

  it("keep their colour when their kind changes", () => {
    const pulse = { ...defaultSpec("pulse", "#123456", "running"), radius: 3 }
    expect(withKind(pulse, "flash", "succeeded")).toMatchObject({
      type: "flash",
      color: "#123456",
      radius: 3,
    })
    expect(withKind(pulse, "pulse", "running")).toBe(pulse)
  })
})

describe("copy names", () => {
  const suffix = (n: number) => (n === 1 ? " (copy)" : ` (copy ${String(n)})`)
  it("are not taken, ignoring case, and fit the limit", () => {
    expect(copyName("Build", ["Build"], 60, suffix)).toBe("Build (copy)")
    expect(copyName("Build", ["Build", "build (COPY)"], 60, suffix)).toBe("Build (copy 2)")
    const long = "ż".repeat(60)
    const copy = copyName(long, [long], 60, suffix)
    expect(Array.from(copy)).toHaveLength(60)
    expect(copy.endsWith(" (copy)")).toBe(true)
  })
})

describe("playback", () => {
  const frames = (...durations: number[]) =>
    durations.map((durationMs, i) => ({ image: `f${String(i)}`, durationMs }))
  const flash: KeyEffectPreview = {
    // On, off, on, off, the end.
    frames: frames(120, 120, 120, 120, 0),
    looping: false,
    durationMs: 480,
    still: "still",
  }
  const pulse: KeyEffectPreview = {
    frames: frames(100, 100, 100),
    looping: true,
    durationMs: null,
    still: "still",
  }

  it("plays a flash once and is over at its end", () => {
    expect(frameAt(flash, 0)).toBe(0)
    expect(frameAt(flash, 119)).toBe(0)
    expect(frameAt(flash, 120)).toBe(1)
    expect(frameAt(flash, 479)).toBe(3)
    expect(frameAt(flash, 480)).toBeNull()
    expect(nextChangeIn(flash, 100)).toBe(20)
    expect(nextChangeIn(flash, 480)).toBeNull()
  })

  it("loops a pulse until it is stopped or its persistent timeout", () => {
    expect(frameAt(pulse, 250)).toBe(2)
    expect(frameAt(pulse, 3_250)).toBe(2)
    expect(nextChangeIn(pulse, 250)).toBe(50)
    expect(frameAt(pulse, 900, 1000)).toBe(0)
    expect(frameAt(pulse, 1000, 1000)).toBeNull()
    expect(nextChangeIn(pulse, 990, 1000)).toBe(10)
  })

  it("keeps a steady border without an end", () => {
    const solid: KeyEffectPreview = {
      frames: frames(1),
      looping: false,
      durationMs: null,
      still: "s",
    }
    expect(frameAt(solid, 0)).toBe(0)
    expect(frameAt(solid, 60_000)).toBe(0)
    expect(nextChangeIn(solid, 60_000)).toBeNull()
  })
})
