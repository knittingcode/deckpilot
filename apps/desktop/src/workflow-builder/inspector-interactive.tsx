import { ArrowDown, ArrowUp, Plus, Trash2 } from "lucide-react"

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
import { Switch } from "@/components/ui/switch"
import { Textarea } from "@/components/ui/textarea"
import { type TranslationKey, useTranslation } from "@/i18n"
import type {
  AnswerSpec,
  ChecklistCompletion,
  ChecklistItem,
  ChoiceOption,
  GraphNode,
  WorkflowGraph,
} from "@/lib/types"

import {
  MAX_CHECKLIST_ITEMS,
  MAX_OPTIONS,
  MAX_TEXT_ANSWER,
  MAX_WAIT_MINUTES,
  removeOptionPort,
  swapOptionPorts,
  updateNode,
  upstream,
} from "./graph"
import { Field, Section } from "./inspector-fields"
import type { InspectorProps } from "./inspector"
import { outputOptions } from "./mapping"
import { PredicateFields, defaultPredicate } from "./predicate-fields"
import { ReferenceInput } from "@/components/variable-picker/reference-input"
import { LITERAL_TEXT } from "@/lib/literal-text"
import { DynamicSourceFields } from "./inspector-decision"
import { useDecisionWorkflows } from "./decision-support"
import { TEXT_FIELD } from "./decision-model"

/** Output keys the node uses itself (`RESERVED_OUTPUTS` and `checked`). */
const RESERVED = new Set(["answer", "count", "label", "total", "checked"])

/**
 * `text` as an option or item key: letters, digits and `_` (what a
 * reference accepts), at most 64 characters.
 */
export function valueKey(text: string): string {
  return text
    .normalize("NFKD")
    .replace(/[^A-Za-z0-9_]+/g, "_")
    .slice(0, 64)
}

/** An unused key `<base>_<n>` among `taken`, never a reserved one. */
export function freshKey(base: string, taken: Iterable<string>): string {
  const used = new Set([...taken, ...RESERVED])
  for (let n = 1; ; n++) {
    const key = `${base}_${n}`
    if (!used.has(key)) return key
  }
}

const ANSWER_TYPES: { value: AnswerSpec["type"]; label: TranslationKey }[] = [
  { value: "yesNo", label: "workflows:interactive.answerType.yesNo" },
  { value: "confirm", label: "workflows:interactive.answerType.confirm" },
  { value: "choice", label: "workflows:interactive.answerType.choice" },
  { value: "text", label: "workflows:interactive.answerType.text" },
  { value: "number", label: "workflows:interactive.answerType.number" },
  { value: "dateTime", label: "workflows:interactive.answerType.dateTime" },
]

const DATE_MODES: { value: "date" | "time" | "dateTime"; label: TranslationKey }[] = [
  { value: "date", label: "workflows:decision.dateTime.date" },
  { value: "time", label: "workflows:decision.dateTime.time" },
  { value: "dateTime", label: "workflows:decision.dateTime.dateTime" },
]

/** A new answer of `type`, keeping the options a choice already had. */
export function answerOfType(type: AnswerSpec["type"], previous: AnswerSpec): AnswerSpec {
  switch (type) {
    case "choice":
      return {
        type,
        options:
          previous.type === "choice" && previous.options?.length
            ? previous.options
            : [
                { key: "option_1", label: "A" },
                { key: "option_2", label: "B" },
              ],
      }
    case "text":
      return { type, minLength: 1 }
    case "dateTime":
      return { type, mode: "date" }
    case "yesNo":
    case "confirm":
    case "number":
      return { type }
  }
}

/** Configuration of a Question, Checklist or Wait node. */
export function InteractiveEditor(props: InspectorProps) {
  switch (props.node.type) {
    case "question":
      return <QuestionEditor {...props} />
    case "checklist":
      return <ChecklistEditor {...props} />
    case "wait":
      return <WaitEditor {...props} />
    default:
      return null
  }
}

/** A whole number from an input, or `undefined` when it is empty. */
function optionalNumber(text: string): number | undefined {
  if (text.trim() === "") return undefined
  const value = Math.trunc(Number(text))
  return Number.isFinite(value) ? value : undefined
}

