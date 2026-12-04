// Words for key effects: kinds, parameters and why a value is refused.

import { type TranslationKey, i18n } from "@/i18n"
import type { EffectKind, EffectLimits } from "@/lib/types"

import type { SpecProblem } from "./model"

export const KIND_LABELS = {
  pulse: "settings:keyEffects.kinds.pulse",
  flash: "settings:keyEffects.kinds.flash",
  solid: "settings:keyEffects.kinds.solid",
} as const satisfies Record<EffectKind, TranslationKey>

export const PARAM_LABELS = {
  minOpacity: "settings:keyEffects.params.minOpacity",
  maxOpacity: "settings:keyEffects.params.maxOpacity",
  cycleMs: "settings:keyEffects.params.cycleMs",
  thickness: "settings:keyEffects.params.thickness",
  radius: "settings:keyEffects.params.radius",
  timeoutMs: "settings:keyEffects.params.timeoutMs",
  count: "settings:keyEffects.params.count",
  onMs: "settings:keyEffects.params.onMs",
  offMs: "settings:keyEffects.params.offMs",
  holdMs: "settings:keyEffects.params.holdMs",
  durationMs: "settings:keyEffects.params.durationMs",
} as const satisfies Record<string, TranslationKey>

export type Param = keyof typeof PARAM_LABELS

/** A problem in words. */
export function problemText(problem: SpecProblem, limits: EffectLimits): string {
  const t = i18n.t
  if ("parameter" in problem) {
    const parameter =
      problem.parameter in PARAM_LABELS
        ? t(PARAM_LABELS[problem.parameter as Param])
        : problem.parameter
    return t("settings:keyEffects.problems.range", {
      parameter,
      min: problem.min,
      max: problem.max,
    })
  }
  switch (problem.problem) {
    case "opacityOrder":
      return t("settings:keyEffects.problems.opacityOrder")
    case "flashTooLong":
      return t("settings:keyEffects.problems.flashTooLong", { max: limits.flashTotalMs })
    case "mustEnd":
      return t("settings:keyEffects.problems.mustEnd")
    case "color":
      return t("settings:keyEffects.problems.color")
  }
}
