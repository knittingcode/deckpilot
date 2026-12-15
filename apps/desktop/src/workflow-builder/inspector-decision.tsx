// Inspectors of the decision nodes that read data (docs/workflow-graphs.md,
// "Decision nodes"): Dynamic Choice, the items of a checklist from data,
// and Wait for Event. The options come only from an earlier step's output
// or a variable (one resolver); the inspector previews them for a sample of
// that source with the same rules as the engine, and says which output port
// a failure takes. Nothing here runs a step.

import { Plus, X } from "lucide-react"
import { useState } from "react"

import { ReferenceInput } from "@/components/variable-picker/reference-input"
import { Button } from "@/components/ui/button"
import { Input } from "@/components/ui/input"
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select"
import { Textarea } from "@/components/ui/textarea"
import { type TranslationKey, useTranslation } from "@/i18n"
import type { ChoiceDelimiter, ChoiceFormat, DynamicSource, GraphNode } from "@/lib/types"
import { LITERAL_TEXT } from "@/lib/literal-text"

import { MAX_WAIT_MINUTES } from "./graph"
import { Field, Section } from "./inspector-fields"
import { Toggle } from "./inspector-interactive"
import type { InspectorProps } from "./inspector"
import {
  MAX_COLUMNS,
  privateDataOutput,
  WAIT_EVENT_SOURCES,
  choiceErrorText,
  previewOptions,
  sourceProblems,
  TEXT_FIELD,
} from "./decision-model"
import { outputOptions } from "./mapping"
import { OutputSelect } from "./mapping-editor"
import { eventSourceLabel } from "./trigger-model"

const DELIMITERS: { value: ChoiceDelimiter; label: TranslationKey }[] = [
  { value: "tab", label: "workflows:decision.source.delimiter.tab" },
  { value: "pipe", label: "workflows:decision.source.delimiter.pipe" },
  { value: "comma", label: "workflows:decision.source.delimiter.comma" },
  { value: "whitespace", label: "workflows:decision.source.delimiter.whitespace" },
]

/**
 * Where items come from and how they are read: an earlier output or a
 * variable, JSON (a pointer to the array) or lines with columns, and the
 * pointers of each item's value, label, description and group.
 */