function QuestionEditor(props: InspectorProps) {
  const { node, onChange, onGraphChange } = props
  const { t } = useTranslation()
  const decisions = useDecisionWorkflows()
  if (node.type !== "question") return null
  const answer = node.answer
  const setAnswer = (change: (answer: AnswerSpec) => AnswerSpec) => {
    onChange((n) => (n.type === "question" ? { ...n, answer: change(n.answer) } : n))
  }
  return (
    <Section title={t("workflows:node.title.question")}>
      <Field
        label={t("workflows:interactive.question.prompt")}
        htmlFor="question-prompt"
        hint={t("workflows:interactive.placeholdersHint")}
      >
        <ReferenceInput
          kind={TEXT_FIELD}
          id="question-prompt"
          literal={false}
          value={node.prompt}
          maxLength={500}
          fieldLabel={t("workflows:interactive.question.prompt")}
          onChange={(prompt) => {
            onChange((n) => (n.type === "question" ? { ...n, prompt } : n))
          }}
        />
      </Field>
      <Field label={t("workflows:interactive.question.description")} htmlFor="question-description">
        <Textarea
          id="question-description"
          value={node.description ?? ""}
          maxLength={500}
          onChange={(e) => {
            const description = e.target.value
            onChange((n) =>
              n.type === "question" ? { ...n, description: description || undefined } : n,
            )
          }}
        />
      </Field>
      <Field label={t("workflows:interactive.question.answerType")} htmlFor="question-answer">
        <Select
          value={answer.type}
          onValueChange={(type) => {
            setAnswer((previous) => answerOfType(type as AnswerSpec["type"], previous))
          }}
        >
          <SelectTrigger id="question-answer" className="w-full">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {ANSWER_TYPES.filter(
              (a) => a.value !== "dateTime" || decisions || answer.type === "dateTime",
            ).map((a) => (
              <SelectItem key={a.value} value={a.value}>
                {t(a.label)}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      </Field>
      {answer.type === "yesNo" && (
        <p className="text-xs text-muted-foreground">
          {t("workflows:interactive.question.yesNoHint")}
        </p>
      )}
      {answer.type === "choice" && (
        <ChoiceFields
          id={node.id}
          answer={answer}
          setAnswer={setAnswer}
          onGraphChange={onGraphChange}
        />
      )}
      {answer.type === "text" && (
        <>
          <div className="grid grid-cols-2 gap-2">
            <Field label={t("workflows:interactive.question.minLength")} htmlFor="text-min">
              <Input
                id="text-min"
                type="number"
                min={0}
                max={MAX_TEXT_ANSWER}
                value={answer.minLength ?? 0}
                onChange={(e) => {
                  const minLength = optionalNumber(e.target.value) ?? 0
                  setAnswer((a) => (a.type === "text" ? { ...a, minLength } : a))
                }}
              />
            </Field>
            <Field label={t("workflows:interactive.question.maxLength")} htmlFor="text-max">
              <Input
                id="text-max"
                type="number"
                min={1}
                max={MAX_TEXT_ANSWER}
                value={answer.maxLength ?? ""}
                placeholder={String(MAX_TEXT_ANSWER)}
                onChange={(e) => {
                  const maxLength = optionalNumber(e.target.value)
                  setAnswer((a) => (a.type === "text" ? { ...a, maxLength } : a))
                }}
              />
            </Field>
          </div>
          <Toggle
            id="text-multiline"
            label={t("workflows:interactive.question.multiline")}
            checked={answer.multiline === true}
            onChange={(multiline) => {
              setAnswer((a) =>
                a.type === "text" ? { ...a, multiline: multiline || undefined } : a,
              )
            }}
          />
          <Toggle
            id="text-sensitive"
            label={t("workflows:interactive.question.sensitive")}
            hint={t("workflows:interactive.question.sensitiveHint")}
            checked={answer.sensitive === true}
            onChange={(sensitive) => {
              setAnswer((a) =>
                a.type === "text" ? { ...a, sensitive: sensitive || undefined } : a,
              )
            }}
          />
          {(decisions || answer.pattern !== undefined) && (
            <Field
              label={t("workflows:decision.question.pattern")}
              htmlFor="text-pattern"
              hint={t("workflows:decision.question.patternHint")}
            >
              <Input
                {...LITERAL_TEXT}
                id="text-pattern"
                className="font-mono"
                maxLength={256}
                value={answer.pattern ?? ""}
                placeholder="^BP-[0-9]+$"
                onChange={(e) => {
                  const pattern = e.target.value
                  setAnswer((a) =>
                    a.type === "text" ? { ...a, pattern: pattern || undefined } : a,
                  )
                }}
              />
            </Field>
          )}
        </>
      )}
      {answer.type === "dateTime" && (
        <>
          <Field label={t("workflows:decision.dateTime.mode")} htmlFor="date-mode">
            <Select
              value={answer.mode}
              onValueChange={(mode) => {
                setAnswer((a) =>
                  a.type === "dateTime"
                    ? { type: "dateTime", mode: mode as "date" | "time" | "dateTime" }
                    : a,
                )
              }}
            >
              <SelectTrigger id="date-mode" className="w-full">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {DATE_MODES.map((m) => (
                  <SelectItem key={m.value} value={m.value}>
                    {t(m.label)}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </Field>
          <div className="grid grid-cols-2 gap-2">
            {(["min", "max"] as const).map((bound) => (
              <Field
                key={bound}
                label={
                  bound === "min"
                    ? t("workflows:decision.dateTime.min")
                    : t("workflows:decision.dateTime.max")
                }
                htmlFor={`date-${bound}`}
              >
                <Input
                  id={`date-${bound}`}
                  type={
                    answer.mode === "date"
                      ? "date"
                      : answer.mode === "time"
                        ? "time"
                        : "datetime-local"
                  }
                  value={answer[bound] ?? ""}
                  onChange={(e) => {
                    const value = e.target.value
                    setAnswer((a) =>
                      a.type === "dateTime" ? { ...a, [bound]: value || undefined } : a,
                    )
                  }}
                />
              </Field>
            ))}
          </div>
        </>
      )}
      {answer.type === "number" && (
        <div className="grid grid-cols-2 gap-2">
          <Field label={t("workflows:interactive.question.min")} htmlFor="number-min">
            <Input
              id="number-min"
              type="number"
              value={answer.min ?? ""}
              onChange={(e) => {
                const min = optionalNumber(e.target.value)
                setAnswer((a) => (a.type === "number" ? { ...a, min } : a))
              }}
            />
          </Field>
          <Field label={t("workflows:interactive.question.max")} htmlFor="number-max">
            <Input
              id="number-max"
              type="number"
              value={answer.max ?? ""}
              onChange={(e) => {
                const max = optionalNumber(e.target.value)
                setAnswer((a) => (a.type === "number" ? { ...a, max } : a))
              }}
            />
          </Field>
          {(decisions || answer.step !== undefined) && (
            <Field label={t("workflows:decision.question.step")} htmlFor="number-step">
              <Input
                id="number-step"
                type="number"
                min={1}
                value={answer.step ?? ""}
                onChange={(e) => {
                  const step = optionalNumber(e.target.value)
                  setAnswer((a) => (a.type === "number" ? { ...a, step } : a))
                }}
              />
            </Field>
          )}
        </div>
      )}
      {(decisions ||
        node.required === false ||
        node.default !== undefined ||
        node.visibleWhen !== undefined) && <QuestionExtensions {...props} />}
    </Section>
  )
}

/**
 * Graph format 2 additions of a question: optional (Skip), a default the
 * form starts with (never answered for the user) and the condition under
 * which it is asked at all; a skipped question takes `skipped`.
 */
function QuestionExtensions({ node, onChange, graph, lookup, projects }: InspectorProps) {
  const { t } = useTranslation()
  if (node.type !== "question") return null
  const set = (change: Partial<GraphNode & { type: "question" }>) => {
    onChange((n) => (n.type === "question" ? { ...n, ...change } : n))
  }
  const defaultText =
    node.default?.type === "template"
      ? node.default.template
      : node.default?.type === "output"
        ? `{{ steps.${node.default.reference.node}.output.${node.default.reference.output} }}`
        : node.default?.type === "variable"
          ? `{{ ${node.default.reference} }}`
          : ""
  const firstCondition =
    (["equals", "succeeded", "notEmpty", "activeProject"] as const)
      .map((type) =>
        defaultPredicate(
          type,
          outputOptions(graph, node.id, lookup),
          upstream(graph, node.id),
          projects,
        ),
      )
      .find((p) => p !== null) ?? undefined
  return (
    <>
      <Toggle
        id="question-required"
        label={t("workflows:decision.question.required")}
        hint={t("workflows:decision.question.requiredHint")}
        checked={node.required !== false}
        onChange={(required) => {
          set({ required: required ? undefined : false })
        }}
      />
      {node.answer.type !== "confirm" && (
        <Field
          label={t("workflows:decision.question.default")}
          htmlFor="question-default"
          hint={t("workflows:decision.question.defaultHint")}
        >
          <ReferenceInput
            kind={TEXT_FIELD}
            id="question-default"
            value={defaultText}
            fieldLabel={t("workflows:decision.question.default")}
            onChange={(text) => {
              set({ default: text ? { type: "template", template: text } : undefined })
            }}
          />
        </Field>
      )}
      <Toggle
        id="question-visible"
        label={t("workflows:decision.question.visibleWhen")}
        hint={t("workflows:decision.question.visibleWhenHint")}
        checked={node.visibleWhen !== undefined}
        disabled={node.visibleWhen === undefined && firstCondition === undefined}
        onChange={(on) => {
          set({ visibleWhen: on ? firstCondition : undefined })
        }}
      />
      {node.visibleWhen && (
        <PredicateFields
          idPrefix="question-visible"
          graph={graph}
          nodeId={node.id}
          lookup={lookup}
          projects={projects}
          predicate={node.visibleWhen}
          onChange={(visibleWhen) => {
            set({ visibleWhen })
          }}
        />
      )}
    </>
  )
}

export function Toggle({
  id,
  label,
  hint,
  checked,
  disabled,
  onChange,
}: {
  id: string
  label: string
  hint?: string
  checked: boolean
  disabled?: boolean
  onChange: (checked: boolean) => void
}) {
  return (
    <div className="grid gap-1">
      <div className="flex items-center justify-between gap-2">
        <Label htmlFor={id} className="text-xs">
          {label}
        </Label>
        <Switch id={id} checked={checked} disabled={disabled} onCheckedChange={onChange} />
      </div>
      {hint && <p className="text-xs text-muted-foreground">{hint}</p>}
    </div>
  )
}

type ChoiceAnswer = Extract<AnswerSpec, { type: "choice" }>

function ChoiceFields({
  id,
  answer,
  setAnswer,
  onGraphChange,
}: {
  id: string
  answer: ChoiceAnswer
  setAnswer: (change: (answer: AnswerSpec) => AnswerSpec) => void
  onGraphChange?: InspectorProps["onGraphChange"]
}) {
  const { t } = useTranslation()
  const options = answer.options ?? []
  const setOptions = (next: ChoiceOption[]) => {
    setAnswer((a) => (a.type === "choice" ? { ...a, options: next } : a))
  }
  const withOptions = (graph: WorkflowGraph, next: ChoiceOption[]) =>
    updateNode(graph, id, (n) =>
      n.type === "question" && n.answer.type === "choice"
        ? { ...n, answer: { ...n.answer, options: next } }
        : n,
    )
  const remove = (index: number) => {
    const next = options.filter((_, i) => i !== index)
    // The option's own branch goes, later options keep theirs.
    if (onGraphChange) onGraphChange((g) => removeOptionPort(withOptions(g, next), id, index))
    else setOptions(next)
  }
  const move = (index: number, by: -1 | 1) => {
    const other = index + by
    if (other < 0 || other >= options.length) return
    const next = [...options]
    ;[next[index], next[other]] = [next[other] as ChoiceOption, next[index] as ChoiceOption]
    if (onGraphChange) onGraphChange((g) => swapOptionPorts(withOptions(g, next), id, index, other))
    else setOptions(next)
  }
  const branchable = answer.multiple !== true && answer.fromProjects !== true
  return (
    <>
      <Toggle
        id="choice-projects"
        label={t("workflows:interactive.question.fromProjects")}
        hint={t("workflows:interactive.question.fromProjectsHint")}
        checked={answer.fromProjects === true}
        onChange={(fromProjects) => {
          setAnswer((a) =>
            a.type === "choice"
              ? {
                  ...a,
                  fromProjects: fromProjects || undefined,
                  branch: fromProjects ? undefined : a.branch,
                }
              : a,
          )
        }}
      />
      <Toggle
        id="choice-multiple"
        label={t("workflows:interactive.question.multiple")}
        checked={answer.multiple === true}
        onChange={(multiple) => {
          setAnswer((a) =>
            a.type === "choice"
              ? multiple
                ? { ...a, multiple: true, branch: undefined }
                : { ...a, multiple: undefined, min: undefined, max: undefined }
              : a,
          )
        }}
      />
      <Toggle
        id="choice-branch"
        label={t("workflows:interactive.question.branch")}
        hint={t("workflows:interactive.question.branchHint")}
        checked={answer.branch === true && branchable}
        disabled={!branchable}
        onChange={(branch) => {
          setAnswer((a) => (a.type === "choice" ? { ...a, branch: branch || undefined } : a))
        }}
      />
      {answer.multiple && (
        <div className="grid grid-cols-2 gap-2">
          <Field label={t("workflows:interactive.question.minChoices")} htmlFor="choice-min">
            <Input
              id="choice-min"
              type="number"
              min={0}
              value={answer.min ?? ""}
              placeholder="1"
              onChange={(e) => {
                const min = optionalNumber(e.target.value)
                setAnswer((a) => (a.type === "choice" ? { ...a, min } : a))
              }}
            />
          </Field>
          <Field label={t("workflows:interactive.question.maxChoices")} htmlFor="choice-max">
            <Input
              id="choice-max"
              type="number"
              min={1}
              value={answer.max ?? ""}
              onChange={(e) => {
                const max = optionalNumber(e.target.value)
                setAnswer((a) => (a.type === "choice" ? { ...a, max } : a))
              }}
            />
          </Field>
        </div>
      )}
      <div className="grid gap-2">
        <Label className="text-xs">
          {answer.fromProjects
            ? t("workflows:interactive.question.fallbackOptions")
            : t("workflows:interactive.question.options")}
        </Label>
        <ul className="grid gap-1.5" aria-label={t("workflows:interactive.question.options")}>
          {options.map((option, index) => (
            <li key={index} className="flex items-center gap-1">
              <Input
                aria-label={t("workflows:interactive.question.optionLabel", { n: index + 1 })}
                value={option.label}
                className="h-8 flex-1"
                onChange={(e) => {
                  const label = e.target.value
                  setOptions(options.map((o, i) => (i === index ? { ...o, label } : o)))
                }}
              />
              <Input
                {...LITERAL_TEXT}
                aria-label={t("workflows:interactive.question.optionKey", { n: index + 1 })}
                value={option.key}
                className="h-8 w-24 font-mono text-xs"
                onChange={(e) => {
                  const key = valueKey(e.target.value)
                  setOptions(options.map((o, i) => (i === index ? { ...o, key } : o)))
                }}
              />
              <Button
                variant="ghost"
                size="icon"
                className="size-7"
                disabled={index === 0}
                onClick={() => {
                  move(index, -1)
                }}
                aria-label={t("workflows:interactive.moveUp")}
              >
                <ArrowUp />
              </Button>
              <Button
                variant="ghost"
                size="icon"
                className="size-7"
                disabled={index === options.length - 1}
                onClick={() => {
                  move(index, 1)
                }}
                aria-label={t("workflows:interactive.moveDown")}
              >
                <ArrowDown />
              </Button>
              <Button
                variant="ghost"
                size="icon"
                className="size-7"
                onClick={() => {
                  remove(index)
                }}
                aria-label={t("workflows:interactive.question.removeOption", { n: index + 1 })}
              >
                <Trash2 />
              </Button>
            </li>
          ))}
        </ul>
        <Button
          variant="outline"
          size="sm"
          className="w-fit"
          disabled={options.length >= MAX_OPTIONS}
          onClick={() => {
            const key = freshKey(
              "option",
              options.map((o) => o.key),
            )
            setOptions([...options, { key, label: "" }])
          }}
        >
          <Plus />
          {t("workflows:interactive.question.addOption")}
        </Button>
        <p className="text-xs text-muted-foreground">
          {t("workflows:interactive.question.keyHint")}
        </p>
      </div>
    </>
  )
}

const COMPLETIONS: { value: ChecklistCompletion["type"]; label: TranslationKey }[] = [
  { value: "allRequired", label: "workflows:interactive.checklist.completion.allRequired" },
  { value: "all", label: "workflows:interactive.checklist.completion.all" },
  { value: "atLeast", label: "workflows:interactive.checklist.completion.atLeast" },
]

function ChecklistEditor(props: InspectorProps) {
  const { t } = useTranslation()
  const decisions = useDecisionWorkflows()
  const { node, onChange, graph, lookup, projects } = props
  if (node.type !== "checklist") return null
  const items = node.items
  const completion = node.completion ?? { type: "allRequired" }
  const set = (change: (n: GraphNode & { type: "checklist" }) => GraphNode) => {
    onChange((n) => (n.type === "checklist" ? change(n) : n))
  }
  const setItems = (next: ChecklistItem[]) => {
    set((n) => ({ ...n, items: next }))
  }
  const setItem = (index: number, change: Partial<ChecklistItem>) => {
    setItems(items.map((item, i) => (i === index ? { ...item, ...change } : item)))
  }
  const firstCondition = () =>
    (["equals", "succeeded", "notEmpty", "activeProject"] as const)
      .map((type) =>
        defaultPredicate(
          type,
          outputOptions(graph, node.id, lookup),
          upstream(graph, node.id),
          projects,
        ),
      )
      .find((p) => p !== null) ?? undefined
  return (
    <Section title={t("workflows:node.title.checklist")}>
      <Field
        label={t("workflows:interactive.checklist.title")}
        htmlFor="checklist-title"
        hint={t("workflows:interactive.placeholdersHint")}
      >
        <Input
          id="checklist-title"
          value={node.title ?? ""}
          maxLength={500}
          onChange={(e) => {
            const title = e.target.value
            set((n) => ({ ...n, title: title || undefined }))
          }}
        />
      </Field>
      <ul className="grid gap-3" aria-label={t("workflows:interactive.checklist.items")}>
        {items.map((item, index) => (
          <li key={index} className="grid gap-1.5 rounded-md border p-2">
            <div className="flex items-center gap-1">
              <Input
                aria-label={t("workflows:interactive.checklist.itemLabel", { n: index + 1 })}
                value={item.label}
                className="h-8 flex-1"
                onChange={(e) => {
                  setItem(index, { label: e.target.value })
                }}
              />
              <Input
                {...LITERAL_TEXT}
                aria-label={t("workflows:interactive.checklist.itemKey", { n: index + 1 })}
                value={item.key}
                className="h-8 w-24 font-mono text-xs"
                onChange={(e) => {
                  setItem(index, { key: valueKey(e.target.value) })
                }}
              />
              <Button
                variant="ghost"
                size="icon"
                className="size-7"
                onClick={() => {
                  setItems(items.filter((_, i) => i !== index))
                }}
                aria-label={t("workflows:interactive.checklist.removeItem", { n: index + 1 })}
              >
                <Trash2 />
              </Button>
            </div>
            <div className="flex flex-wrap items-center gap-x-4 gap-y-1 text-xs">
              {/* Only "every required item" reads it. */}
              {completion.type === "allRequired" && (
                <label className="flex items-center gap-1.5">
                  <Checkbox
                    checked={item.optional === true}
                    onCheckedChange={(checked) => {
                      setItem(index, { optional: checked === true || undefined })
                    }}
                  />
                  {t("workflows:interactive.checklist.optional")}
                </label>
              )}
              <label className="flex items-center gap-1.5">
                <Checkbox
                  checked={item.condition !== undefined}
                  onCheckedChange={(checked) => {
                    setItem(index, { condition: checked === true ? firstCondition() : undefined })
                  }}
                />
                {t("workflows:interactive.checklist.conditional")}
              </label>
            </div>
            {item.condition && (
              <PredicateFields
                idPrefix={`item-${index}-condition`}
                graph={graph}
                nodeId={node.id}
                lookup={lookup}
                projects={projects}
                predicate={item.condition}
                onChange={(condition) => {
                  setItem(index, { condition })
                }}
              />
            )}
          </li>
        ))}
      </ul>
      <Button
        variant="outline"
        size="sm"
        className="w-fit"
        disabled={items.length >= MAX_CHECKLIST_ITEMS}
        onClick={() => {
          setItems([
            ...items,
            {
              key: freshKey(
                "item",
                items.map((i) => i.key),
              ),
              label: "",
            },
          ])
        }}
      >
        <Plus />
        {t("workflows:interactive.checklist.addItem")}
      </Button>
      <Field
        label={t("workflows:interactive.checklist.completionLabel")}
        htmlFor="checklist-completion"
      >
        <Select
          value={completion.type}
          onValueChange={(type) => {
            const next: ChecklistCompletion =
              type === "atLeast"
                ? { type, count: Math.max(1, Math.min(items.length, 1)) }
                : { type: type as "all" | "allRequired" }
            set((n) => ({ ...n, completion: next }))
          }}
        >
          <SelectTrigger id="checklist-completion" className="w-full">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {COMPLETIONS.map((c) => (
              <SelectItem key={c.value} value={c.value}>
                {t(c.label)}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      </Field>
      {completion.type === "atLeast" && (
        <Field label={t("workflows:interactive.checklist.atLeastCount")} htmlFor="checklist-count">
          <Input
            id="checklist-count"
            type="number"
            min={1}
            max={Math.max(1, items.length)}
            value={completion.count}
            onChange={(e) => {
              const count = Math.max(1, optionalNumber(e.target.value) ?? 1)
              set((n) => ({ ...n, completion: { type: "atLeast", count } }))
            }}
          />
        </Field>
      )}
      {(decisions || node.itemsFrom !== undefined || node.deadlineMinutes !== undefined) && (
        <>
          <Toggle
            id="checklist-from-data"
            label={t("workflows:decision.checklist.fromData")}
            hint={t("workflows:decision.checklist.fromDataHint")}
            checked={node.itemsFrom !== undefined}
            onChange={(on) => {
              set((n) => ({
                ...n,
                itemsFrom: on
                  ? {
                      source: { type: "variable", reference: "" },
                      format: { type: "json", items: "" },
                      map: { value: "/key", label: "/label" },
                    }
                  : undefined,
              }))
            }}
          />
          {node.itemsFrom && (
            <DynamicSourceFields
              id="checklist-source"
              props={props}
              source={node.itemsFrom}
              onChange={(itemsFrom) => {
                set((n) => ({ ...n, itemsFrom }))
              }}
            />
          )}
          <Field
            label={t("workflows:decision.checklist.deadline")}
            htmlFor="checklist-deadline"
            hint={t("workflows:decision.checklist.deadlineHint", { max: MAX_WAIT_MINUTES })}
          >
            <Input
              id="checklist-deadline"
              type="number"
              min={1}
              max={MAX_WAIT_MINUTES}
              value={node.deadlineMinutes ?? ""}
              onChange={(e) => {
                const minutes = optionalNumber(e.target.value)
                set((n) => ({
                  ...n,
                  deadlineMinutes:
                    minutes === undefined
                      ? undefined
                      : Math.max(1, Math.min(MAX_WAIT_MINUTES, minutes)),
                }))
              }}
            />
          </Field>
        </>
      )}
      <Toggle
        id="checklist-auto"
        label={t("workflows:interactive.checklist.autoContinue")}
        hint={t("workflows:interactive.checklist.autoContinueHint")}
        checked={node.autoContinue !== false}
        onChange={(autoContinue) => {
          set((n) => ({ ...n, autoContinue }))
        }}
      />
      <p className="text-xs text-muted-foreground">
        {t("workflows:interactive.checklist.localHint")}
      </p>
    </Section>
  )
}

function WaitEditor({ node, onChange }: InspectorProps) {
  const { t } = useTranslation()
  if (node.type !== "wait") return null
  if (node.minutes === undefined) {
    return (
      <Section title={t("workflows:node.title.waitUser")}>
        <p className="text-xs text-muted-foreground">{t("workflows:decision.waitUser.hint")}</p>
      </Section>
    )
  }
  return (
    <Section title={t("workflows:node.title.wait")}>
      <Field
        label={t("workflows:interactive.wait.minutes")}
        htmlFor="wait-minutes"
        hint={t("workflows:interactive.wait.hint", { max: MAX_WAIT_MINUTES })}
      >
        <Input
          id="wait-minutes"
          type="number"
          min={1}
          max={MAX_WAIT_MINUTES}
          value={node.minutes}
          onChange={(e) => {
            const minutes = Math.max(
              1,
              Math.min(MAX_WAIT_MINUTES, optionalNumber(e.target.value) ?? 1),
            )
            onChange((n) => (n.type === "wait" ? { ...n, minutes } : n))
          }}
        />
      </Field>
    </Section>
  )
}
