// A workflow's revisions (protocol 26, docs/workflow-graphs.md "Revisions"):
// every Save publishes a new revision that new runs start on; runs keep the
// revision they started with. Published revisions never change: restoring
// one publishes a copy of it as the next revision, so history is never
// rewritten. A draft is kept apart until it is published or discarded.

import { FileClock, History, RotateCcw, Trash2, Upload } from "lucide-react"
import { useCallback, useEffect, useState } from "react"
import { toast } from "sonner"

import { ConfirmDialog } from "@/components/dialogs"
import { InlineStatus } from "@/components/settings-layout"
import { Button } from "@/components/ui/button"
import { useTranslation } from "@/i18n"
import { formatDateTime } from "@/i18n/format"
import { currentLanguage } from "@/i18n"
import { api, errorMessage } from "@/lib/api"
import type { Workflow, WorkflowRevision } from "@/lib/types"

import { headRevision, runsOnOlderRevisions } from "./decision-model"

export function RevisionsPanel({
  profileId,
  workflowId,
  /** Changes when the workflow was saved: the list is read again. */
  version,
  onOpen,
  onPublished,
}: {
  profileId: string
  workflowId: string
  version: string
  /** Opens a revision (the draft, or a published one to look at) in the editor. */
  onOpen: (workflow: Workflow, revision: number, draft: boolean) => void
  /** A draft was published or a revision restored: the workflow changed. */
  onPublished: () => void
}) {
  const { t } = useTranslation()
  const [revisions, setRevisions] = useState<WorkflowRevision[] | null>(null)
  const [error, setError] = useState<string | null>(null)
  const load = useCallback(() => {
    api.listWorkflowRevisions(profileId, workflowId).then(
      (list) => {
        setRevisions(list)
        setError(null)
      },
      (e: unknown) => {
        setError(errorMessage(e))
      },
    )
  }, [profileId, workflowId])
  useEffect(() => {
    load()
  }, [load, version])

  const open = (revision: number, draft: boolean) => {
    api.getWorkflowRevision(profileId, workflowId, revision).then(
      (detail) => {
        onOpen(detail.workflow, revision, draft)
      },
      (e: unknown) =>
        toast.error(t("workflows:revisions.openFailed"), { description: errorMessage(e) }),
    )
  }
  const date = (ms: number) => formatDateTime(currentLanguage(), ms)

  const older = revisions ? runsOnOlderRevisions(revisions) : 0
  return (
    <section className="grid gap-2 border-t px-4 py-3" aria-label={t("workflows:revisions.title")}>
      <h3 className="text-xs font-medium text-muted-foreground uppercase">
        {t("workflows:revisions.title")}
      </h3>
      <p className="text-xs text-muted-foreground">{t("workflows:revisions.description")}</p>
      {error && (
        <p className="text-xs text-destructive" role="alert">
          {t("workflows:revisions.loadFailed", { reason: error })}
        </p>
      )}
      {older > 0 && (
        <p className="text-xs text-amber-700 dark:text-amber-400" role="status">
          {t("workflows:revisions.olderRuns", { count: older })}
        </p>
      )}
      {revisions && (
        <ol className="grid gap-1.5" aria-label={t("workflows:revisions.list")}>
          {revisions.map((r) => {
            const head = r.state === "published" && r.revision === headRevision(revisions)?.revision
            const draft = r.state === "draft"
            return (
              <li
                key={`${r.state}-${String(r.revision)}`}
                className="grid gap-1 rounded-md border p-2"
                aria-label={
                  draft
                    ? t("workflows:revisions.draftItem", { revision: r.revision })
                    : t("workflows:revisions.item", { revision: r.revision })
                }
              >
                <div className="flex flex-wrap items-center gap-2">
                  {draft ? (
                    <FileClock className="size-3.5 text-muted-foreground" aria-hidden />
                  ) : (
                    <History className="size-3.5 text-muted-foreground" aria-hidden />
                  )}
                  <span className="text-xs font-medium">
                    {draft
                      ? t("workflows:revisions.draft")
                      : t("workflows:revisions.revision", { revision: r.revision })}
                  </span>
                  {head && (
                    <InlineStatus tone="positive">{t("workflows:revisions.head")}</InlineStatus>
                  )}
                  {(r.pausedRuns ?? 0) > 0 && (
                    <InlineStatus tone={head ? "neutral" : "warning"}>
                      {t("workflows:revisions.activeRuns", { count: r.pausedRuns ?? 0 })}
                    </InlineStatus>
                  )}
                </div>
                <p className="text-xs text-muted-foreground">
                  {draft
                    ? t("workflows:revisions.savedAt", { date: date(r.createdAt) })
                    : t("workflows:revisions.publishedAt", {
                        date: date(r.publishedAt ?? r.createdAt),
                      })}
                  {r.note ? ` · ${r.note}` : ""}
                </p>
                <div className="flex flex-wrap gap-1">
                  {draft ? (
                    <>
                      <Button
                        variant="outline"
                        size="sm"
                        onClick={() => {
                          open(r.revision, true)
                        }}
                      >
                        {t("workflows:revisions.editDraft")}
                      </Button>
                      <Button
                        variant="outline"
                        size="sm"
                        onClick={() => {
                          api.publishWorkflowDraft(profileId, workflowId).then(
                            (list) => {
                              toast.success(
                                t("workflows:revisions.published", {
                                  revision: headRevision(list)?.revision ?? 0,
                                }),
                              )
                              onPublished()
                              setRevisions(list)
                            },
                            (e: unknown) =>
                              toast.error(t("workflows:revisions.publishFailed"), {
                                description: errorMessage(e),
                              }),
                          )
                        }}
                      >
                        <Upload /> {t("workflows:revisions.publish")}
                      </Button>
                      <ConfirmDialog
                        trigger={
                          <Button variant="ghost" size="sm">
                            <Trash2 /> {t("workflows:revisions.discard")}
                          </Button>
                        }
                        title={t("workflows:revisions.discardTitle")}
                        description={t("workflows:revisions.discardDescription")}
                        onConfirm={async () => {
                          setRevisions(await api.discardWorkflowDraft(profileId, workflowId))
                          toast.success(t("workflows:revisions.discarded"))
                        }}
                        describeError={(e) => errorMessage(e)}
                      />
                    </>
                  ) : (
                    <>
                      {!head && (
                        <Button
                          variant="ghost"
                          size="sm"
                          onClick={() => {
                            open(r.revision, false)
                          }}
                        >
                          {t("workflows:revisions.view")}
                        </Button>
                      )}
                      {!head && (
                        <ConfirmDialog
                          trigger={
                            <Button variant="ghost" size="sm">
                              <RotateCcw /> {t("workflows:revisions.restore")}
                            </Button>
                          }
                          destructive={false}
                          title={t("workflows:revisions.restoreTitle", { revision: r.revision })}
                          description={t("workflows:revisions.restoreDescription", {
                            revision: r.revision,
                          })}
                          confirmLabel={t("workflows:revisions.restore")}
                          onConfirm={async () => {
                            const restored = await api.restoreWorkflowRevision(
                              profileId,
                              workflowId,
                              r.revision,
                            )
                            toast.success(
                              t("workflows:revisions.restored", {
                                revision: r.revision,
                                next: headRevision(restored)?.revision ?? 0,
                              }),
                            )
                            onPublished()
                            setRevisions(restored)
                          }}
                          describeError={(e) => errorMessage(e)}
                        />
                      )}
                    </>
                  )}
                </div>
              </li>
            )
          })}
        </ol>
      )}
    </section>
  )
}
