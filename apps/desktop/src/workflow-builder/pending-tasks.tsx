import { listen } from "@tauri-apps/api/event"
import { Hourglass, Inbox } from "lucide-react"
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
import type { Interaction, InteractionAnswer, PendingItem, PendingRun } from "@/lib/types"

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
export function PendingTasks({ runs, reload }: { runs: PendingRun[]; reload: () => void }) {
  const { t } = useTranslation()
  if (runs.length === 0) {
    return <p className="text-sm text-muted-foreground">{t("workflows:pending.empty")}</p>
  }
  return (
    <ul className="grid gap-4" aria-label={t("workflows:pending.title")}>
      {runs.map((run) => (
        <li key={run.execution}>
          <PendingRunCard run={run} reload={reload} />
        </li>
      ))}
    </ul>
  )
}

function PendingRunCard({ run, reload }: { run: PendingRun; reload: () => void }) {
  const { t } = useTranslation()
  const [error, setError] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)
  /** Sends a request; the agent's refusal is shown on the card. */
  const send = (request: () => Promise<unknown>) => {
    setBusy(true)
    setError(null)
    request()
      .then(
        () => {
          reload()
        },
        (e: unknown) => {
          setError(errorMessage(e))
          reload()
        },
      )
      .finally(() => {
        setBusy(false)
      })
  }
  return (
    <article
      className="grid gap-3 rounded-lg border bg-card p-3 text-card-foreground"
      aria-label={run.workflowName}
    >
      <header className="grid gap-0.5">
        <h3 className="text-sm font-semibold">{run.workflowName}</h3>
        <p className="text-xs text-muted-foreground">
          {t("workflows:pending.started", {
            time: formatDateTime(currentLanguage(), run.startedAt),
          })}
        </p>
        {run.workflowDeleted ? (
          <p className="text-xs text-amber-700 dark:text-amber-400">
            {t("workflows:pending.workflowDeleted")}
          </p>
        ) : (
          run.definitionChanged && (
            <p className="text-xs text-amber-700 dark:text-amber-400">
              {t("workflows:pending.definitionChanged")}
            </p>
          )
        )}
      </header>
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
      <div>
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
  const [text, setText] = useState("")
  const [selected, setSelected] = useState<string[]>([])
  const id = `answer-${interaction.node}`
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
        </div>
      )
    case "confirm":
      return (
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
        </div>
      )
    }
    case "text":
    case "number":
      return (
        <form
          className="grid gap-2"
          onSubmit={(e) => {
            e.preventDefault()
            if (spec.type === "number")
              onAnswer({ type: "number", value: Math.trunc(Number(text)) })
            else onAnswer({ type: "text", value: text })
          }}
        >
          <Label htmlFor={id} className="sr-only">
            {interaction.prompt}
          </Label>
          {spec.type === "text" && spec.multiline ? (
            <Textarea
              id={id}
              value={text}
              maxLength={spec.maxLength}
              onChange={(e) => {
                setText(e.target.value)
              }}
            />
          ) : (
            <Input
              id={id}
              type={spec.type === "number" ? "number" : spec.sensitive ? "password" : "text"}
              value={text}
              min={spec.type === "number" ? spec.min : undefined}
              max={spec.type === "number" ? spec.max : undefined}
              maxLength={spec.type === "text" ? spec.maxLength : undefined}
              onChange={(e) => {
                setText(e.target.value)
              }}
            />
          )}
          <Button
            type="submit"
            size="sm"
            className="w-fit"
            disabled={busy || (spec.type === "number" && text.trim() === "")}
          >
            {t("workflows:pending.submit")}
          </Button>
        </form>
      )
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
