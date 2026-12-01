import { useEffect, useState } from "react"

import { i18n } from "@/i18n"
import { api, errorMessage } from "@/lib/api"
import type { PendingRun, TranscriptEntry } from "@/lib/types"

/** How the agent masks a sensitive answer (`deckpilot_ipc::workflows`). */
export const MASK = "••••"

/**
 * The transcript of a run (protocol 26, `getRunTranscript`): what it asked
 * and the answers given, sensitive ones masked by the agent. Read again
 * whenever `version` changes (the run was answered, went back, …). `null`
 * while loading or when `enabled` is false.
 */
export function useTranscript(
  execution: string,
  version: number,
  enabled: boolean,
): { entries: TranscriptEntry[] | null; problem: string | null } {
  const [state, setState] = useState<{
    entries: TranscriptEntry[] | null
    problem: string | null
  }>({ entries: null, problem: null })
  useEffect(() => {
    if (!enabled) return
    let current = true
    api.getRunTranscript(execution).then(
      (entries) => {
        if (current) setState({ entries, problem: null })
      },
      (e: unknown) => {
        if (current) setState({ entries: null, problem: errorMessage(e) })
      },
    )
    return () => {
      current = false
    }
  }, [execution, version, enabled])
  return enabled ? state : { entries: null, problem: null }
}

/** The questions a run answered so far (not those it waits at). */
export function answered(entries: TranscriptEntry[]): TranscriptEntry[] {
  return entries.filter((e) => e.answer !== undefined)
}

/**
 * Whether Back can be offered on a paused run and where it leads
 * (decision 11: Back only when nothing since the previous question opened
 * or changed anything). The agent says (`PendingRun.back`): `to` the
 * question Back returns to, `blockedBy` the step that prevents it, absent
 * when there is no earlier question. Should `rewindInteraction` still
 * refuse (`rewindRefused`, the run changed meanwhile), Back is disabled
 * with the agent's reason.
 */
export type BackState =
  { type: "available"; to: string; label: string } | { type: "unavailable"; reason: string }

export function backState(
  run: Pick<PendingRun, "back">,
  transcript: TranscriptEntry[] | null,
  refused: string | null,
): BackState {
  const name = (node: string) => transcript?.find((e) => e.node === node)?.label ?? node
  if (refused) {
    return { type: "unavailable", reason: i18n.t("runs:back.refused", { reason: refused }) }
  }
  if (run.back?.blockedBy) {
    return {
      type: "unavailable",
      reason: i18n.t("runs:back.blocked", { step: name(run.back.blockedBy) }),
    }
  }
  if (run.back?.to) return { type: "available", to: run.back.to, label: name(run.back.to) }
  return { type: "unavailable", reason: i18n.t("runs:back.none") }
}

/**
 * Which revision a run runs, against the workflow's current one: `null`
 * when the agent did not say (older agent, run from before revisions).
 */
export function revisionText(
  revision: number | undefined,
  current: number | undefined,
  definitionChanged: boolean,
): string | null {
  if (revision === undefined) return null
  if (current !== undefined && current !== revision) {
    return i18n.t("runs:revision.older", { revision, current })
  }
  if (current === undefined && definitionChanged) {
    return i18n.t("runs:revision.changed", { revision })
  }
  return i18n.t("runs:revision.same", { revision })
}

/** The step a paused run waits at, by its label (or node id). */
export function currentStep(run: Pick<PendingRun, "interactions">): string | null {
  const first = run.interactions[0]
  return first ? (first.label ?? first.node) : null
}
