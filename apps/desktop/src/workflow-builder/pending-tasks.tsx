import { listen } from "@tauri-apps/api/event"
import { AlarmClock, FlaskConical, Hourglass, Inbox, Undo2 } from "lucide-react"
import { useCallback, useContext, useEffect, useState } from "react"

import { Button } from "@/components/ui/button"
import { Checkbox } from "@/components/ui/checkbox"
import { Input } from "@/components/ui/input"
import { Label } from "@/components/ui/label"
import {
  Sheet,
  SheetContent,
  SheetDescription,
  SheetHeader,
  SheetTitle,
} from "@/components/ui/sheet"
import { Textarea } from "@/components/ui/textarea"
import { useTitlebar } from "@/hooks/use-titlebar"
import { currentLanguage, useTranslation } from "@/i18n"
import { formatDateTime } from "@/i18n/format"
import { api, errorMessage } from "@/lib/api"
import { AppContext, useAppContext } from "@/lib/app-context"
import { LITERAL_TEXT } from "@/lib/literal-text"
import type { Interaction, InteractionAnswer, PendingItem, PendingRun } from "@/lib/types"

import {
  ConfirmActionPrompt,
  ConsentPrompt,
  DateTimeField,
  DynamicChoiceAnswer,
  EventWait,
  FailurePrompt,
  InterruptedPrompt,
  TerminalSessionPrompt,
  WaitForUserPrompt,
} from "./decision-interactions"
import { answered, backState, currentStep, revisionText, useTranscript } from "./paused-run-model"
import { answerProblem, rewindRefused, useDecisionWorkflows } from "./run-interaction-model"
import { OpenTerminalButton } from "./run-terminal"
import { RunTranscript } from "./run-transcript"

/** Backend event: the paused workflow runs changed (protocol 24); ids only. */
export const PENDING_EVENT = "agent-pending-interactions"

/**
 * Whether the running agent can pause workflow runs (capability
 * `interactiveWorkflows`, protocol 24): Pending tasks and the Question,
 * Checklist and Wait nodes are offered only then.
 */
export function useInteractiveWorkflows(): boolean {
  // Without the app around it (the editor rendered on its own), no agent.
  const agent = useContext(AppContext)?.agent
  return agent?.running === true && agent.capabilities?.includes("interactiveWorkflows") === true
}

/**
 * Paused workflow runs (protocol 24, docs/workflow-graphs.md "Interactive
 * nodes"): runs that wait at a question, checklist or wait. They belong to
 * the agent and survive closing this window and restarting the agent; the
 * list is read again on every `agent-pending-interactions` event and when
 * the agent (re)connects. `supported` is false without an agent of
 * protocol 24: nothing is shown then.
 */
export function usePendingRuns(): {
  supported: boolean
  runs: PendingRun[]
  reload: () => void
} {
  const { agent } = useAppContext()
  const running = agent?.running === true ? agent : null
  const supported = running?.capabilities?.includes("interactiveWorkflows") === true
  // Changes when the agent connects or restarts.
  const connection = supported ? (running.status?.startedAt ?? 0) : null
  const profile = agent?.status?.activeProfile?.id ?? null
  const [runs, setRuns] = useState<PendingRun[]>([])
  const [generation, setGeneration] = useState(0)
  const reload = useCallback(() => {
    setGeneration((g) => g + 1)
  }, [])
  useEffect(() => {
    // Without support the hook answers no runs (below); nothing is read.
    if (connection === null) return
    let current = true
    api.listPendingInteractions().then(
      (list) => {
        if (current) setRuns(list)
      },
      () => undefined,
    )
    return () => {
      current = false
    }
  }, [connection, profile, generation])
  useEffect(() => {
    if (connection === null) return
    const stop = listen(PENDING_EVENT, () => {
      reload()
    })
    return () => {
      void stop.then((unlisten) => {
        unlisten()
      })
    }
  }, [connection, reload])
  return { supported, runs: supported ? runs : [], reload }
}

