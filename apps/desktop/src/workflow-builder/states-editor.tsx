// Business states of a workflow's runs (docs/workflow-graphs.md, "States"):
// a run starts in the initial state and Transition nodes move it along the
// declared transitions (`workflow.state`). They are the run's own, not
// DeckPilot's run states (running, waiting, finished). The engine checks
// every transition when the run reaches it; this editor keeps keys unique
// and offers only declared states.

import { Plus, X } from "lucide-react"

import { Button } from "@/components/ui/button"
import { Checkbox } from "@/components/ui/checkbox"
import { Input } from "@/components/ui/input"
import { Label } from "@/components/ui/label"
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select"
import { useTranslation } from "@/i18n"
import type { BusinessState, StateMachine, StateTransition } from "@/lib/types"
import { LITERAL_TEXT } from "@/lib/literal-text"

import { Field, Section } from "./inspector-fields"
import { MAX_STATES, MAX_TRANSITIONS, defaultStates, duplicateStateKeys } from "./decision-model"
import { Toggle, valueKey } from "./inspector-interactive"
import type { InspectorProps } from "./inspector"

/** The workflow's states and transitions, in the workflow panel. */
export function StatesEditor({
  states,
  onChange,
}: {
  states: StateMachine | undefined
  onChange: (states: StateMachine | undefined) => void
}) {
  const { t } = useTranslation()
  const enabled = states !== undefined
  const duplicates = states ? duplicateStateKeys(states.states) : []
  const setState = (index: number, change: Partial<BusinessState>) => {
    if (!states) return
    const previous = states.states[index]
    const next = states.states.map((s, i) => (i === index ? { ...s, ...change } : s))
    // A renamed key moves with its transitions and the initial state.
    const renamed =
      previous && change.key !== undefined && change.key !== previous.key
        ? (key: string) => (key === previous.key ? (change.key as string) : key)
        : (key: string) => key
    onChange({
      ...states,
      initial: renamed(states.initial),
      states: next,
      transitions: (states.transitions ?? []).map((tr) => ({
        ...tr,
        from: renamed(tr.from),
        to: renamed(tr.to),
      })),
    })
  }
  const setTransition = (index: number, change: Partial<StateTransition>) => {
    if (!states) return
    onChange({
      ...states,
      transitions: (states.transitions ?? []).map((tr, i) =>
        i === index ? { ...tr, ...change } : tr,
      ),
    })
  }
  const stateSelect = (
    id: string,
    value: string,
    onValue: (key: string) => void,
    label: string,
  ) => (
    <Select value={value || undefined} onValueChange={onValue}>
      <SelectTrigger id={id} className="w-full" aria-label={label}>
        <SelectValue />
      </SelectTrigger>
      <SelectContent>
        {(states?.states ?? [])
          .filter((s) => s.key)
          .map((s) => (
            <SelectItem key={s.key} value={s.key}>
              {s.label || s.key}
            </SelectItem>
          ))}
      </SelectContent>
    </Select>
  )
  return (
    <section className="grid gap-3 border-t px-4 py-3" aria-label={t("workflows:states.title")}>
      <div className="grid gap-1">
        <h3 className="text-xs font-medium text-muted-foreground uppercase">
          {t("workflows:states.title")}
        </h3>
        <p className="text-xs text-muted-foreground">
          {t("workflows:states.description", { reference: "{{ workflow.state }}" })}
        </p>
      </div>
      <Toggle
        id="states-enabled"
        label={t("workflows:states.enable")}
        checked={enabled}
        onChange={(on) => {
          onChange(on ? defaultStates(t) : undefined)
        }}
      />
      {states && (
        <>
          <ul className="grid gap-1.5" aria-label={t("workflows:states.list")}>
            {states.states.map((state, index) => (
              <li
                key={index}
                className="grid gap-1 rounded-md border p-2"
                aria-label={t("workflows:states.state", { label: state.label || state.key })}
              >
                <div className="flex gap-1">
                  <Input
                    {...LITERAL_TEXT}
                    className="w-28 font-mono"
                    aria-label={t("workflows:states.key")}
                    aria-invalid={duplicates.includes(state.key) || !state.key || undefined}
                    value={state.key}
                    onChange={(e) => {
                      setState(index, { key: valueKey(e.target.value).toLowerCase() })
                    }}
                  />
                  <Input
                    aria-label={t("workflows:states.label")}
                    value={state.label}
                    onChange={(e) => {
                      setState(index, { label: e.target.value })
                    }}
                  />
                  <Button
                    variant="ghost"
                    size="icon"
                    className="size-8"
                    disabled={states.states.length <= 1}
                    aria-label={t("workflows:states.remove", { label: state.label || state.key })}
                    onClick={() => {
                      const removed = state.key
                      const rest = states.states.filter((_, i) => i !== index)
                      onChange({
                        ...states,
                        initial: states.initial === removed ? (rest[0]?.key ?? "") : states.initial,
                        states: rest,
                        transitions: (states.transitions ?? []).filter(
                          (tr) => tr.from !== removed && tr.to !== removed,
                        ),
                      })
                    }}
                  >
                    <X />
                  </Button>
                </div>
                <div className="flex items-center gap-2">
                  <Checkbox
                    id={`state-terminal-${String(index)}`}
                    checked={state.terminal === true}
                    onCheckedChange={(checked) => {
                      setState(index, { terminal: checked === true || undefined })
                    }}
                  />
                  <Label
                    htmlFor={`state-terminal-${String(index)}`}
                    className="text-xs font-normal"
                  >
                    {t("workflows:states.terminal")}
                  </Label>
                </div>
              </li>
            ))}
          </ul>
          {duplicates.length > 0 && (
            <p className="text-xs text-destructive" role="alert">
              {t("workflows:states.duplicate", { keys: duplicates.join(", ") })}
            </p>
          )}
          <Button
            variant="outline"
            size="sm"
            className="justify-self-start"
            disabled={states.states.length >= MAX_STATES}
            onClick={() => {
              const taken = new Set(states.states.map((s) => s.key))
              let n = states.states.length + 1
              while (taken.has(`state_${String(n)}`)) n++
              onChange({
                ...states,
                states: [...states.states, { key: `state_${String(n)}`, label: "" }],
              })
            }}
          >
            <Plus /> {t("workflows:states.add")}
          </Button>
          <Field label={t("workflows:states.initial")} htmlFor="states-initial">
            {stateSelect(
              "states-initial",
              states.initial,
              (initial) => {
                onChange({ ...states, initial })
              },
              t("workflows:states.initial"),
            )}
          </Field>
          <div className="grid gap-1.5">
            <span className="text-xs font-medium">{t("workflows:states.transitions")}</span>
            {(states.transitions ?? []).map((transition, index) => (
              <div
                key={index}
                className="grid gap-1 rounded-md border p-2"
                role="group"
                aria-label={t("workflows:states.transition", {
                  from: transition.from,
                  to: transition.to,
                })}
              >
                <div className="grid grid-cols-[1fr_auto_1fr_auto] items-center gap-1">
                  {stateSelect(
                    `transition-from-${String(index)}`,
                    transition.from,
                    (from) => {
                      setTransition(index, { from })
                    },
                    t("workflows:states.from"),
                  )}
                  <span aria-hidden>→</span>
                  {stateSelect(
                    `transition-to-${String(index)}`,
                    transition.to,
                    (to) => {
                      setTransition(index, { to })
                    },
                    t("workflows:states.to"),
                  )}
                  <Button
                    variant="ghost"
                    size="icon"
                    className="size-8"
                    aria-label={t("workflows:states.removeTransition")}
                    onClick={() => {
                      onChange({
                        ...states,
                        transitions: (states.transitions ?? []).filter((_, i) => i !== index),
                      })
                    }}
                  >
                    <X />
                  </Button>
                </div>
                {states.states.find((s) => s.key === transition.from)?.terminal && (
                  <div className="flex items-center gap-2">
                    <Checkbox
                      id={`transition-reopen-${String(index)}`}
                      checked={transition.reopen === true}
                      onCheckedChange={(checked) => {
                        setTransition(index, { reopen: checked === true || undefined })
                      }}
                    />
                    <Label
                      htmlFor={`transition-reopen-${String(index)}`}
                      className="text-xs font-normal"
                    >
                      {t("workflows:states.reopen")}
                    </Label>
                  </div>
                )}
                {transition.when && (
                  <p className="text-xs text-muted-foreground">{t("workflows:states.when")}</p>
                )}
              </div>
            ))}
            <Button
              variant="outline"
              size="sm"
              className="justify-self-start"
              disabled={(states.transitions ?? []).length >= MAX_TRANSITIONS}
              onClick={() => {
                const first = states.states[0]?.key ?? ""
                const second = states.states[1]?.key ?? first
                onChange({
                  ...states,
                  transitions: [...(states.transitions ?? []), { from: first, to: second }],
                })
              }}
            >
              <Plus /> {t("workflows:states.addTransition")}
            </Button>
          </div>
        </>
      )}
    </section>
  )
}

