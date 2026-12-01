import { invoke } from "@tauri-apps/api/core"
import { useEffect, useState } from "react"

import { type RevisionEntry, type RevisionsInfo, revisionsSummary } from "./test-run-model"

/**
 * The workflow's head revision and whether it has a draft (protocol 26),
 * for "runs on revision N; current is M" and test runs. Read with the
 * workflow editor's revisions command (`list_workflow_revisions`, the same
 * as `api.listWorkflowRevisions`), which answers every revision with the
 * head flagged, whenever `version` changes (a save publishes a revision).
 * `null` without decision workflows, until read, or when it cannot be read.
 */
export function useWorkflowRevisions(
  profileId: string,
  workflowId: string,
  enabled: boolean,
  version: unknown,
): RevisionsInfo | null {
  const [read, setRead] = useState<{ key: string; info: RevisionsInfo } | null>(null)
  const key = `${profileId}/${workflowId}`
  useEffect(() => {
    if (!enabled) return
    let current = true
    invoke<RevisionEntry[]>("list_workflow_revisions", { profileId, workflowId }).then(
      (revisions) => {
        if (current && Array.isArray(revisions)) {
          setRead({ key, info: revisionsSummary(revisions) })
        }
      },
      () => undefined,
    )
    return () => {
      current = false
    }
  }, [enabled, profileId, workflowId, key, version])
  return enabled && read?.key === key ? read.info : null
}