/** The Pending tasks panel, opened from the Workflows page. */
export function PendingTasksSheet({
  open,
  onOpenChange,
  runs,
  reload,
}: {
  open: boolean
  onOpenChange: (open: boolean) => void
  runs: PendingRun[]
  reload: () => void
}) {
  const { t } = useTranslation()
  return (
    <Sheet open={open} onOpenChange={onOpenChange}>
      <SheetContent className="relative w-full overflow-y-auto sm:max-w-md">
        <SheetHeader>
          <SheetTitle>{t("workflows:pending.title")}</SheetTitle>
          <SheetDescription>{t("workflows:pending.description")}</SheetDescription>
        </SheetHeader>
        <div className="px-4 pb-4">
          <PendingTasks runs={runs} reload={reload} />
        </div>
      </SheetContent>
    </Sheet>
  )
}

/** Every paused run with what it waits for, answerable in place. */
export function PendingTasks({
  runs,
  reload,
  currentRevision,
}: {
  runs: PendingRun[]
  reload: () => void
  /** The workflow's current (head) revision, when known. */
  currentRevision?: (workflow: string) => number | undefined
}) {
  const { t } = useTranslation()
  if (runs.length === 0) {
    return <p className="text-sm text-muted-foreground">{t("workflows:pending.empty")}</p>
  }
  return (
    <ul className="grid gap-4" aria-label={t("workflows:pending.title")}>
      {runs.map((run) => (
        <li key={run.execution}>
          <PendingRunCard
            run={run}
            reload={reload}
            currentRevision={currentRevision?.(run.workflow)}
          />
        </li>
      ))}
    </ul>
  )
}

/**
 * One paused run: what it is (workflow, revision, test, business state),
 * where it waits, its previous answers, what it waits for (answerable in
 * place), Back where the engine allows it, and Cancel.
 */
