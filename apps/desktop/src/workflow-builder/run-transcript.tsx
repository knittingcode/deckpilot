import { useEffect, useState } from "react"

import { useTranslation } from "@/i18n"
import { api, errorMessage } from "@/lib/api"
import type { TranscriptEntry } from "@/lib/types"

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
 * Previous answers of a paused run. A sensitive answer is never shown: the
 * agent sends it masked, and this view masks anything flagged sensitive
 * even if a value came along.
 */
export function RunTranscript({
  entries,
  problem,
}: {
  entries: TranscriptEntry[] | null
  problem: string | null
}) {
  const { t } = useTranslation()
  if (problem) {
    return (
      <p className="text-xs text-muted-foreground">{t("runs:transcript.problem", { problem })}</p>
    )
  }
  if (!entries) return null
  const done = answered(entries)
  if (done.length === 0) return null
  return (
    <section className="grid gap-1" aria-label={t("runs:transcript.title")}>
      <h4 className="text-[0.6875rem] font-medium text-muted-foreground uppercase">
        {t("runs:transcript.title")}
      </h4>
      <dl className="grid grid-cols-[auto_minmax(0,1fr)] gap-x-3 gap-y-0.5 text-xs">
        {done.map((entry) => (
          <div key={entry.node} className="contents">
            <dt className="text-muted-foreground">{entry.label ?? entry.node}</dt>
            <dd className="break-words">
              {entry.sensitive === true ? (
                <span aria-label={t("runs:transcript.masked")}>{MASK}</span>
              ) : (
                entry.answer
              )}
            </dd>
          </div>
        ))}
      </dl>
    </section>
  )
}
