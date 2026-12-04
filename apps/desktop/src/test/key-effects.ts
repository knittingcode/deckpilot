// Fixtures of key effects for tests (docs/key-effects.md).

import type { EffectLimits, EffectProfileEntry } from "@/lib/types"

/** The engine's bounds (`key_effect_limits`). */
export const LIMITS: EffectLimits = {
  opacity: [0, 100],
  minMaxOpacity: 10,
  cycleMs: [400, 10_000],
  thickness: [1, 12],
  flashThickness: [1, 36],
  radius: [0, 24],
  pulseTimeoutMs: [1000, 86_400_000],
  flashCount: [1, 10],
  flashPhaseMs: [50, 2000],
  flashTotalMs: 20_000,
  holdMs: [500, 60_000],
  solidDurationMs: [200, 86_400_000],
  nameChars: 60,
}

/** The built-in profile as the agent lists it. */
export const TERMINAL_STATUS_ENTRY: EffectProfileEntry = {
  profile: {
    id: "builtin:terminal-status",
    name: "Terminal status",
    running: {
      type: "pulse",
      color: "#facc15",
      minOpacity: 18,
      maxOpacity: 100,
      cycleMs: 1400,
      thickness: 4,
      radius: 8,
      easing: "sine",
    },
    succeeded: {
      type: "flash",
      color: "#22c55e",
      count: 5,
      onMs: 120,
      offMs: 120,
      thickness: 6,
      radius: 8,
      restore: { mode: "restore" },
    },
    failed: {
      type: "flash",
      color: "#dc2626",
      count: 5,
      onMs: 120,
      offMs: 120,
      thickness: 6,
      radius: 8,
      restore: { mode: "restore" },
    },
    cancelled: {
      type: "flash",
      color: "#9ca3af",
      count: 2,
      onMs: 120,
      offMs: 120,
      thickness: 6,
      radius: 8,
      restore: { mode: "restore" },
    },
  },
  builtin: true,
  revision: 0,
  useCount: 0,
}

/** One of the user's profiles. */
export function customEntry(
  name: string,
  patch: Partial<EffectProfileEntry> = {},
): EffectProfileEntry {
  return {
    profile: {
      id: `6f9619ff-8b86-4011-b42d-00cf4fc964f${String(name.length % 10)}`,
      name,
      running: TERMINAL_STATUS_ENTRY.profile.running,
      failed: TERMINAL_STATUS_ENTRY.profile.failed,
    },
    builtin: false,
    revision: 3,
    useCount: 0,
    ...patch,
  }
}