export function PendingRunCard({
  run,
  reload,
  progress,
  currentRevision,
}: {
  run: PendingRun
  reload: () => void
  /** Nodes done of all, when the run's summary is known (the run view). */
  progress?: { completed: number; total: number }
  currentRevision?: number
}) {
  const { t } = useTranslation()
  const decisions = useDecisionWorkflows()
  const [error, setError] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)
  // The agent's reason why Back was refused, for this state of the run.
  const [refused, setRefused] = useState<{ at: number; reason: string } | null>(null)
  const transcript = useTranscript(run.execution, run.updatedAt, decisions)
  /** Sends a request; the agent's refusal is shown on the card. */
  const send = (request: () => Promise<unknown>, onRefused?: (e: unknown) => boolean) => {
    setBusy(true)
    setError(null)
    request()
      .then(
        () => {
          reload()
        },
        (e: unknown) => {
          if (!onRefused?.(e)) setError(errorMessage(e))
          reload()
        },
      )
      .finally(() => {
        setBusy(false)
      })
  }
  const back = decisions
    ? backState(
        run,
        transcript.entries,
        refused && refused.at === run.updatedAt ? refused.reason : null,
      )
    : null
  const revision = revisionText(run.revision, currentRevision, run.definitionChanged === true)
  const step = currentStep(run)
  // Sessions the run started, but not the one an Interactive Terminal card
  // already opens.
  const waitingSessions = new Set(
    run.interactions.flatMap((i) => (i.type === "terminalSession" ? [i.session] : [])),
  )
  const otherSessions = [
    ...new Set([
      ...(run.terminalSessions ?? []),
      ...(run.terminalSessionId !== undefined ? [run.terminalSessionId] : []),
    ]),
  ].filter((s) => !waitingSessions.has(s))
  const answeredCount = transcript.entries ? answered(transcript.entries).length : null
  return (
    <article
      className="grid gap-3 rounded-lg border bg-card p-3 text-card-foreground"
      aria-label={run.workflowName}
    >
      <header className="grid gap-0.5">
        <h3 className="flex flex-wrap items-center gap-1.5 text-sm font-semibold">
          {run.workflowName}
          {run.test === true && (
            <span className="inline-flex items-center gap-1 rounded border px-1.5 py-0.5 text-[0.6875rem] font-normal text-muted-foreground">
              <FlaskConical className="size-3" aria-hidden />
              {t("runs:testBadge")}
            </span>
          )}
        </h3>
        <p className="text-xs text-muted-foreground">
          {t("workflows:pending.started", {
            time: formatDateTime(currentLanguage(), run.startedAt),
          })}
        </p>
        {step && (
          <p className="text-xs">
            {t("runs:view.currentStep", { step })}
            {progress && progress.total > 0
              ? ` · ${t("runs:view.progress", { completed: progress.completed, count: progress.total })}`
              : answeredCount !== null
                ? ` · ${t("runs:view.step", { step: answeredCount + 1 })}`
                : ""}
          </p>
        )}
        {run.businessState && (
          <p className="text-xs">{t("runs:view.businessState", { state: run.businessState })}</p>
        )}
        {revision && <p className="text-xs text-muted-foreground">{revision}</p>}
        {run.workflowDeleted ? (
          <p className="text-xs text-amber-700 dark:text-amber-400">
            {t("workflows:pending.workflowDeleted")}
          </p>
        ) : (
          run.definitionChanged &&
          run.revision === undefined && (
            <p className="text-xs text-amber-700 dark:text-amber-400">
              {t("workflows:pending.definitionChanged")}
            </p>
          )
        )}
        {run.unsupported === true && (
          <p className="text-xs text-amber-700 dark:text-amber-400">{t("runs:view.unsupported")}</p>
        )}
      </header>
      <RunTranscript entries={transcript.entries} problem={transcript.problem} />
      {run.interactions.map((interaction) => (
        <InteractionForm
          key={interaction.node}
          interaction={interaction}
          busy={busy}
          onAnswer={(answer) => {
            send(() => api.answerInteraction(run.execution, interaction.node, answer))
          }}
          onTick={(item, checked) => {
            send(() => api.setChecklistItem(run.execution, interaction.node, item, checked))
          }}
        />
      ))}
      {error && (
        <p role="alert" className="text-xs text-destructive">
          {error}
        </p>
      )}
      <div className="flex flex-wrap items-center gap-2">
        {back && (
          <Button
            variant="outline"
            size="sm"
            disabled={busy || back.type === "unavailable"}
            title={back.type === "unavailable" ? back.reason : undefined}
            aria-describedby={back.type === "unavailable" ? `back-${run.execution}` : undefined}
            onClick={() => {
              if (back.type !== "available") return
              send(
                () => api.rewindInteraction(run.execution, back.to),
                (e) => {
                  if (!rewindRefused(e)) return false
                  setRefused({ at: run.updatedAt, reason: errorMessage(e) })
                  return true
                },
              )
            }}
          >
            <Undo2 className="size-3.5" aria-hidden />
            {back.type === "available"
              ? t("runs:back.to", { step: back.label })
              : t("runs:back.label")}
          </Button>
        )}
        {otherSessions.map((session, index) => (
          <OpenTerminalButton
            key={session}
            session={session}
            label={
              otherSessions.length > 1
                ? t("runs:view.openTerminalNumber", { number: index + 1 })
                : undefined
            }
          />
        ))}
        <Button
          variant="ghost"
          size="sm"
          disabled={busy}
          onClick={() => {
            send(() => api.cancelExecution(run.execution))
          }}
        >
          {t("workflows:pending.cancel")}
        </Button>
      </div>
      {back?.type === "unavailable" && (
        <p id={`back-${run.execution}`} className="text-xs text-muted-foreground">
          {back.reason}
        </p>
      )}
    </article>
  )
}

