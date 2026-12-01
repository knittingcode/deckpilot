import { invoke } from "@tauri-apps/api/core"
import { useEffect, useState } from "react"

/**
 * The workflow's current (head) revision (protocol 26), for "runs on
 * revision N; current is M". Read with the revisions command of the
 * workflow editor (`list_workflow_revisions`, the same as
 * `api.listWorkflowRevisions`) whenever `version` changes; `undefined`
 * without decision workflows or when the agent cannot say.
 */
export function useHeadRevision(
  profileId: string,
  workflowId: string,
  enabled: boolean,
  version: unknown,
): number | undefined {
  const [head, setHead] = useState<{ key: string; head: number } | null>(null)
  const key = `${profileId}/${workflowId}`
  useEffect(() => {
    if (!enabled) return
    let current = true
    invoke<{ head?: number }>("list_workflow_revisions", { profileId, workflowId }).then(
      (revisions) => {
        if (current && typeof revisions.head === "number") setHead({ key, head: revisions.head })
      },
      () => undefined,
    )
    return () => {
      current = false
    }
  }, [enabled, profileId, workflowId, key, version])
  return enabled && head?.key === key ? head.head : undefined
}
