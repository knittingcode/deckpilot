// Key effect profiles in the app (docs/key-effects.md): pure helpers for
// the settings page and the device mirror. The bounds come from the engine
// (`keyEffectLimits`); nothing here invents a limit of its own, and a value
// out of range is reported, never clamped silently. The agent checks every
// save again.

import type {
  EffectKind,
  EffectLimits,
  EffectProfile,
  EffectSpec,
  EffectState,
  KeyEffectPreview,
} from "@/lib/types"

/** The states in the order the page shows them. */
export const EFFECT_STATES: EffectState[] = ["running", "succeeded", "failed", "cancelled"]

export const EFFECT_KINDS: EffectKind[] = ["pulse", "flash", "solid"]

/** The id of the built-in profile of Run in terminal's feedback. */
export const TERMINAL_STATUS = "builtin:terminal-status"

/** Running is what happens now; the others are how it ended and end by themselves. */
export function isCompletion(state: EffectState): boolean {
  return state !== "running"
}

/** The engine's defaults (deckpilot_core::key_effects::spec::defaults). */
const DEFAULTS = {
  minOpacity: 18,
  maxOpacity: 100,
  cycleMs: 1400,
  pulseThickness: 4,
  flashThickness: 6,
  solidThickness: 4,
  radius: 8,
  flashCount: 5,
  flashOnMs: 120,
  flashOffMs: 120,
  /** How long a completion's pulse or border lasts by default. */
  completionMs: 3000,
} as const

/** A `kind` effect of `color` with the engine's defaults; one that ends by itself for a completion state. */
export function defaultSpec(kind: EffectKind, color: string, state: EffectState): EffectSpec {
  const ends = isCompletion(state)
  switch (kind) {
    case "pulse":
      return {
        type: "pulse",
        color,
        minOpacity: DEFAULTS.minOpacity,
        maxOpacity: DEFAULTS.maxOpacity,
        cycleMs: DEFAULTS.cycleMs,
        thickness: DEFAULTS.pulseThickness,
        radius: DEFAULTS.radius,
        easing: "sine",
        ...(ends ? { timeoutMs: DEFAULTS.completionMs } : {}),
      }
    case "flash":
      return {
        type: "flash",
        color,
        count: DEFAULTS.flashCount,
        onMs: DEFAULTS.flashOnMs,
        offMs: DEFAULTS.flashOffMs,
        thickness: DEFAULTS.flashThickness,
        radius: DEFAULTS.radius,
        restore: { mode: "restore" },
      }
    case "solid":
      return {
        type: "solid",
        color,
        thickness: DEFAULTS.solidThickness,
        radius: DEFAULTS.radius,
        ...(ends ? { durationMs: DEFAULTS.completionMs } : {}),
      }
  }
}

/** The colour each state starts with (the built-in profile's). */
export const STATE_COLORS: Record<EffectState, string> = {
  running: "#facc15",
  succeeded: "#22c55e",
  failed: "#dc2626",
  cancelled: "#9ca3af",
}

/** Why a value is refused: the parameter and its bounds, as the engine words it. */
export type SpecProblem =
  | { parameter: string; min: number; max: number }
  | { problem: "opacityOrder" | "flashTooLong" | "mustEnd" | "color" }

const COLOR = /^#[0-9a-fA-F]{6}$/

/**
 * What is wrong with `spec` for `state`, with the engine's bounds
 * (`EffectSpec::validate`, and a completion effect must end by itself).
 */