/** Whether `checked` completes a checklist (the engine's `complete`). */
export function checklistComplete(
  items: PendingItem[],
  completion: Extract<Interaction, { type: "checklist" }>["completion"],
): boolean {
  const ticked = items.filter((i) => i.checked === true)
  switch (completion.type) {
    case "allRequired":
      return items.filter((i) => i.required).every((i) => i.checked === true)
    case "all":
      return ticked.length === items.length
    case "atLeast":
      return ticked.length >= completion.count
  }
}

function InteractionForm({
  interaction,
  busy,
  onAnswer,
  onTick,
}: {
  interaction: Interaction
  busy: boolean
  onAnswer: (answer: InteractionAnswer) => void
  onTick: (item: string, checked: boolean) => void
}) {
  const { t } = useTranslation()
  switch (interaction.type) {
    case "question":
      return (
        <section className="grid gap-2">
          <p className="text-sm font-medium">{interaction.prompt}</p>
          {interaction.description && (
            <p className="text-xs text-muted-foreground">{interaction.description}</p>
          )}
          <QuestionAnswer interaction={interaction} busy={busy} onAnswer={onAnswer} />
        </section>
      )
    case "checklist": {
      const done = interaction.items.filter((i) => i.checked === true).length
      const complete = checklistComplete(interaction.items, interaction.completion)
      return (
        <section className="grid gap-2">
          {interaction.title && <p className="text-sm font-medium">{interaction.title}</p>}
          <p className="text-xs text-muted-foreground">
            {t("workflows:pending.progress", { done, total: interaction.items.length })}
          </p>
          {interaction.dueAt !== undefined && <ChecklistDue dueAt={interaction.dueAt} />}
          <ul className="grid gap-1.5">
            {interaction.items.map((item) => (
              <li key={item.key}>
                <label className="flex items-center gap-2 text-sm">
                  <Checkbox
                    checked={item.checked === true}
                    disabled={busy}
                    onCheckedChange={(checked) => {
                      onTick(item.key, checked === true)
                    }}
                  />
                  <span>{item.label}</span>
                  {/* "Optional" means something only when the required
                      items complete the checklist. */}
                  {!item.required && interaction.completion.type === "allRequired" && (
                    <span className="text-xs text-muted-foreground">
                      {t("workflows:pending.optional")}
                    </span>
                  )}
                </label>
              </li>
            ))}
          </ul>
          {/* Also with auto-continue: the continuation the completing tick
              started may have been refused (four workflows running). */}
          {complete && (
            <Button
              size="sm"
              className="w-fit"
              disabled={busy}
              onClick={() => {
                onAnswer({
                  type: "checklist",
                  checked: interaction.items.filter((i) => i.checked === true).map((i) => i.key),
                })
              }}
            >
              {t("workflows:pending.continue")}
            </Button>
          )}
          <p className="text-xs text-muted-foreground">{t("workflows:pending.localHint")}</p>
        </section>
      )
    }
    case "dynamicChoice":
      return (
        <section className="grid gap-2">
          <p className="text-sm font-medium">{interaction.prompt}</p>
          {interaction.description && (
            <p className="text-xs text-muted-foreground">{interaction.description}</p>
          )}
          <DynamicChoiceAnswer interaction={interaction} busy={busy} onAnswer={onAnswer} />
        </section>
      )
    case "consent":
      return <ConsentPrompt interaction={interaction} busy={busy} onAnswer={onAnswer} />
    case "confirmAction":
      return <ConfirmActionPrompt interaction={interaction} busy={busy} onAnswer={onAnswer} />
    case "failure":
      return <FailurePrompt interaction={interaction} busy={busy} onAnswer={onAnswer} />
    case "interrupted":
      return <InterruptedPrompt interaction={interaction} busy={busy} onAnswer={onAnswer} />
    case "event":
      return <EventWait interaction={interaction} />
    case "terminalSession":
      return <TerminalSessionPrompt interaction={interaction} busy={busy} onAnswer={onAnswer} />
    case "waitForUser":
      return <WaitForUserPrompt interaction={interaction} busy={busy} onAnswer={onAnswer} />
    case "wait":
      return (
        <section className="flex items-center gap-2 text-sm">
          <Hourglass className="size-4 text-muted-foreground" aria-hidden />
          {interaction.dueAt
            ? t("workflows:pending.waitUntil", {
                time: formatDateTime(currentLanguage(), interaction.dueAt),
              })
            : t("workflows:pending.waitMinutes", { count: interaction.minutes })}
        </section>
      )
  }
}

