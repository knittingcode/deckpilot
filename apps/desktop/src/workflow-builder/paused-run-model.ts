import { i18n } from "@/i18n"
import type { PendingRun, TranscriptEntry } from "@/lib/types"

import { answered } from "./run-transcript"

/**
 * Whether Back can be offered on a paused run and where it leads
 * (decision 11: Back only when nothing since the previous question opened
 * or changed anything). The agent decides (`rewindInteraction` refuses with
 * `rewindRefused` otherwise): when it says (`PendingRun.back`) that is
 * used; without it, the newest answered question of the transcript is
 * offered and a refusal disables Back with the agent's reason.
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
  const previous = transcript ? answered(transcript).at(-1) : undefined
  if (!previous) return { type: "unavailable", reason: i18n.t("runs:back.none") }
  return { type: "available", to: previous.node, label: previous.label ?? previous.node }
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
