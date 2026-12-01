import { useEffect, useState } from "react"
import { toast } from "sonner"

import { useExecutions } from "@/hooks/use-executions"
import { useSnapshot } from "@/hooks/use-status"
import { useTranslation } from "@/i18n"
import { api, errorMessage } from "@/lib/api"
import { useAppContext } from "@/lib/app-context"
import { ExecutionStore, isActive } from "@/lib/executions"

import { type BuilderProps, WorkflowBuilder } from "./builder"
import { usePendingRuns } from "./pending-tasks"
import { RunDebugger } from "./run-debugger"
import { nodeRuns, runBlockedReason, runNodeInfo, runSummary } from "./run-model"
import { RunHistory, StateIcon } from "./run-panel"
import { useDecisionWorkflows } from "./run-interaction-model"
import { useWorkflowRevisions } from "./run-revision"
import { RunView } from "./run-view"
import { TestRunPanel } from "./test-run-panel"

const NO_EXECUTIONS = new ExecutionStore()
const HISTORY = 20

type Props = Omit<
  BuilderProps,
  "canRun" | "running" | "onRun" | "onCancelRun" | "run" | "workflowPanel"
>

/** The current time, ticking while `active`. */
function useNow(active: boolean) {
  const [now, setNow] = useState(() => Date.now())
  useEffect(() => {
    if (!active) return
    const timer = setInterval(() => {
      setNow(Date.now())
    }, 500)
    return () => {
      clearInterval(timer)
    }
  }, [active])
  return now
}

/**
 * The builder with running the workflow in the agent, the run shown on the
 * canvas and the run history. Runs come from the agent, so a run started from
 * the deck or before the window opened shows the same way.
 */
export function WorkflowRun(props: Props) {
  const { t } = useTranslation()
  const { agent, profiles } = useAppContext()
  const executions = useExecutions()
  const all = useSnapshot(executions ?? NO_EXECUTIONS)
  const workflowId = props.initial.id
  const runs = ExecutionStore.ofProfile(all, props.profileId)
    .filter((r) => r.workflow === workflowId)
    .slice(0, HISTORY)
  const latest = runs[0]
  // A paused run is not over either: it can be cancelled, and its time runs.
  const running = latest !== undefined && isActive(latest.state)
  const [starting, setStarting] = useState(false)
  // `undefined`: follow the newest run; `null`: show none.
  const [chosen, setChosen] = useState<string | null | undefined>(undefined)
  const shownId = chosen === undefined ? (latest?.id ?? null) : chosen
  const shown = runs.find((r) => r.id === shownId)
  const now = useNow(running)
  const connection = agent?.running ? (agent.status?.startedAt ?? 0) : null
  const [historyProblem, setHistoryProblem] = useState<string | null>(null)

  // The history of this workflow, also after the agent reconnects.
  useEffect(() => {
    if (props.isNew || !executions || connection === null) return
    let current = true
    api.listExecutions(workflowId, HISTORY).then(
      (list) => {
        if (!current) return
        setHistoryProblem(null)
        executions.merge(list)
      },
      (e: unknown) => {
        if (current) setHistoryProblem(errorMessage(e))
      },
    )
    return () => {
      current = false
    }
  }, [executions, workflowId, props.isNew, connection])

  // Node reports of a finished run that was only listed.
  const missing = shown && shown.state !== "running" && shown.nodes.length === 0 ? shown.id : null
  useEffect(() => {
    if (!missing || !executions) return
    api.getExecution(missing).then(
      (record) => {
        executions.load(record)
      },
      () => undefined,
    )
  }, [missing, executions])

  const lookup = {
    actions: props.view.profile.actions,
    types: props.types,
    workflows: props.view.profile.workflows,
    projects: props.view.profile.projects,
  }
  const info = runNodeInfo(props.graph, lookup)
  const title = (node: string) => info(node).title
  const sensitive = (node: string, key: string) =>
    info(node).declared?.some((o) => o.key === key && o.sensitive === true) === true
  // Decision workflows (protocol 26): the paused run answerable here, the
  // revision a run runs on, and test runs.
  const decisions = useDecisionWorkflows()
  const pending = usePendingRuns()
  // Read again when the stored workflow changes: a save publishes a new head.
  const revisions = useWorkflowRevisions(
    props.profileId,
    workflowId,
    decisions && !props.isNew,
    props.initial,
  )
  const headRevision = revisions?.head
  const latestTest = runs.find((r) => r.test === true || r.trigger === "test")

  const cancel = (id: string) => {
    api
      .cancelExecution(id)
      .catch((e: unknown) =>
        toast.error(t("workflows:run.toast.cancelFailed"), { description: errorMessage(e) }),
      )
  }
  const runBlocked = runBlockedReason({
    isNew: props.isNew,
    dirty: false, // the builder knows about unsaved changes
    agentRunning: Boolean(agent?.running),
    activeProfileId: profiles.activeProfileId,
    profileId: props.profileId,
    profileName: props.view.profile.name,
  })
  const canRun = runBlocked === null && !starting

  return (
    <WorkflowBuilder
      {...props}
      toolbar={
        <>
          {props.toolbar}
          {shown && (
            <span
              className="flex min-w-0 items-center gap-1.5 truncate text-xs text-muted-foreground"
              aria-live="polite"
            >
              <StateIcon state={shown.state} className="size-3.5 shrink-0" />
              {runSummary(shown, now)}
            </span>
          )}
        </>
      }
      run={nodeRuns(shown, props.graph)}
      workflowPanel={
        props.isNew ? undefined : (
          <>
            <RunHistory
              runs={runs}
              shown={shownId}
              now={now}
              problem={historyProblem}
              onShow={setChosen}
              onCancel={cancel}
              projectKey={(id) =>
                props.view.profile.projects.find((p) => p.id === id)?.key ??
                t("workflows:run.project.none")
              }
              onClear={() => {
                api
                  .clearExecutionHistory(workflowId)
                  .then(() => {
                    executions?.forget((r) => r.workflow === workflowId)
                    setChosen(undefined)
                  })
                  .catch((e: unknown) =>
                    toast.error(t("workflows:run.toast.clearFailed"), {
                      description: errorMessage(e),
                    }),
                  )
              }}
            />
            {shown && (
              <RunView
                run={shown}
                pending={pending.runs.find((r) => r.execution === shown.id)}
                title={title}
                currentRevision={headRevision}
                reload={pending.reload}
              />
            )}
            {shown && <RunDebugger key={shown.id} run={shown} now={now} info={info} />}
            {decisions && (
              <TestRunPanel
                profileId={props.profileId}
                workflow={props.initial}
                graph={props.graph}
                lookup={lookup}
                revisions={revisions}
                blocked={runBlocked}
                run={latestTest}
                title={title}
                sensitive={sensitive}
                onStarted={(execution) => {
                  executions?.apply({ type: "executionStarted", execution })
                  setChosen(execution.id)
                }}
              />
            )}
          </>
        )
      }
      canRun={canRun}
      runBlocked={runBlocked}
      running={running || starting}
      onRun={() => {
        setStarting(true)
        setChosen(undefined)
        api
          .startWorkflow(props.profileId, workflowId)
          .then((execution) => executions?.apply({ type: "executionStarted", execution }))
          .catch((e: unknown) =>
            toast.error(t("workflows:run.toast.startFailed", { workflow: props.initial.name }), {
              description: errorMessage(e),
            }),
          )
          .finally(() => {
            setStarting(false)
          })
      }}
      onCancelRun={
        latest && running
          ? () => {
              cancel(latest.id)
            }
          : undefined
      }
    />
  )
}
