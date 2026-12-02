import { useContext } from "react"

import { AppContext } from "@/lib/app-context"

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
