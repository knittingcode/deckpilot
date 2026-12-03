import { useContext } from "react"

import { i18n } from "@/i18n"
import { AppContext } from "@/lib/app-context"
import { isBackendError } from "@/lib/backend-error"
import type { DynamicOption, Interaction } from "@/lib/types"
import { currentPlatform } from "@/lib/verification"
import { TERMINAL_MODULE } from "@/modules/terminal/model"

// What the interaction forms of paused runs decide, apart from how they look
// (decision-interactions.tsx, pending-tasks.tsx).

/**
 * Whether the running agent has decision workflows (capability
 * `decisionWorkflows`, protocol 26): transcripts, Back and test runs.
 */
export function useDecisionWorkflows(): boolean {
  const agent = useContext(AppContext)?.agent
  return (
    agent?.running === true &&
    (agent.capabilities as readonly string[] | undefined)?.includes("decisionWorkflows") === true
  )
}

/**
 * Whether terminal sessions can be opened here: the Terminal module is on
 * and supported (it is not on Windows until sessions are turned on there).
 */
export function useTerminalSessionsAvailable(): boolean {
  const modules = useContext(AppContext)?.modules ?? []
  const terminal = modules.find((m) => m.id === TERMINAL_MODULE)
  return terminal !== undefined && terminal.supported && terminal.enabled
}

/**
 * Whether the agent says its Terminal module is not supported on this
 * computer (Windows, until sessions are turned on there): Interactive Terminal
 * steps cannot run here. Decided by the module; by the platform only when
 * the module is not listed.
 */
export function terminalUnsupported(modules: readonly { id: string; supported: boolean }[]) {
  const terminal = modules.find((m) => m.id === TERMINAL_MODULE)
  // Not listed (no agent yet, or one without the module): by the platform,
  // as before, since Windows agents refuse sessions while they are off.
  if (terminal === undefined) return currentPlatform() === "windows"
  return !terminal.supported
}

/** Whether `error` is the agent's refusal to go back (`rewindRefused`). */
export function rewindRefused(error: unknown): boolean {
  return isBackendError(error) && error.params?.reason === "rewindRefused"
}

/** More options than this get a search field (IDW-AUDIT D4). */
export const SEARCH_FROM = 16

/** Options whose label, value, description or group contain `query` (any case). */
export function filterOptions(options: DynamicOption[], query: string): DynamicOption[] {
  const needle = query.trim().toLocaleLowerCase()
  if (!needle) return options
  return options.filter((option) =>
    [option.label, option.value, option.description ?? "", option.group ?? ""].some((text) =>
      text.toLocaleLowerCase().includes(needle),
    ),
  )
}

/** Options by group, groups in the order they first appear. */
export function groupOptions(options: DynamicOption[]): [string, DynamicOption[]][] {
  const groups = new Map<string, DynamicOption[]>()
  for (const option of options) {
    const group = option.group ?? ""
    const list = groups.get(group)
    if (list) list.push(option)
    else groups.set(group, [option])
  }
  return [...groups.entries()]
}

/** The modes of a date/time question. */
export type DateTimeMode = "date" | "time" | "dateTime"

/** The input type of a date/time question's mode. */
export const DATE_INPUT: Record<DateTimeMode, "date" | "time" | "datetime-local"> = {
  date: "date",
  time: "time",
  dateTime: "datetime-local",
}

/**
 * Whether `value` has the form of `mode`, as the engine's
 * `DateTimeMode::parses`: `YYYY-MM-DD` (a real date), `HH:MM` (00–23,
 * 00–59), or both joined by `T`.
 */
export function dateTimeFits(mode: DateTimeMode, value: string): boolean {
  if (mode === "date") return validDate(value)
  if (mode === "time") return validTime(value)
  const parts = value.split("T")
  return parts.length === 2 && validDate(parts[0] ?? "") && validTime(parts[1] ?? "")
}

function validDate(text: string): boolean {
  const match = /^(\d{4})-(\d{2})-(\d{2})$/.exec(text)
  if (!match) return false
  const [year, month, day] = [Number(match[1]), Number(match[2]), Number(match[3])]
  if (month < 1 || month > 12 || day < 1) return false
  // Day 0 of the next month is the last day of this one (UTC: no DST).
  return day <= new Date(Date.UTC(year, month, 0)).getUTCDate()
}

function validTime(text: string): boolean {
  const match = /^(\d{2}):(\d{2})$/.exec(text)
  return match !== null && Number(match[1]) <= 23 && Number(match[2]) <= 59
}

/** Characters as the engine counts them (`chars()`: code points). */
function characters(text: string): number {
  // UTF-16 length less one per surrogate pair: code points, as the engine
  // counts (not grapheme clusters).
  return text.length - (text.match(/[\uD800-\uDBFF][\uDC00-\uDFFF]/g)?.length ?? 0)
}

/**
 * Why a typed answer does not fit, in words; `null` when it fits as far as
 * this window can tell (an empty answer that must not be empty also has a
 * problem; forms show it only once something was typed). Only what the engine checks the same way here is
 * checked: text length (trimmed for the minimum), a number's step, the
 * form of a date or time. A text pattern is not: the engine's regular
 * expressions (Rust `regex`, Unicode classes) differ from JavaScript's, so
 * the agent decides and its refusal is shown on the run.
 */
export function answerProblem(
  spec: Extract<Interaction, { type: "question" }>["answer"],
  text: string,
): string | null {
  switch (spec.type) {
    case "text": {
      const min = spec.minLength ?? 0
      if (characters(text.trim()) < min) {
        return min <= 1
          ? i18n.t("runs:question.required")
          : i18n.t("runs:question.minLength", { count: min })
      }
      if (spec.maxLength !== undefined && characters(text) > spec.maxLength) {
        return i18n.t("runs:question.maxLength", { count: spec.maxLength })
      }
      return null
    }
    case "number": {
      const step = (spec as { step?: number }).step
      if (text.trim() === "" || !step || step <= 0) return null
      // `rem_euclid` is 0 exactly when `%` is ±0.
      return Math.trunc(Number(text)) % step === 0 ? null : i18n.t("runs:question.step", { step })
    }
    case "dateTime":
      return text !== "" && !dateTimeFits(spec.mode, text) ? i18n.t("runs:question.dateTime") : null
    default:
      return null
  }
}
