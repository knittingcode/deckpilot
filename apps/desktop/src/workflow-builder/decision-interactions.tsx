import { CalendarClock, Hourglass, Search, ShieldQuestion, TriangleAlert } from "lucide-react"
import { useId, useMemo, useState } from "react"

import { Button } from "@/components/ui/button"
import { Checkbox } from "@/components/ui/checkbox"
import { Input } from "@/components/ui/input"
import { Label } from "@/components/ui/label"
import { currentLanguage, i18n, useTranslation } from "@/i18n"
import { formatDateTime } from "@/i18n/format"
import type { DynamicOption, Interaction, InteractionAnswer } from "@/lib/types"

// The interactions of decision workflows (protocol 26, docs/workflow-graphs.md
// "Decision nodes") as Pending tasks and the run view show them. The agent
// checks every answer (`Interaction::accept`); these forms only offer what
// the engine accepts for each kind. Option texts, programs and URLs come from
// data: they are rendered as plain text, never as markup.

type Of<K extends Interaction["type"]> = Extract<Interaction, { type: K }>

interface FormProps<K extends Interaction["type"]> {
  interaction: Of<K>
  busy: boolean
  onAnswer: (answer: InteractionAnswer) => void
}

/** More options than this get a search field (IDW-AUDIT D4). */
export const SEARCH_FROM = 16

/** Options whose label, value, description or group contain `query` (any case). */
export function filterOptions(options: DynamicOption[], query: string): DynamicOption[] {
  const needle = query.trim().toLocaleLowerCase()
  if (!needle) return options
  return options.filter((option) =>
    [option.label, option.value, option.description ?? "", option.group ?? ""].some((text) =>
      text.toLocaleLowerCase().includes(needle),
    ),
  )
}

/** Options by group, groups in the order they first appear; ungrouped first. */
export function groupOptions(options: DynamicOption[]): [string, DynamicOption[]][] {
  const groups = new Map<string, DynamicOption[]>()
  for (const option of options) {
    const group = option.group ?? ""
    const list = groups.get(group)
    if (list) list.push(option)
    else groups.set(group, [option])
  }
  return [...groups.entries()]
}

/**
 * A Dynamic Choice: options read from data, with their descriptions and
 * groups, a search for long lists, and nothing chosen until the user
 * chooses (even with a single option).
 */
export function DynamicChoiceAnswer({ interaction, busy, onAnswer }: FormProps<"dynamicChoice">) {
  const { t } = useTranslation()
  const id = useId()
  const [query, setQuery] = useState("")
  const [selected, setSelected] = useState<string[]>([])
  const options = interaction.options
  const shown = useMemo(() => filterOptions(options, query), [options, query])
  const multiple = interaction.multiple === true
  const min = interaction.min ?? 1
  const max = interaction.max ?? (multiple ? options.length : 1)
  if (options.length === 0) {
    return <p className="text-sm text-muted-foreground">{t("runs:choice.empty")}</p>
  }
  const fits = selected.length >= min && selected.length <= max
  const toggle = (value: string, on: boolean) => {
    setSelected((current) =>
      multiple
        ? on
          ? [...current.filter((v) => v !== value), value]
          : current.filter((v) => v !== value)
        : on
          ? [value]
          : [],
    )
  }
  return (
    <form
      className="grid gap-2"
      onSubmit={(e) => {
        e.preventDefault()
        if (fits) onAnswer({ type: "choice", selected })
      }}
    >
      {options.length > SEARCH_FROM && (
        <div className="relative">
          <Search
            className="pointer-events-none absolute top-1/2 left-2 size-3.5 -translate-y-1/2 text-muted-foreground"
            aria-hidden
          />
          <Input
            type="search"
            className="h-8 pl-7 text-sm"
            placeholder={t("runs:choice.search")}
            aria-label={t("runs:choice.search")}
            value={query}
            onChange={(e) => {
              setQuery(e.target.value)
            }}
          />
        </div>
      )}
      {shown.length === 0 ? (
        <p className="text-xs text-muted-foreground">{t("runs:choice.noMatch", { query })}</p>
      ) : (
        <div
          className="relative grid max-h-72 gap-2 overflow-y-auto"
          role={multiple ? "group" : "radiogroup"}
          aria-label={interaction.prompt}
        >
          {groupOptions(shown).map(([group, list]) => (
            <fieldset key={group} className="grid gap-1">
              {group && (
                <legend className="text-[0.6875rem] font-medium text-muted-foreground uppercase">
                  {group}
                </legend>
              )}
              {list.map((option) => {
                const optionId = `${id}-${option.value}`
                const on = selected.includes(option.value)
                return (
                  <label
                    key={option.value}
                    htmlFor={optionId}
                    className="flex cursor-pointer items-start gap-2 rounded-md border px-2 py-1.5 text-sm hover:bg-accent has-[:checked]:border-primary has-[:checked]:bg-accent"
                  >
                    {multiple ? (
                      <Checkbox
                        id={optionId}
                        className="mt-0.5"
                        checked={on}
                        disabled={busy}
                        onCheckedChange={(checked) => {
                          toggle(option.value, checked === true)
                        }}
                      />
                    ) : (
                      <input
                        id={optionId}
                        type="radio"
                        className="mt-1 accent-primary"
                        name={id}
                        value={option.value}
                        checked={on}
                        disabled={busy}
                        onChange={() => {
                          toggle(option.value, true)
                        }}
                      />
                    )}
                    <span className="grid min-w-0 gap-0.5">
                      <span className="break-words">{option.label}</span>
                      {option.description && (
                        <span className="text-xs break-words text-muted-foreground">
                          {option.description}
                        </span>
                      )}
                    </span>
                  </label>
                )
              })}
            </fieldset>
          ))}
        </div>
      )}
      {multiple && (
        <p className="text-xs text-muted-foreground">
          {t("runs:choice.between", { min, max, selected: selected.length })}
        </p>
      )}
      <Button type="submit" size="sm" className="w-fit" disabled={busy || !fits}>
        {t("runs:choice.submit")}
      </Button>
    </form>
  )
}

