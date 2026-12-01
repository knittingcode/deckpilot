import { FlaskConical, Loader2 } from "lucide-react"

import { useTranslation } from "@/i18n"
import { EXECUTION_STATE_LABEL, type LiveExecution } from "@/lib/executions"
import type { PendingRun } from "@/lib/types"

import { revisionText } from "./paused-run-model"
import { PendingRunCard } from "./pending-tasks"
import { StateIcon } from "./run-panel"

/**
 * The shown run of the open workflow (docs/workflow-graphs.md "Watching
 * runs"): its name, where it is and how far (steps done of all), what is
 * running now (a Run Command node's status, never its output), the paused
 * run answerable in place (with its previous answers, Back and Cancel), and
 * when it is over its result, business state and revision.
 */
export function RunView({
  run,
  pending,
  title,
  currentRevision,
  reload,
}: {
  run: LiveExecution
  /** The paused run as Pending tasks know it, when `run` waits. */
  pending: PendingRun | undefined
  /** A node's title in the open workflow. */
  title: (node: string) => string
  currentRevision?: number
  reload: () => void
}) {
  const { t } = useTranslation()
  return (
    <section className="grid gap-2 border-t px-4 py-3" aria-label={t("runs:view.title")}>
      <h3 className="flex items-center gap-1.5 text-xs font-medium text-muted-foreground uppercase">
        {t("runs:view.title")}
        {run.test === true && (
          <span className="inline-flex items-center gap-1 rounded border px-1.5 py-0.5 text-[0.6875rem] font-normal normal-case">
            <FlaskConical className="size-3" aria-hidden />
            {t("runs:testBadge")}
          </span>
        )}
      </h3>
      {run.state === "waiting" ? (
        pending ? (
          <PendingRunCard
            run={pending}
            reload={reload}
            progress={{ completed: run.completedNodes, total: run.totalNodes }}
            currentRevision={currentRevision}
          />
        ) : (
          <p className="text-xs text-muted-foreground" role="status">
            {t("runs:view.waitingElsewhere")}
          </p>
        )
      ) : run.state === "running" ? (
        <RunningNow run={run} title={title} currentRevision={currentRevision} />
      ) : (
        <RunResult run={run} currentRevision={currentRevision} />
      )}
    </section>
  )
}

function RunningNow({
  run,
  title,
  currentRevision,
}: {
  run: LiveExecution
  title: (node: string) => string
  currentRevision?: number
}) {
  const { t } = useTranslation()
  const revision = revisionText(run.revision, currentRevision, false)
  return (
    <div className="grid gap-1 text-xs">
      <p className="font-medium">{run.workflowName}</p>
      {run.totalNodes > 0 && (
        <p>{t("runs:view.progress", { completed: run.completedNodes, count: run.totalNodes })}</p>
      )}
      {(run.runningNodes ?? []).length > 0 && (
        <ul className="grid gap-0.5" aria-label={t("runs:view.runningNow")}>
          {(run.runningNodes ?? []).map((node) => {
            const message = run.progress?.[node]?.message
            return (
              <li key={node} className="flex items-center gap-1.5">
                <Loader2 className="size-3.5 animate-spin text-primary" aria-hidden />
                {t("runs:view.running", { step: title(node) })}
                {message ? <span className="text-muted-foreground"> · {message}</span> : null}
              </li>
            )
          })}
        </ul>
      )}
      {run.businessState && <p>{t("runs:view.businessState", { state: run.businessState })}</p>}
      {revision && <p className="text-muted-foreground">{revision}</p>}
    </div>
  )
}

/** How a finished run ended: state, message, business state and revision. */
export function RunResult({
  run,
  currentRevision,
}: {
  run: LiveExecution
  currentRevision?: number
}) {
  const { t } = useTranslation()
  const revision = revisionText(run.revision, currentRevision, false)
  return (
    <div className="grid gap-1 text-xs" aria-label={t("runs:view.result")}>
      <p className="flex items-center gap-1.5 font-medium">
        <StateIcon state={run.state} className="size-3.5" />
        {t("runs:view.ended", {
          workflow: run.workflowName,
          state: t(EXECUTION_STATE_LABEL[run.state]),
        })}
      </p>
      {run.message && <p className="break-words text-muted-foreground">{run.message}</p>}
      {run.businessState && <p>{t("runs:view.businessState", { state: run.businessState })}</p>}
      {revision && <p className="text-muted-foreground">{revision}</p>}
    </div>
  )
}
