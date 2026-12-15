import { Input } from "@/components/ui/input"
import { PROJECTS_PLUGIN, useIsPluginActive } from "@/lib/plugin-features"
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select"
import { type TranslationKey, useTranslation } from "@/i18n"
import type { CompareOp, GraphOperand, GraphPredicate, Project, WorkflowGraph } from "@/lib/types"
import { Plus, X } from "lucide-react"
import { Button } from "@/components/ui/button"
import { ReferenceInput } from "@/components/variable-picker/reference-input"
import { LITERAL_TEXT } from "@/lib/literal-text"
import { useDecisionWorkflows } from "./decision-support"
import {
  MAX_PREDICATE_DEPTH,
  MAX_PREDICATE_LEAVES,
  OP_LABEL,
  predicateShape,
  TEXT_FIELD,
} from "./decision-model"

const OPS = Object.keys(OP_LABEL) as CompareOp[]

import type { Lookup } from "./describe"
import { upstream } from "./graph"
import { Field } from "./inspector-fields"
import { type OutputOption, outputOptions } from "./mapping"
import { OutputSelect } from "./mapping-editor"

const PREDICATES: { value: GraphPredicate["type"]; label: TranslationKey; v2?: true }[] = [
  { value: "succeeded", label: "workflows:inspector.condition.succeeded" },
  { value: "equals", label: "workflows:inspector.condition.equals" },
  { value: "notEmpty", label: "workflows:inspector.condition.notEmpty" },
  { value: "activeProject", label: "workflows:inspector.condition.activeProject" },
  // Graph format 2 (`Predicate::Compare` …): any variable, comparisons, and/or/not.
  { value: "compare", label: "workflows:condition.type.compare", v2: true },
  { value: "isEmpty", label: "workflows:condition.type.isEmpty", v2: true },
  { value: "all", label: "workflows:condition.type.all", v2: true },
  { value: "any", label: "workflows:condition.type.any", v2: true },
  { value: "not", label: "workflows:condition.type.not", v2: true },
]

/** One side of a comparison: a variable reference or a fixed value. */
function OperandField({
  id,
  label,
  operand,
  onChange,
}: {
  id: string
  label: string
  operand: GraphOperand
  onChange: (operand: GraphOperand) => void
}) {
  const { t } = useTranslation()
  const isReference = "reference" in operand
  return (
    <Field label={label} htmlFor={`${id}-input`}>
      <div className="grid grid-cols-[6.5rem_minmax(0,1fr)] gap-1">
        <Select
          value={isReference ? "reference" : "value"}
          onValueChange={(mode) => {
            onChange(mode === "reference" ? { reference: "" } : { value: "" })
          }}
        >
          <SelectTrigger
            className="w-full"
            aria-label={t("workflows:condition.operandKind", { side: label })}
          >
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value="reference">{t("workflows:condition.reference")}</SelectItem>
            <SelectItem value="value">{t("workflows:condition.value")}</SelectItem>
          </SelectContent>
        </Select>
        {isReference ? (
          <ReferenceInput
            kind={TEXT_FIELD}
            id={`${id}-input`}
            value={operand.reference}
            fieldLabel={label}
            placeholder="steps.task.output.value"
            onChange={(text) => {
              onChange({ reference: text.replace(/^\s*\{\{\s*|\s*\}\}\s*$/g, "") })
            }}
          />
        ) : (
          <Input
            {...LITERAL_TEXT}
            id={`${id}-input`}
            value={operand.value}
            onChange={(e) => {
              onChange({ value: e.target.value })
            }}
          />
        )}
      </div>
    </Field>
  )
}

/**
 * What a predicate tests (a Condition node, a conditional checklist item):
 * its kind and the earlier node, output, value or project it reads.
 */