/**
 * A Run Command node's program is not allowed yet. Shows the program as it
 * would run (its canonical path) and the folder, never its arguments.
 * Allowing adds exactly this file to the allowed programs (the terminal's
 * allow-list), as the engine's `consent` answer does; there is no "once".
 */
export function ConsentPrompt({ interaction, busy, onAnswer }: FormProps<"consent">) {
  const { t } = useTranslation()
  return (
    <section className="grid gap-2">
      <p className="flex items-center gap-1.5 text-sm font-medium">
        <ShieldQuestion className="size-4 text-amber-600 dark:text-amber-400" aria-hidden />
        {t("runs:consent.title")}
      </p>
      <dl className="grid grid-cols-[auto_minmax(0,1fr)] gap-x-3 gap-y-1 text-xs">
        <dt className="text-muted-foreground">{t("runs:consent.program")}</dt>
        <dd className="font-mono break-all">{interaction.executable}</dd>
        {interaction.workingDirectory && (
          <>
            <dt className="text-muted-foreground">{t("runs:consent.folder")}</dt>
            <dd className="font-mono break-all">{interaction.workingDirectory}</dd>
          </>
        )}
      </dl>
      <p className="text-xs text-muted-foreground">{t("runs:consent.explanation")}</p>
      <div className="flex flex-wrap gap-2">
        <Button
          size="sm"
          disabled={busy}
          onClick={() => {
            onAnswer({ type: "consent", allow: true })
          }}
        >
          {t("runs:consent.allow")}
        </Button>
        <Button
          size="sm"
          variant="outline"
          disabled={busy}
          onClick={() => {
            onAnswer({ type: "consent", allow: false })
          }}
        >
          {t("runs:consent.deny")}
        </Button>
      </div>
    </section>
  )
}

/** A node asks before it acts (e.g. Open URL): what it would act on, then yes or no. */
export function ConfirmActionPrompt({ interaction, busy, onAnswer }: FormProps<"confirmAction">) {
  const { t } = useTranslation()
  return (
    <section className="grid gap-2">
      <p className="text-sm font-medium">{interaction.prompt || t("runs:confirm.default")}</p>
      {interaction.target && (
        <p className="rounded bg-muted px-2 py-1.5 font-mono text-xs break-all">
          {interaction.target}
        </p>
      )}
      <div className="flex flex-wrap gap-2">
        <Button
          size="sm"
          disabled={busy}
          onClick={() => {
            onAnswer({ type: "yesNo", value: true })
          }}
        >
          {t("runs:confirm.approve")}
        </Button>
        <Button
          size="sm"
          variant="outline"
          disabled={busy}
          onClick={() => {
            onAnswer({ type: "yesNo", value: false })
          }}
        >
          {t("runs:confirm.decline")}
        </Button>
      </div>
    </section>
  )
}

/**
 * A node failed and asks what to do (`onError: ask`): Retry runs exactly
 * that node again (an explicit choice), Continue goes on through its error
 * path; Cancel is the card's. The message is the engine's, without secrets.
 */
export function FailurePrompt({ interaction, busy, onAnswer }: FormProps<"failure">) {
  const { t } = useTranslation()
  return (
    <section className="grid gap-2">
      <p className="flex items-center gap-1.5 text-sm font-medium">
        <TriangleAlert className="size-4 text-destructive" aria-hidden />
        {t("runs:failure.title")}
      </p>
      <div className="grid gap-0.5 rounded border border-destructive/40 bg-destructive/5 px-2 py-1.5 text-xs">
        <span className="font-mono text-destructive">{interaction.code}</span>
        <span className="break-words">{interaction.message}</span>
      </div>
      <p className="text-xs text-muted-foreground">{t("runs:failure.hint")}</p>
      <div className="flex flex-wrap gap-2">
        <Button
          size="sm"
          disabled={busy}
          onClick={() => {
            onAnswer({ type: "retry" })
          }}
        >
          {t("runs:failure.retry")}
        </Button>
        <Button
          size="sm"
          variant="outline"
          disabled={busy}
          onClick={() => {
            onAnswer({ type: "continueAfterFailure" })
          }}
        >
          {t("runs:failure.continue")}
        </Button>
      </div>
    </section>
  )
}

