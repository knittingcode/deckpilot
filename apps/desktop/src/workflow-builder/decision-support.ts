import { useContext, useEffect, useState } from "react"

import { api } from "@/lib/api"
import { AppContext } from "@/lib/app-context"
import type { EventSource } from "@/lib/types"

/**
 * Whether the agent runs decision workflows (protocol 26, capability
 * `decisionWorkflows`): graph format 2 nodes, revisions, enable/disable
 * and workflow files. Without it the editor offers none of them and keeps
 * (shows) what a workflow already has.
 */
export function useDecisionWorkflows(): boolean {
  // Without the app around it (the editor rendered on its own), no agent.
  const agent = useContext(AppContext)?.agent
  return agent?.running === true && agent.capabilities?.includes("decisionWorkflows") === true
}

/**
 * The event sources the agent reports (`listEventSources`), or none: an
 * agent of an older protocol answers nothing, and the editor says so
 * instead of offering a source nothing emits.
 */
export function useEventSources(): EventSource[] | null {
  const [sources, setSources] = useState<EventSource[] | null>(null)
  useEffect(() => {
    let current = true
    api.listEventSources().then(
      (list) => {
        if (current) setSources(Array.isArray(list) ? list : [])
      },
      () => {
        if (current) setSources([])
      },
    )
    return () => {
      current = false
    }
  }, [])
  return sources
}