export function PredicateFields({
  idPrefix,
  graph,
  nodeId,
  lookup,
  projects,
  predicate,
  onChange: set,
  depth = 1,
}: {
  idPrefix: string
  graph: WorkflowGraph
  nodeId: string
  lookup: Lookup
  projects: Project[]
  predicate: GraphPredicate
  onChange: (predicate: GraphPredicate) => void
  /** How deep this predicate is inside all/any/not (1: the top). */
  depth?: number
}) {
  const { t } = useTranslation()
  const projectsActive = useIsPluginActive(PROJECTS_PLUGIN)
  const decisions = useDecisionWorkflows()
  const outputs = outputOptions(graph, nodeId, lookup)
  const earlier = upstream(graph, nodeId)
  // "Active project is …" comes with the Projects plugin; a predicate that
  // has it keeps it (shown) while the plugin is off.
  const predicates = PREDICATES.filter(
    (p) =>
      (projectsActive || p.value !== "activeProject" || predicate.type === "activeProject") &&
      (!p.v2 || decisions || predicate.type === p.value) &&
      // and/or/not only while another level fits (`MAX_PREDICATE_DEPTH`).
      (!["all", "any", "not"].includes(p.value) ||
        depth < MAX_PREDICATE_DEPTH ||
        predicate.type === p.value),
  )
  const defaults = (type: GraphPredicate["type"]): GraphPredicate | null =>
    defaultPredicate(type, outputs, earlier, projects)
  return (
    <>
      <Field label={t("workflows:inspector.condition.check")} htmlFor={`${idPrefix}-type`}>
        <Select
          value={predicate.type}
          onValueChange={(type) => {
            const next = defaults(type as GraphPredicate["type"])
            if (next) set(next)
          }}
        >
          <SelectTrigger id={`${idPrefix}-type`} className="w-full">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {predicates.map((p) => (
              <SelectItem key={p.value} value={p.value} disabled={defaults(p.value) === null}>
                {t(p.label)}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      </Field>
      {predicate.type === "succeeded" && (
        <Field label={t("workflows:inspector.condition.node")} htmlFor={`${idPrefix}-node`}>
          <Select
            value={predicate.node}
            onValueChange={(id) => {
              set({ type: "succeeded", node: id })
            }}
          >
            <SelectTrigger id={`${idPrefix}-node`} className="w-full">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {[...new Set([...earlier, predicate.node])].map((id) => (
                <SelectItem key={id} value={id}>
                  {graph.nodes.find((n) => n.id === id)?.label || id}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </Field>
      )}
      {(predicate.type === "equals" || predicate.type === "notEmpty") && (
        <Field label={t("workflows:inspector.condition.output")} htmlFor={`${idPrefix}-reference`}>
          <OutputSelect
            id={`${idPrefix}-reference`}
            value={predicate.reference}
            options={outputs}
            onChange={(reference) => {
              set({ ...predicate, reference })
            }}
          />
        </Field>
      )}
      {predicate.type === "equals" && (
        <Field label={t("workflows:inspector.value")} htmlFor={`${idPrefix}-value`}>
          <Input
            {...LITERAL_TEXT}
            id={`${idPrefix}-value`}
            value={predicate.value}
            onChange={(e) => {
              set({ ...predicate, value: e.target.value })
            }}
          />
        </Field>
      )}
      {predicate.type === "compare" && (
        <>
          <OperandField
            id={`${idPrefix}-left`}
            label={t("workflows:condition.left")}
            operand={predicate.left}
            onChange={(left) => {
              set({ ...predicate, left })
            }}
          />
          <Field label={t("workflows:condition.op.label")} htmlFor={`${idPrefix}-op`}>
            <Select
              value={predicate.op}
              onValueChange={(op) => {
                set({ ...predicate, op: op as CompareOp })
              }}
            >
              <SelectTrigger id={`${idPrefix}-op`} className="w-full">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {OPS.map((op) => (
                  <SelectItem key={op} value={op}>
                    {t(OP_LABEL[op])}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </Field>
          <OperandField
            id={`${idPrefix}-right`}
            label={t("workflows:condition.right")}
            operand={predicate.right}
            onChange={(right) => {
              set({ ...predicate, right })
            }}
          />
          {["lt", "le", "gt", "ge"].includes(predicate.op) && (
            <p className="text-xs text-muted-foreground">{t("workflows:condition.numericHint")}</p>
          )}
          {predicate.op === "in" && (
            <p className="text-xs text-muted-foreground">{t("workflows:condition.inHint")}</p>
          )}
        </>
      )}
      {predicate.type === "isEmpty" && (
        <OperandField
          id={`${idPrefix}-operand`}
          label={t("workflows:condition.operand")}
          operand={predicate.operand}
          onChange={(operand) => {
            set({ type: "isEmpty", operand })
          }}
        />
      )}
      {(predicate.type === "all" || predicate.type === "any") && (
        <div
          className="grid gap-2 border-l-2 pl-2"
          role="group"
          aria-label={t(`workflows:condition.type.${predicate.type}`)}
        >
          {predicate.of.map((inner, index) => (
            <div key={index} className="grid gap-1.5">
              <PredicateFields
                idPrefix={`${idPrefix}-${String(index)}`}
                graph={graph}
                nodeId={nodeId}
                lookup={lookup}
                projects={projects}
                predicate={inner}
                depth={depth + 1}
                onChange={(next) => {
                  set({ ...predicate, of: predicate.of.map((p, i) => (i === index ? next : p)) })
                }}
              />
              <Button
                variant="ghost"
                size="sm"
                className="justify-self-start"
                disabled={predicate.of.length <= 1}
                onClick={() => {
                  set({ ...predicate, of: predicate.of.filter((_, i) => i !== index) })
                }}
              >
                <X /> {t("workflows:condition.removePart")}
              </Button>
            </div>
          ))}
          <Button
            variant="outline"
            size="sm"
            className="justify-self-start"
            disabled={predicateShape(predicate).leaves >= MAX_PREDICATE_LEAVES}
            onClick={() => {
              const next = defaults("succeeded")
              if (next) set({ ...predicate, of: [...predicate.of, next] })
            }}
          >
            <Plus /> {t("workflows:condition.addPart")}
          </Button>
        </div>
      )}
      {predicate.type === "not" && (
        <div
          className="grid gap-2 border-l-2 pl-2"
          role="group"
          aria-label={t("workflows:condition.type.not")}
        >
          <PredicateFields
            idPrefix={`${idPrefix}-not`}
            graph={graph}
            nodeId={nodeId}
            lookup={lookup}
            projects={projects}
            predicate={predicate.of}
            depth={depth + 1}
            onChange={(of) => {
              set({ type: "not", of })
            }}
          />
        </div>
      )}
      {predicate.type === "activeProject" && (
        <Field label={t("workflows:inspector.condition.project")} htmlFor={`${idPrefix}-project`}>
          <Select
            value={predicate.key || undefined}
            onValueChange={(key) => {
              set({ type: "activeProject", key })
            }}
          >
            <SelectTrigger id={`${idPrefix}-project`} className="w-full">
              <SelectValue placeholder={t("workflows:inspector.condition.chooseProject")} />
            </SelectTrigger>
            <SelectContent>
              {projects.map((p) => (
                <SelectItem key={p.id} value={p.key}>
                  {p.key} · {p.name}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </Field>
      )}
    </>
  )
}

/** A predicate of `type` with sensible first values, or `null` when nothing fits. */
export function defaultPredicate(
  type: GraphPredicate["type"],
  outputs: OutputOption[],
  earlier: string[],
  projects: Project[],
): GraphPredicate | null {
  const reference = outputs[0]?.reference
  switch (type) {
    case "succeeded":
      return { type, node: earlier.at(-1) ?? "start" }
    case "equals":
      return reference ? { type, reference, value: "" } : null
    case "notEmpty":
      return reference ? { type, reference } : null
    case "activeProject":
      return { type, key: projects[0]?.key ?? "" }
    case "compare":
      return {
        type,
        left: {
          reference: reference ? `steps.${reference.node}.output.${reference.output}` : "",
        },
        op: "eq",
        right: { value: "" },
      }
    case "isEmpty":
      return {
        type,
        operand: {
          reference: reference ? `steps.${reference.node}.output.${reference.output}` : "",
        },
      }
    case "all":
    case "any":
      return { type, of: [{ type: "succeeded", node: earlier.at(-1) ?? "start" }] }
    case "not":
      return { type, of: { type: "succeeded", node: earlier.at(-1) ?? "start" } }
  }
}