/**
 * A node that acts was running when DeckPilot stopped: it may have run, so
 * it never runs again by itself (decision 11). Retry, Mark as done, or the
 * card's Cancel.
 */
export function InterruptedPrompt({ interaction, busy, onAnswer }: FormProps<"interrupted">) {
  const { t } = useTranslation()
  const effect =
    interaction.effect === "opens"
      ? t("runs:interrupted.effectOpens")
      : interaction.effect === "modifies"
        ? t("runs:interrupted.effectModifies")
        : t("runs:interrupted.effectReadOnly")
  return (
    <section className="grid gap-2">
      <p className="flex items-center gap-1.5 text-sm font-medium">
        <TriangleAlert className="size-4 text-amber-600 dark:text-amber-400" aria-hidden />
        {t("runs:interrupted.title")}
      </p>
      <p className="text-xs">{t("runs:interrupted.explanation")}</p>
      <p className="text-xs text-muted-foreground">{effect}</p>
      <div className="flex flex-wrap gap-2">
        <Button
          size="sm"
          variant="outline"
          disabled={busy}
          onClick={() => {
            onAnswer({ type: "retry" })
          }}
        >
          {t("runs:interrupted.retry")}
        </Button>
        <Button
          size="sm"
          disabled={busy}
          onClick={() => {
            onAnswer({ type: "markDone" })
          }}
        >
          {t("runs:interrupted.markDone")}
        </Button>
      </div>
    </section>
  )
}

/** The name of an event source the user knows; the source key otherwise. */
export function eventSourceName(source: string): string {
  return source === "calls.meetingEnded" ? i18n.t("runs:event.meetingEnded") : source
}

/** Wait for Event: only the agent continues it (the event, or its timeout). */
export function EventWait({ interaction }: { interaction: Of<"event"> }) {
  const { t } = useTranslation()
  const fields = Object.entries(interaction.match ?? {})
  return (
    <section className="grid gap-1 text-sm">
      <p className="flex items-center gap-2">
        <CalendarClock className="size-4 text-muted-foreground" aria-hidden />
        {t("runs:event.waiting", { source: eventSourceName(interaction.source) })}
      </p>
      {fields.length > 0 && (
        <p className="text-xs text-muted-foreground">
          {t("runs:event.match", { fields: fields.map(([k, v]) => `${k} = ${v}`).join(", ") })}
        </p>
      )}
      <p className="text-xs text-muted-foreground">
        {interaction.dueAt
          ? t("runs:event.until", { time: formatDateTime(currentLanguage(), interaction.dueAt) })
          : interaction.timeoutMinutes
            ? t("runs:event.timeout", { count: interaction.timeoutMinutes })
            : t("runs:event.noTimeout")}
      </p>
    </section>
  )
}

/** Wait for User: the run continues when the user says so. */
export function WaitForUserPrompt({ interaction, busy, onAnswer }: FormProps<"waitForUser">) {
  const { t } = useTranslation()
  return (
    <section className="grid gap-2">
      <p className="flex items-center gap-2 text-sm">
        <Hourglass className="size-4 text-muted-foreground" aria-hidden />
        {interaction.prompt || t("runs:waitForUser.default")}
      </p>
      <Button
        size="sm"
        className="w-fit"
        disabled={busy}
        onClick={() => {
          onAnswer({ type: "continue" })
        }}
      >
        {t("runs:waitForUser.continue")}
      </Button>
    </section>
  )
}

/** The input type and placeholder of a date/time question's mode. */
const DATE_INPUT = {
  date: "date",
  time: "time",
  dateTime: "datetime-local",
} as const

/** Whether `value` has the form of `mode` (the engine checks real dates). */
export function dateTimeFits(mode: keyof typeof DATE_INPUT, value: string): boolean {
  const date = /^\d{4}-\d{2}-\d{2}$/
  const time = /^\d{2}:\d{2}$/
  if (mode === "date") return date.test(value)
  if (mode === "time") return time.test(value)
  const [d, tm] = value.split("T")
  return value.split("T").length === 2 && date.test(d ?? "") && time.test(tm ?? "")
}

/** The answer field of a date/time question: local ISO-8601 text. */
export function DateTimeField({
  id,
  label,
  mode,
  min,
  max,
  value,
  onChange,
}: {
  id: string
  label: string
  mode: keyof typeof DATE_INPUT
  min?: string
  max?: string
  value: string
  onChange: (value: string) => void
}) {
  return (
    <>
      <Label htmlFor={id} className="sr-only">
        {label}
      </Label>
      <Input
        id={id}
        type={DATE_INPUT[mode]}
        className="w-fit"
        value={value}
        min={min}
        max={max}
        onChange={(e) => {
          // `datetime-local` may add seconds; the engine takes minutes.
          onChange(e.target.value.slice(0, mode === "dateTime" ? 16 : mode === "time" ? 5 : 10))
        }}
      />
    </>
  )
}