export function DynamicSourceFields({
  id,
  props,
  source,
  onChange,
  sensitiveFlag,
}: {
  id: string
  props: InspectorProps
  source: DynamicSource
  onChange: (source: DynamicSource) => void
  /** Dynamic Choice: whether options may come from a sensitive output, and its switch. */
  sensitiveFlag?: { checked: boolean; onChange: (checked: boolean) => void }
}) {
  const { t } = useTranslation()
  const { graph, node, lookup } = props
  const outputs = outputOptions(graph, node.id, lookup)
  const chosen =
    source.source.type === "output"
      ? outputs.find(
          (o) =>
            source.source.type === "output" &&
            o.reference.node === source.source.reference.node &&
            o.reference.output === source.source.reference.output,
        )
      : undefined
  // Only private data a program returned (a Run Command's output) may be
  // shown; a secret never is, whatever the switch says (`private_data_output`).
  const privateData =
    chosen?.sensitive === true && privateDataOutput(graph, lookup.actions, chosen.reference)
  const format = source.format
  const setFormat = (next: ChoiceFormat) => {
    onChange({ ...source, format: next })
  }
  const problems = sourceProblems(source)
  const pointerHint =
    format.type === "json"
      ? t("workflows:decision.source.pointerHint")
      : t("workflows:decision.source.columnHint")
  const mapField = (
    key: "value" | "label" | "description" | "group",
    label: TranslationKey,
    optional: boolean,
  ) => (
    <Field label={t(label)} htmlFor={`${id}-map-${key}`}>
      <Input
        {...LITERAL_TEXT}
        id={`${id}-map-${key}`}
        className="font-mono"
        value={source.map[key] ?? ""}
        placeholder={format.type === "json" ? "/key" : "/key"}
        aria-invalid={problems.includes(key) || undefined}
        onChange={(e) => {
          const value = e.target.value
          onChange({
            ...source,
            map: {
              ...source.map,
              [key]: optional && value === "" ? undefined : value,
            },
          })
        }}
      />
    </Field>
  )
  return (
    <>
      <Field label={t("workflows:decision.source.from")} htmlFor={`${id}-source-type`}>
        <Select
          value={source.source.type}
          onValueChange={(type) => {
            onChange({
              ...source,
              source:
                type === "output"
                  ? {
                      type: "output",
                      reference: outputs[0]?.reference ?? { node: "", output: "" },
                    }
                  : { type: "variable", reference: "" },
            })
          }}
        >
          <SelectTrigger id={`${id}-source-type`} className="w-full">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value="output">{t("workflows:decision.source.output")}</SelectItem>
            <SelectItem value="variable">{t("workflows:decision.source.variable")}</SelectItem>
          </SelectContent>
        </Select>
      </Field>
      {source.source.type === "output" ? (
        <Field
          label={t("workflows:decision.source.step")}
          htmlFor={`${id}-source-output`}
          hint={t("workflows:decision.source.stepHint")}
        >
          <OutputSelect
            id={`${id}-source-output`}
            value={source.source.reference.node ? source.source.reference : undefined}
            options={outputs}
            onChange={(reference) => {
              onChange({ ...source, source: { type: "output", reference } })
            }}
          />
        </Field>
      ) : (
        <Field
          label={t("workflows:decision.source.variableLabel")}
          htmlFor={`${id}-source-variable`}
          hint={t("workflows:decision.source.variableHint")}
        >
          <ReferenceInput
            kind={TEXT_FIELD}
            id={`${id}-source-variable`}
            value={source.source.reference}
            fieldLabel={t("workflows:decision.source.variableLabel")}
            placeholder="projects.current.tasks_json"
            onChange={(text) => {
              // A whole reference, written without braces.
              const reference = text.replace(/^\s*\{\{\s*|\s*\}\}\s*$/g, "")
              onChange({ ...source, source: { type: "variable", reference } })
            }}
          />
        </Field>
      )}
      {sensitiveFlag && (privateData || sensitiveFlag.checked) && (
        <Toggle
          id={`${id}-sensitive`}
          label={t("workflows:decision.source.showsSensitive")}
          hint={t("workflows:decision.source.showsSensitiveHint")}
          checked={sensitiveFlag.checked}
          onChange={sensitiveFlag.onChange}
        />
      )}
      <Field label={t("workflows:decision.source.format")} htmlFor={`${id}-format`}>
        <Select
          value={format.type}
          onValueChange={(type) => {
            setFormat(
              type === "json"
                ? { type: "json", items: "" }
                : { type: "lines", delimiter: "tab", columns: ["key", "label"], skipLines: 0 },
            )
          }}
        >
          <SelectTrigger id={`${id}-format`} className="w-full">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value="json">{t("workflows:decision.source.json")}</SelectItem>
            <SelectItem value="lines">{t("workflows:decision.source.lines")}</SelectItem>
          </SelectContent>
        </Select>
      </Field>
      {format.type === "json" ? (
        <Field
          label={t("workflows:decision.source.items")}
          htmlFor={`${id}-items`}
          hint={t("workflows:decision.source.itemsHint")}
        >
          <Input
            {...LITERAL_TEXT}
            id={`${id}-items`}
            className="font-mono"
            value={format.items ?? ""}
            placeholder="/tasks"
            aria-invalid={problems.includes("items") || undefined}
            onChange={(e) => {
              setFormat({ type: "json", items: e.target.value })
            }}
          />
        </Field>
      ) : (
        <>
          <div className="grid grid-cols-2 gap-2">
            <Field
              label={t("workflows:decision.source.delimiterLabel")}
              htmlFor={`${id}-delimiter`}
            >
              <Select
                value={format.delimiter}
                onValueChange={(delimiter) => {
                  setFormat({ ...format, delimiter: delimiter as ChoiceDelimiter })
                }}
              >
                <SelectTrigger id={`${id}-delimiter`} className="w-full">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  {DELIMITERS.map((d) => (
                    <SelectItem key={d.value} value={d.value}>
                      {t(d.label)}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </Field>
            <Field label={t("workflows:decision.source.skipLines")} htmlFor={`${id}-skip`}>
              <Input
                id={`${id}-skip`}
                type="number"
                min={0}
                value={format.skipLines ?? 0}
                onChange={(e) => {
                  setFormat({
                    ...format,
                    skipLines: Math.max(0, Math.trunc(Number(e.target.value)) || 0),
                  })
                }}
              />
            </Field>
          </div>
          <Field
            label={t("workflows:decision.source.columns")}
            htmlFor={`${id}-columns`}
            hint={t("workflows:decision.source.columnsHint", { max: MAX_COLUMNS })}
          >
            <Input
              {...LITERAL_TEXT}
              id={`${id}-columns`}
              className="font-mono"
              value={format.columns.join(", ")}
              aria-invalid={problems.includes("columns") || undefined}
              onChange={(e) => {
                const columns = e.target.value
                  .split(",")
                  .map((c) => c.trim())
                  .filter(Boolean)
                setFormat({ ...format, columns })
              }}
            />
          </Field>
        </>
      )}
      <p className="text-xs text-muted-foreground">{pointerHint}</p>
      {mapField("value", "workflows:decision.map.value", false)}
      {mapField("label", "workflows:decision.map.label", false)}
      {mapField("description", "workflows:decision.map.description", true)}
      {mapField("group", "workflows:decision.map.group", true)}
      {problems.length > 0 && (
        <p className="text-xs text-destructive" role="alert">
          {t("workflows:decision.source.problems", { fields: problems.join(", ") })}
        </p>
      )}
      <SourcePreview id={id} source={source} />
    </>
  )
}

/**
 * A sample of the source, pasted by the user (or the last run's value is
 * not available to the editor): the options the run would offer, or why
 * it would take the `error` or `empty` port. Kept in this window only.
 */
function SourcePreview({ id, source }: { id: string; source: DynamicSource }) {
  const { t } = useTranslation()
  const [sample, setSample] = useState("")
  const preview = sample.trim() === "" ? null : previewOptions(source, sample)
  return (
    <div
      className="grid gap-1.5 rounded-md border p-2"
      role="group"
      aria-label={t("workflows:decision.preview.title")}
    >
      <Field
        label={t("workflows:decision.preview.sample")}
        htmlFor={`${id}-sample`}
        hint={t("workflows:decision.preview.sampleHint")}
      >
        <Textarea
          {...LITERAL_TEXT}
          id={`${id}-sample`}
          rows={3}
          className="font-mono text-xs"
          value={sample}
          onChange={(e) => {
            setSample(e.target.value)
          }}
        />
      </Field>
      {preview && "options" in preview && (
        <div className="grid gap-1">
          <p className="text-xs font-medium" role="status">
            {t("workflows:decision.preview.count", { count: preview.options.length })}
          </p>
          <ul className="grid gap-0.5 text-xs" aria-label={t("workflows:decision.preview.options")}>
            {preview.options.slice(0, 20).map((option) => (
              <li key={option.value} className="flex gap-2">
                <code className="font-mono">{option.value}</code>
                {/* Plain text, never markup. */}
                <span>{option.label}</span>
                {option.description && (
                  <span className="text-muted-foreground">{option.description}</span>
                )}
                {option.group && <span className="text-muted-foreground">· {option.group}</span>}
              </li>
            ))}
          </ul>
        </div>
      )}
      {preview && "error" in preview && (
        <p className="text-xs text-destructive" role="alert">
          {choiceErrorText(preview)}{" "}
          {preview.error === "choice-empty"
            ? t("workflows:decision.preview.takesEmpty")
            : t("workflows:decision.preview.takesError")}
        </p>
      )}
    </div>
  )
}

/** A whole number from an input, or `undefined` when it is empty. */
function optionalNumber(text: string): number | undefined {
  if (text.trim() === "") return undefined
  const value = Math.trunc(Number(text))
  return Number.isFinite(value) ? value : undefined
}

export function DynamicChoiceEditor(props: InspectorProps) {
  const { t } = useTranslation()
  const { node, onChange } = props
  if (node.type !== "dynamicChoice") return null
  const set = (change: Partial<GraphNode & { type: "dynamicChoice" }>) => {
    onChange((n) => (n.type === "dynamicChoice" ? { ...n, ...change } : n))
  }
  return (
    <Section title={t("workflows:node.title.dynamicChoice")}>
      <Field
        label={t("workflows:interactive.question.prompt")}
        htmlFor="choice-prompt"
        hint={t("workflows:interactive.placeholdersHint")}
      >
        <ReferenceInput
          kind={TEXT_FIELD}
          id="choice-prompt"
          literal={false}
          value={node.prompt}
          maxLength={500}
          fieldLabel={t("workflows:interactive.question.prompt")}
          onChange={(prompt) => {
            set({ prompt })
          }}
        />
      </Field>
      <DynamicSourceFields
        id="choice"
        props={props}
        source={node}
        onChange={(source) => {
          set({ source: source.source, format: source.format, map: source.map })
        }}
        sensitiveFlag={{
          checked: node.showsSensitiveSource === true,
          onChange: (checked) => {
            set({ showsSensitiveSource: checked || undefined })
          },
        }}
      />
      <Toggle
        id="choice-multiple"
        label={t("workflows:interactive.question.multiple")}
        checked={node.multiple === true}
        onChange={(multiple) => {
          set({ multiple: multiple || undefined })
        }}
      />
      {node.multiple && (
        <div className="grid grid-cols-2 gap-2">
          <Field label={t("workflows:interactive.question.min")} htmlFor="choice-min">
            <Input
              id="choice-min"
              type="number"
              min={0}
              value={node.min ?? ""}
              onChange={(e) => {
                set({ min: optionalNumber(e.target.value) })
              }}
            />
          </Field>
          <Field label={t("workflows:interactive.question.max")} htmlFor="choice-max">
            <Input
              id="choice-max"
              type="number"
              min={1}
              value={node.max ?? ""}
              onChange={(e) => {
                set({ max: optionalNumber(e.target.value) })
              }}
            />
          </Field>
        </div>
      )}
      <p className="text-xs text-muted-foreground">{t("workflows:decision.choice.ports")}</p>
      <p className="text-xs text-muted-foreground">{t("workflows:decision.choice.neverAuto")}</p>
    </Section>
  )
}

export function WaitEventEditor(props: InspectorProps) {
  const { t } = useTranslation()
  const { node, onChange } = props
  if (node.type !== "waitEvent") return null
  const set = (change: Partial<GraphNode & { type: "waitEvent" }>) => {
    onChange((n) => (n.type === "waitEvent" ? { ...n, ...change } : n))
  }
  const known = WAIT_EVENT_SOURCES.includes(node.source)
  const match = Object.entries(node.match ?? {})
  const setMatch = (entries: [string, string][]) => {
    set({ match: entries.length > 0 ? Object.fromEntries(entries) : undefined })
  }
  return (
    <Section title={t("workflows:node.title.waitEvent")}>
      <Field label={t("workflows:decision.event.source")} htmlFor="event-source">
        <Select
          value={node.source || undefined}
          onValueChange={(source) => {
            set({ source })
          }}
        >
          <SelectTrigger id="event-source" className="w-full">
            <SelectValue placeholder={t("workflows:decision.event.chooseSource")} />
          </SelectTrigger>
          <SelectContent>
            {node.source && !known && (
              <SelectItem value={node.source}>
                {t("workflows:decision.event.unknownOption", { source: node.source })}
              </SelectItem>
            )}
            {WAIT_EVENT_SOURCES.map((source) => (
              <SelectItem key={source} value={source}>
                {eventSourceLabel(source)}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      </Field>
      {node.source === "calls.meetingEnded" && (
        <p className="text-xs text-muted-foreground">
          {t("workflows:decision.event.sourceHint.meetingEnded")}
        </p>
      )}
      {node.source && !known && (
        // Honest about a source this build does not report (wording as the
        // trigger editor's since #549): the run waits until its time limit.
        <p className="text-xs text-amber-700 dark:text-amber-400" role="alert">
          {t("workflows:decision.event.unknownSource")}
        </p>
      )}
      <div className="grid gap-1.5">
        <span className="text-xs font-medium">{t("workflows:decision.event.match")}</span>
        {match.map(([key, value], index) => (
          <div
            key={index}
            className="flex gap-1"
            role="group"
            aria-label={t("workflows:decision.event.matchRow", { number: index + 1 })}
          >
            <Input
              {...LITERAL_TEXT}
              aria-label={t("workflows:decision.event.field")}
              value={key}
              onChange={(e) => {
                setMatch(match.map((m, i) => (i === index ? [e.target.value, m[1]] : m)))
              }}
            />
            <Input
              {...LITERAL_TEXT}
              aria-label={t("workflows:decision.event.value")}
              value={value}
              onChange={(e) => {
                setMatch(match.map((m, i) => (i === index ? [m[0], e.target.value] : m)))
              }}
            />
            <Button
              variant="ghost"
              size="icon"
              className="size-8"
              aria-label={t("workflows:decision.event.removeMatch")}
              onClick={() => {
                setMatch(match.filter((_, i) => i !== index))
              }}
            >
              <X />
            </Button>
          </div>
        ))}
        <Button
          variant="outline"
          size="sm"
          className="justify-self-start"
          onClick={() => {
            setMatch([...match, ["", ""]])
          }}
        >
          <Plus /> {t("workflows:decision.event.addMatch")}
        </Button>
      </div>
      <Field
        label={t("workflows:decision.event.timeout")}
        htmlFor="event-timeout"
        hint={t("workflows:decision.event.timeoutHint", { max: MAX_WAIT_MINUTES })}
      >
        <Input
          id="event-timeout"
          type="number"
          min={1}
          max={MAX_WAIT_MINUTES}
          value={node.timeoutMinutes ?? ""}
          onChange={(e) => {
            const minutes = optionalNumber(e.target.value)
            set({
              timeoutMinutes:
                minutes === undefined
                  ? undefined
                  : Math.max(1, Math.min(MAX_WAIT_MINUTES, minutes)),
            })
          }}
        />
      </Field>
      <p className="text-xs text-muted-foreground">{t("workflows:decision.event.ports")}</p>
    </Section>
  )
}