/** A checklist's deadline: when it is due, or that it is overdue. */
function ChecklistDue({ dueAt }: { dueAt: number }) {
  const { t } = useTranslation()
  const time = formatDateTime(currentLanguage(), dueAt)
  // Overdue from `dueAt` on, also while the card stays open.
  const [overdue, setOverdue] = useState(() => dueAt <= Date.now())
  useEffect(() => {
    const wait = dueAt - Date.now()
    if (wait <= 0) return
    const timer = setTimeout(
      () => {
        setOverdue(true)
      },
      Math.min(wait, 2 ** 31 - 1),
    )
    return () => {
      clearTimeout(timer)
    }
  }, [dueAt])
  return overdue ? (
    <p className="flex items-center gap-1.5 text-xs font-medium text-destructive">
      <AlarmClock className="size-3.5" aria-hidden />
      {t("runs:checklist.overdue", { time })}
    </p>
  ) : (
    <p className="flex items-center gap-1.5 text-xs text-muted-foreground">
      <AlarmClock className="size-3.5" aria-hidden />
      {t("runs:checklist.due", { time })}
    </p>
  )
}

function QuestionAnswer({
  interaction,
  busy,
  onAnswer,
}: {
  interaction: Extract<Interaction, { type: "question" }>
  busy: boolean
  onAnswer: (answer: InteractionAnswer) => void
}) {
  const { t } = useTranslation()
  const spec = interaction.answer
  // A default is pre-filled, never answered for the user.
  const [text, setText] = useState(interaction.default ?? "")
  const [selected, setSelected] = useState<string[]>([])
  const id = `answer-${interaction.node}`
  const skip = interaction.optional === true && (
    <Button
      type="button"
      size="sm"
      variant="ghost"
      className="w-fit"
      disabled={busy}
      onClick={() => {
        onAnswer({ type: "skip" })
      }}
    >
      {t("runs:question.skip")}
    </Button>
  )
  switch (spec.type) {
    case "yesNo":
      return (
        <div className="flex gap-2">
          <Button
            size="sm"
            disabled={busy}
            onClick={() => {
              onAnswer({ type: "yesNo", value: true })
            }}
          >
            {t("workflows:pending.yes")}
          </Button>
          <Button
            size="sm"
            variant="outline"
            disabled={busy}
            onClick={() => {
              onAnswer({ type: "yesNo", value: false })
            }}
          >
            {t("workflows:pending.no")}
          </Button>
          {skip}
        </div>
      )
    case "confirm":
      return (
        <div className="flex gap-2">
          <Button
            size="sm"
            className="w-fit"
            disabled={busy}
            onClick={() => {
              onAnswer({ type: "confirm" })
            }}
          >
            {t("workflows:pending.confirm")}
          </Button>
          {skip}
        </div>
      )
    case "choice": {
      const options = spec.options ?? []
      if (!spec.multiple) {
        return (
          <div className="flex flex-wrap gap-2" role="group" aria-label={interaction.prompt}>
            {options.map((option) => (
              <Button
                key={option.key}
                size="sm"
                variant="outline"
                disabled={busy}
                onClick={() => {
                  onAnswer({ type: "choice", selected: [option.key] })
                }}
              >
                {option.label || option.key}
              </Button>
            ))}
            {skip}
          </div>
        )
      }
      return (
        <div className="grid gap-1.5">
          {options.map((option) => (
            <label key={option.key} className="flex items-center gap-2 text-sm">
              <Checkbox
                checked={selected.includes(option.key)}
                onCheckedChange={(checked) => {
                  setSelected((s) =>
                    checked === true ? [...s, option.key] : s.filter((k) => k !== option.key),
                  )
                }}
              />
              {option.label || option.key}
            </label>
          ))}
          <div className="flex gap-2">
            <Button
              size="sm"
              className="w-fit"
              disabled={busy}
              onClick={() => {
                onAnswer({ type: "choice", selected })
              }}
            >
              {t("workflows:pending.submit")}
            </Button>
            {skip}
          </div>
        </div>
      )
    }
    case "text":
    case "number":
    case "dateTime": {
      const problem = answerProblem(spec, text)
      const empty = text.trim() === ""
      return (
        <form
          className="grid gap-2"
          onSubmit={(e) => {
            e.preventDefault()
            if (problem) return
            if (spec.type === "number")
              onAnswer({ type: "number", value: Math.trunc(Number(text)) })
            else if (spec.type === "dateTime") onAnswer({ type: "dateTime", value: text })
            else onAnswer({ type: "text", value: text })
          }}
        >
          {spec.type === "dateTime" ? (
            <DateTimeField
              id={id}
              label={interaction.prompt}
              mode={spec.mode}
              min={spec.min}
              max={spec.max}
              value={text}
              onChange={setText}
            />
          ) : (
            <>
              <Label htmlFor={id} className="sr-only">
                {interaction.prompt}
              </Label>
              {/* Answers go on to later nodes as typed (a branch, a key, a
                  number); a long free-text answer is prose unless a
                  pattern checks it. */}
              {spec.type === "text" && spec.multiline ? (
                <Textarea
                  {...(spec.pattern ? LITERAL_TEXT : {})}
                  id={id}
                  value={text}
                  maxLength={spec.maxLength}
                  aria-invalid={problem !== null && !empty}
                  onChange={(e) => {
                    setText(e.target.value)
                  }}
                />
              ) : (
                <Input
                  {...LITERAL_TEXT}
                  id={id}
                  type={spec.type === "number" ? "number" : spec.sensitive ? "password" : "text"}
                  value={text}
                  min={spec.type === "number" ? spec.min : undefined}
                  max={spec.type === "number" ? spec.max : undefined}
                  step={spec.type === "number" ? (spec as { step?: number }).step : undefined}
                  maxLength={spec.type === "text" ? spec.maxLength : undefined}
                  aria-invalid={problem !== null && !empty}
                  onChange={(e) => {
                    setText(e.target.value)
                  }}
                />
              )}
            </>
          )}
          {problem && !empty && <p className="text-xs text-destructive">{problem}</p>}
          <div className="flex gap-2">
            <Button
              type="submit"
              size="sm"
              className="w-fit"
              disabled={
                busy ||
                problem !== null ||
                ((spec.type === "number" || spec.type === "dateTime") && empty)
              }
            >
              {t("workflows:pending.submit")}
            </Button>
            {skip}
          </div>
        </form>
      )
    }
  }
}

/**
 * The Workflows page's way to Pending tasks: a titlebar command with the
 * number of paused runs that opens the panel. Nothing without an agent of
 * protocol 24. Rendered by the Workflows page, so it appears exactly where
 * (and when) the Workflows screens do.
 */
export function PendingTasksEntry() {
  const { t } = useTranslation()
  const { supported, runs, reload } = usePendingRuns()
  const [open, setOpen] = useState(false)
  useTitlebar({
    actions: supported
      ? [
          {
            id: "workflows.pending",
            label:
              runs.length > 0
                ? t("workflows:pending.openCount", { count: runs.length })
                : t("workflows:pending.open"),
            icon: Inbox,
            placement: runs.length > 0 ? "primary" : "overflow",
            order: 5,
            onSelect: () => {
              setOpen(true)
            },
          },
        ]
      : [],
  })
  if (!supported) return null
  return <PendingTasksSheet open={open} onOpenChange={setOpen} runs={runs} reload={reload} />
}