export function specProblems(
  spec: EffectSpec,
  state: EffectState,
  limits: EffectLimits,
): SpecProblem[] {
  const problems: SpecProblem[] = []
  const check = (parameter: string, value: number, [min, max]: [number, number]) => {
    if (!Number.isInteger(value) || value < min || value > max)
      problems.push({ parameter, min, max })
  }
  if (!COLOR.test(spec.color)) problems.push({ problem: "color" })
  switch (spec.type) {
    case "pulse":
      check("minOpacity", spec.minOpacity, limits.opacity)
      check("maxOpacity", spec.maxOpacity, [limits.minMaxOpacity, limits.opacity[1]])
      if (spec.minOpacity > spec.maxOpacity) problems.push({ problem: "opacityOrder" })
      check("cycleMs", spec.cycleMs, limits.cycleMs)
      check("thickness", spec.thickness, limits.thickness)
      check("radius", spec.radius, limits.radius)
      if (spec.timeoutMs !== undefined) check("timeoutMs", spec.timeoutMs, limits.pulseTimeoutMs)
      else if (isCompletion(state)) problems.push({ problem: "mustEnd" })
      break
    case "flash":
      check("count", spec.count, limits.flashCount)
      check("onMs", spec.onMs, limits.flashPhaseMs)
      check("offMs", spec.offMs, limits.flashPhaseMs)
      if (spec.count * (spec.onMs + spec.offMs) > limits.flashTotalMs)
        problems.push({ problem: "flashTooLong" })
      check("thickness", spec.thickness, limits.flashThickness)
      check("radius", spec.radius, limits.radius)
      if (spec.restore?.mode === "hold") check("holdMs", spec.restore.ms, limits.holdMs)
      break
    case "solid":
      check("thickness", spec.thickness, limits.thickness)
      check("radius", spec.radius, limits.radius)
      if (spec.durationMs !== undefined)
        check("durationMs", spec.durationMs, limits.solidDurationMs)
      else if (isCompletion(state)) problems.push({ problem: "mustEnd" })
      break
  }
  return problems
}

/** Whether every effect of `profile` passes and it has one at least. */
export function profileProblems(
  profile: EffectProfile,
  limits: EffectLimits,
): Partial<Record<EffectState, SpecProblem[]>> {
  const found: Partial<Record<EffectState, SpecProblem[]>> = {}
  for (const state of EFFECT_STATES) {
    const spec = profile[state]
    if (!spec) continue
    const problems = specProblems(spec, state, limits)
    if (problems.length > 0) found[state] = problems
  }
  return found
}

export function hasEffects(profile: EffectProfile): boolean {
  return EFFECT_STATES.some((state) => profile[state] !== undefined)
}

/**
 * `spec` as another kind, keeping its colour (and what both kinds have:
 * thickness within the new kind's bounds, radius).
 */
export function withKind(spec: EffectSpec, kind: EffectKind, state: EffectState): EffectSpec {
  if (spec.type === kind) return spec
  return { ...defaultSpec(kind, spec.color, state), radius: spec.radius }
}

/** The name `name` would have as a copy: `<name> (copy)`, `(copy 2)`, … not taken, within `max` characters. */
export function copyName(
  name: string,
  taken: string[],
  max: number,
  suffix: (n: number) => string,
): string {
  const lower = new Set(taken.map((t) => t.trim().toLowerCase()))
  for (let n = 1; n < 1000; n++) {
    const end = suffix(n)
    const candidate =
      Array.from(name.trim())
        .slice(0, Math.max(0, max - Array.from(end).length))
        .join("") + end
    if (!lower.has(candidate.toLowerCase())) return candidate
  }
  return name
}

/**
 * The frame of `preview` shown `t` ms after the effect started: a looping
 * preview repeats its frames (a pulse's cycle) until `endsMs`; one that
 * plays once is over after its frames. `null`: it is over (the key's own
 * look).
 */
export function frameAt(
  preview: KeyEffectPreview,
  t: number,
  endsMs?: number | null,
): number | null {
  const end = endsMs ?? preview.durationMs
  if (end !== null && t >= end) return null
  const total = preview.frames.reduce((sum, frame) => sum + frame.durationMs, 0)
  if (preview.frames.length === 0) return null
  let at = preview.looping && total > 0 ? t % total : t
  for (let index = 0; index < preview.frames.length; index++) {
    const shown = preview.frames[index]?.durationMs ?? 0
    if (at < shown) return index
    at -= shown
  }
  // Past the last frame: a steady effect without an end keeps its last one.
  if (!preview.looping && end === null) return preview.frames.length - 1
  return null
}

/** How long until the frame at `t` changes; `null`: never (or it is over). */
export function nextChangeIn(
  preview: KeyEffectPreview,
  t: number,
  endsMs?: number | null,
): number | null {
  const index = frameAt(preview, t, endsMs)
  if (index === null) return null
  const end = endsMs ?? preview.durationMs
  const total = preview.frames.reduce((sum, frame) => sum + frame.durationMs, 0)
  let at = preview.looping && total > 0 ? t % total : t
  let start = 0
  for (let i = 0; i < index; i++) start += preview.frames[i]?.durationMs ?? 0
  at -= start
  const left = (preview.frames[index]?.durationMs ?? 0) - at
  const untilEnd = end === null ? Infinity : end - t
  const next = Math.min(left > 0 ? left : Infinity, untilEnd)
  return Number.isFinite(next) ? Math.max(1, next) : null
}