/** A Transition node: the state it moves the run to. */
export function TransitionEditor({ node, lookup, onChange }: InspectorProps) {
  const { t } = useTranslation()
  if (node.type !== "transition") return null
  const states = lookup.states
  const from = (states?.transitions ?? []).filter((tr) => tr.to === node.to).map((tr) => tr.from)
  return (
    <Section title={t("workflows:node.title.transition")}>
      {!states ? (
        <p className="text-xs text-amber-700 dark:text-amber-400" role="alert">
          {t("workflows:states.noStates")}
        </p>
      ) : (
        <Field label={t("workflows:states.target")} htmlFor="transition-to">
          <Select
            value={node.to || undefined}
            onValueChange={(to) => {
              onChange((n) => (n.type === "transition" ? { ...n, to } : n))
            }}
          >
            <SelectTrigger id="transition-to" className="w-full">
              <SelectValue placeholder={t("workflows:states.chooseTarget")} />
            </SelectTrigger>
            <SelectContent>
              {node.to && !states.states.some((s) => s.key === node.to) && (
                <SelectItem value={node.to} disabled>
                  {t("workflows:states.unknownState", { state: node.to })}
                </SelectItem>
              )}
              {states.states.map((s) => (
                <SelectItem key={s.key} value={s.key}>
                  {s.label || s.key}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </Field>
      )}
      {states && node.to && (
        <p className="text-xs text-muted-foreground">
          {from.length > 0
            ? t("workflows:states.reachedFrom", {
                states: from
                  .map((key) => states.states.find((s) => s.key === key)?.label ?? key)
                  .join(", "),
              })
            : t("workflows:states.noTransition")}
        </p>
      )}
      <p className="text-xs text-muted-foreground">{t("workflows:states.ports")}</p>
    </Section>
  )
}
