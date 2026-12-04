import { NeedsConfiguration } from "@/components/needs-configuration"
import { isIncompleteIssue, missingParameters } from "@/lib/action-completeness"
import { CircleAlert, Trash2, TriangleAlert } from "lucide-react"

import { ParameterField } from "@/components/parameter-field"
import { Button } from "@/components/ui/button"
import { Input } from "@/components/ui/input"
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select"
import { Trans, useTranslation } from "@/i18n"
import { initialValue, isUnset } from "@/lib/parameters"
import type {
  ErrorPolicy,
  GraphIssue,
  GraphMapping,
  GraphNode,
  ParameterSpec,
  Project,
  StateMachine,
  ValueKind,
  WorkflowGraph,
} from "@/lib/types"

import { FLOW_DESCRIPTION, FLOW_TITLE } from "./catalog"
import { Field, Section } from "./inspector-fields"
import { InteractiveEditor } from "./inspector-interactive"
import { DynamicChoiceEditor, WaitEventEditor } from "./inspector-decision"
import { BuildUrlEditor, CommandEditor, ConfirmFields } from "./inspector-command"
import { TransitionEditor } from "./states-editor"
import { useDecisionWorkflows } from "./decision-support"
import { PredicateFields } from "./predicate-fields"
import type { NodeRun } from "./node-view"
import { NodeRunReport } from "./run-panel"
import { type Lookup, actionOf, formatMs } from "./describe"
import { MappingEditor } from "./mapping-editor"
import { issueHint } from "./problems"
import { VARIABLE_PICKER } from "./variable-reference"
import {
  type OutputOption,
  VALUE_KIND_LABEL,
  outputOptions,
  parameterKindOf,
  referenceProblem,
} from "./mapping"
import { NodeDocumentation } from "./node-docs"
import { DEFAULT_CALL_TIMEOUT_MS, MAX_DELAY_MS, MAX_LOOP_ITERATIONS, MAX_RETRIES } from "./graph"
import { supportsContext } from "@/lib/action-context"
import { contextReason } from "@/lib/action-context-text"

export function IssueList({
  issues,
  parameterLabel,
}: {
  issues: GraphIssue[]
  /** The display label of a parameter of the node's action, by key. */
  parameterLabel?: (key: string) => string | undefined
}) {
  const { t } = useTranslation()
  if (issues.length === 0) return null
  // A required parameter without a value: said from the issue's code and
  // parameter, in the window's language; other issues keep their text.
  const text = (issue: GraphIssue) =>
    isIncompleteIssue(issue) && issue.parameter
      ? t("actions:completeness.missing", {
          parameters: parameterLabel?.(issue.parameter) ?? issue.parameter,
        })
      : issue.message
  return (
    <ul className="grid gap-1.5" aria-label={t("workflows:inspector.problems")}>
      {issues.map((issue, index) => (
        <li key={index} className="flex gap-1.5 text-xs">
          {issue.severity === "error" ? (
            <CircleAlert className="mt-0.5 size-3.5 shrink-0 text-destructive" aria-hidden />
          ) : (
            <TriangleAlert
              className="mt-0.5 size-3.5 shrink-0 text-amber-600 dark:text-amber-400"
              aria-hidden
            />
          )}
          <span>
            {issue.node && <span className="font-mono">{issue.node}: </span>}
            {text(issue)}
            {issueHint(issue) && (
              <span className="block text-muted-foreground">{issueHint(issue)}</span>
            )}
          </span>
        </li>
      ))}
    </ul>
  )
}

type Change = (change: (node: GraphNode) => GraphNode) => void

export interface InspectorProps {
  graph: WorkflowGraph
  node: GraphNode
  issues: GraphIssue[]
  lookup: Lookup
  projects: Project[]
  /** Other workflows a loop or sub-workflow can run. */
  loopTargets: { id: string; name: string }[]
  onChange: Change
  /**
   * Changes the graph as a whole in one step (a choice option removed or
   * moved takes its connection along). Without it, only the node changes.
   */
  onGraphChange?: (update: (graph: WorkflowGraph) => WorkflowGraph) => void
  onDelete: () => void
  /** The node in the run shown on the canvas. */
  run?: NodeRun
  /** Outputs of the shown run per node, for mapping previews. */
  values?: Record<string, Record<string, string>>
  /** The workflow's business states, for Transition nodes. */
  states?: StateMachine
}

function StopEditor({ node, onChange }: InspectorProps) {
  const { t } = useTranslation()
  const decisions = useDecisionWorkflows()
  if (node.type !== "stop") return null
  // An outcome and a message need graph format 2: offered with an agent
  // that runs it, and kept (shown) when the node has them.
  if (!decisions && !node.outcome && !node.message) return null
  return (
    <Section title={t("workflows:node.title.stop")}>
      <Field label={t("workflows:decision.stop.outcome")} htmlFor="stop-outcome">
        <Select
          value={node.outcome ?? "succeeded"}
          onValueChange={(outcome) => {
            onChange((n) =>
              n.type === "stop"
                ? { ...n, outcome: outcome === "failed" ? "failed" : undefined }
                : n,
            )
          }}
        >
          <SelectTrigger id="stop-outcome" className="w-full">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value="succeeded">{t("workflows:decision.stop.succeeded")}</SelectItem>
            <SelectItem value="failed">{t("workflows:decision.stop.failed")}</SelectItem>
          </SelectContent>
        </Select>
      </Field>
      <Field label={t("workflows:decision.stop.message")} htmlFor="stop-message">
        <Input
          id="stop-message"
          value={node.message ?? ""}
          maxLength={500}
          onChange={(e) => {
            const message = e.target.value
            onChange((n) => (n.type === "stop" ? { ...n, message: message || undefined } : n))
          }}
        />
      </Field>
    </Section>
  )
}

/** Configuration of the selected node. */
export function NodeInspector(props: InspectorProps) {
  const { t } = useTranslation()
  const { node, issues, onChange, onDelete } = props
  return (
    <div className="grid grid-cols-[minmax(0,1fr)]">
      <div className="grid grid-cols-[minmax(0,1fr)] gap-3 px-4 py-3">
        <div className="flex items-start gap-2">
          <div className="grid flex-1 gap-0.5">
            <h2 className="text-sm font-semibold">{t(FLOW_TITLE[node.type])}</h2>
            <p className="text-xs text-muted-foreground">{t(FLOW_DESCRIPTION[node.type])}</p>
          </div>
          {node.type !== "trigger" && (
            <Button
              variant="ghost"
              size="icon"
              className="size-7"
              onClick={onDelete}
              aria-label={t("workflows:inspector.deleteNode")}
            >
              <Trash2 />
            </Button>
          )}
        </div>
        <Field label={t("workflows:inspector.label")} htmlFor="node-label">
          <Input
            id="node-label"
            value={node.label ?? ""}
            placeholder={t("workflows:inspector.labelPlaceholder")}
            onChange={(e) => {
              const label = e.target.value
              onChange((n) => ({ ...n, label: label || undefined }))
            }}
          />
        </Field>
        <Field label={t("workflows:inspector.nodeId")} hint={t("workflows:inspector.nodeIdHint")}>
          <code className="rounded bg-muted px-2 py-1 font-mono text-xs">{node.id}</code>
        </Field>
        <IssueList
          issues={issues}
          parameterLabel={(key) =>
            actionOf(node, props.lookup).type?.parameters.find((p) => p.key === key)?.label
          }
        />
      </div>
      {props.run && <NodeRunReport run={props.run} />}
      <KindEditor {...props} />
    </div>
  )
}

function KindEditor(props: InspectorProps) {
  const { t } = useTranslation()
  const { node, onChange } = props
  switch (node.type) {
    case "action":
      return <ActionEditor {...props} />
    case "condition":
      return <ConditionEditor {...props} />
    case "call":
      return <CallEditor {...props} />
    case "output":
      return <OutputEditor {...props} />
    case "setVariable":
      return <SetVariableEditor {...props} />
    case "question":
    case "checklist":
    case "wait":
      return <InteractiveEditor {...props} />
    case "dynamicChoice":
      return <DynamicChoiceEditor {...props} />
    case "command":
    case "terminal":
      return <CommandEditor {...props} />
    case "buildUrl":
      return <BuildUrlEditor {...props} />
    case "waitEvent":
      return <WaitEventEditor {...props} />
    case "transition":
      return <TransitionEditor {...props} />
    case "stop":
      return <StopEditor {...props} />
    case "loop":
      return (
        <Section title={t("workflows:node.title.loop")}>
          <Field label={t("workflows:inspector.workflow")} htmlFor="loop-workflow">
            <Select
              value={node.workflow}
              onValueChange={(workflow) => {
                onChange((n) => (n.type === "loop" ? { ...n, workflow } : n))
              }}
            >
              <SelectTrigger id="loop-workflow" className="w-full">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {props.loopTargets.map((w) => (
                  <SelectItem key={w.id} value={w.id}>
                    {w.name}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </Field>
          <Field
            label={t("workflows:inspector.loop.times")}
            htmlFor="loop-times"
            hint={t("workflows:inspector.loop.timesHint", { max: MAX_LOOP_ITERATIONS })}
          >
            <Input
              id="loop-times"
              type="number"
              min={1}
              max={MAX_LOOP_ITERATIONS}
              value={node.times}
              onChange={(e) => {
                const times = Math.trunc(Number(e.target.value))
                onChange((n) => (n.type === "loop" ? { ...n, times } : n))
              }}
            />
          </Field>
        </Section>
      )
    case "delay":
      return (
        <Section title={t("workflows:node.title.delay")}>
          <Field
            label={t("workflows:inspector.delay.seconds")}
            htmlFor="delay-seconds"
            hint={t("workflows:inspector.delay.hint", {
              duration: formatMs(node.ms, t),
              count: MAX_DELAY_MS / 60000,
            })}
          >
            <Input
              id="delay-seconds"
              type="number"
              min={0}
              step={0.5}
              max={MAX_DELAY_MS / 1000}
              value={node.ms / 1000}
              onChange={(e) => {
                const ms = Math.max(0, Math.round(Number(e.target.value) * 1000))
                onChange((n) => (n.type === "delay" ? { ...n, ms } : n))
              }}
            />
          </Field>
        </Section>
      )
    default:
      return null
  }
}

type ParameterMode = "action" | "fixed" | "mapped"

function parameterMode(node: GraphNode & { type: "action" }, key: string): ParameterMode {
  if (node.mappings?.[key]) return "mapped"
  if (node.overrides?.[key]) return "fixed"
  return "action"
}

function setParameterMode(
  node: GraphNode & { type: "action" },
  spec: ParameterSpec,
  mode: ParameterMode,
  fallback: GraphMapping,
): GraphNode {
  const without = <T,>(values: Record<string, T> | undefined) =>
    Object.fromEntries(Object.entries(values ?? {}).filter(([key]) => key !== spec.key))
  const overrides = without(node.overrides)
  const mappings = without(node.mappings)
  if (mode === "fixed") overrides[spec.key] = initialValue(spec)
  if (mode === "mapped") mappings[spec.key] = fallback
  return { ...node, overrides, mappings }
}

function ActionEditor({ graph, node, lookup, projects, values, onChange }: InspectorProps) {
  const { t } = useTranslation()
  const decisions = useDecisionWorkflows()
  if (node.type !== "action") return null
  const { action, type } = actionOf(node, lookup)
  // A saved node whose action does not work in a workflow: kept as saved,
  // marked (deleting the node is the builder's own command).
  const asNode = type ? supportsContext(type, "workflow") : true
  const notHere = asNode === true ? null : asNode
  const outputs = outputOptions(graph, node.id, lookup)
  const spec = type?.node
  // What the node still needs: its action's values with the node's fixed
  // ones; a parameter filled by a mapping is not missing.
  const missing = type
    ? missingParameters(type, { ...(action?.parameters ?? {}), ...(node.overrides ?? {}) }).filter(
        (key) => !node.mappings?.[key],
      )
    : []
  const policy: ErrorPolicy = node.policy
  const setPolicy = (change: Partial<ErrorPolicy>) => {
    onChange((n) => (n.type === "action" ? { ...n, policy: { ...n.policy, ...change } } : n))
  }
  return (
    <>
      <Section title={t("workflows:node.title.action")}>
        <Field label={t("workflows:node.title.action")} htmlFor="node-action">
          <Select
            value={action ? node.action : undefined}
            onValueChange={(id) => {
              onChange((n) =>
                n.type === "action" ? { ...n, action: id, overrides: {}, mappings: {} } : n,
              )
            }}
          >
            <SelectTrigger id="node-action" className="w-full">
              <SelectValue placeholder={t("workflows:node.actionGone")} />
            </SelectTrigger>
            <SelectContent>
              {/* What works as a node, and the node's own action whatever it is. */}
              {lookup.actions
                .filter((a) => {
                  if (a.id === node.action) return true
                  const candidate = lookup.types.find((t) => t.id === a.actionType)
                  return !candidate || supportsContext(candidate, "workflow") === true
                })
                .map((a) => (
                  <SelectItem key={a.id} value={a.id}>
                    {a.name}
                  </SelectItem>
                ))}
            </SelectContent>
          </Select>
        </Field>
        {type?.description && <p className="text-xs text-muted-foreground">{type.description}</p>}
        {notHere && (
          <p className="text-xs text-destructive" role="note" data-slot="node-not-here">
            <span className="font-medium">{t("editor:context.notHere")}.</span>{" "}
            {contextReason(notHere)} {t("editor:context.kept")}
          </p>
        )}
      </Section>
      {type && type.parameters.length > 0 && (
        <Section title={t("workflows:inspector.parameters")}>
          {missing.length > 0 && (
            <NeedsConfiguration name={action?.name ?? type.name} className="w-fit" />
          )}
          {type.parameters.map((parameter) => {
            const mode = parameterMode(node, parameter.key)
            const lacking = missing.includes(parameter.key)
            // A resource comes only from a variable that holds one.
            const resource = parameter.kind.type === "resource"
            const first = outputs[0]?.reference
            const fallback: GraphMapping = resource
              ? { type: "variable", reference: "" }
              : first
                ? { type: "output", reference: first }
                : { type: "template", template: "" }
            const mapping = node.mappings?.[parameter.key]
            return (
              <div
                key={parameter.key}
                className="grid grid-cols-[minmax(0,1fr)] gap-2 rounded-md border p-2.5"
              >
                <div className="flex items-center gap-2">
                  <span className="flex-1 text-xs font-medium">
                    {parameter.label}
                    {parameter.required && <span className="text-destructive">*</span>}
                  </span>
                  <Select
                    value={mode}
                    onValueChange={(value) => {
                      onChange((n) =>
                        n.type === "action"
                          ? setParameterMode(n, parameter, value as ParameterMode, fallback)
                          : n,
                      )
                    }}
                  >
                    <SelectTrigger
                      className="h-7 w-36 text-xs"
                      aria-label={t("workflows:inspector.source", { label: parameter.label })}
                    >
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      <SelectItem value="action">{t("workflows:inspector.mode.action")}</SelectItem>
                      <SelectItem value="fixed">{t("workflows:inspector.mode.fixed")}</SelectItem>
                      <SelectItem value="mapped">{t("workflows:inspector.mode.mapped")}</SelectItem>
                    </SelectContent>
                  </Select>
                </div>
                {mode === "fixed" && (
                  <ParameterField
                    spec={{ ...parameter, label: t("workflows:inspector.value") }}
                    value={node.overrides?.[parameter.key] ?? initialValue(parameter)}
                    projects={projects}
                    onChange={(value) => {
                      // Emptied: no fixed value; the action's own applies.
                      onChange((n) => {
                        if (n.type !== "action") return n
                        const overrides = Object.fromEntries(
                          Object.entries(n.overrides ?? {}).filter(
                            ([key]) => key !== parameter.key,
                          ),
                        )
                        return isUnset(parameter, value)
                          ? { ...n, overrides }
                          : { ...n, overrides: { ...overrides, [parameter.key]: value } }
                      })
                    }}
                  />
                )}
                {lacking && (
                  <p className="text-xs text-destructive" data-slot="field-error">
                    {t("actions:completeness.fieldRequired")}
                  </p>
                )}
                {mode === "mapped" && mapping && (
                  <MappingEditor
                    id={`mapping-${parameter.key}`}
                    picker={VARIABLE_PICKER}
                    mapping={mapping}
                    parameter={parameter}
                    outputs={outputs}
                    values={values}
                    problem={(reference) => referenceProblem(graph, node.id, reference, lookup)}
                    onChange={(next) => {
                      onChange((n) =>
                        n.type === "action"
                          ? { ...n, mappings: { ...n.mappings, [parameter.key]: next } }
                          : n,
                      )
                    }}
                  />
                )}
              </div>
            )
          })}
        </Section>
      )}
      <Section title={t("workflows:inspector.failure.title")}>
        <Field
          label={t("workflows:inspector.failure.whenAction")}
          htmlFor="node-on-error"
          hint={t("workflows:inspector.failure.actionHint")}
        >
          <Select
            value={policy.onError}
            onValueChange={(value) => {
              setPolicy({ onError: value as ErrorPolicy["onError"] })
            }}
          >
            <SelectTrigger id="node-on-error" className="w-full">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="stop">{t("workflows:inspector.failure.stop")}</SelectItem>
              <SelectItem value="continue">{t("workflows:inspector.failure.continue")}</SelectItem>
              {(decisions || policy.onError === "ask") && (
                <SelectItem value="ask">{t("workflows:inspector.failure.ask")}</SelectItem>
              )}
            </SelectContent>
          </Select>
        </Field>
        {(decisions || node.confirm) && (
          <ConfirmFields
            id="node"
            prompt={node.confirm?.prompt}
            defaultPrompt={t("workflows:decision.confirm.actionDefault", {
              action: action?.name ?? "",
            })}
            onChange={(prompt) => {
              onChange((n) =>
                n.type === "action"
                  ? { ...n, confirm: prompt === undefined ? undefined : { prompt } }
                  : n,
              )
            }}
          />
        )}
        <div className="grid grid-cols-2 gap-2">
          <Field
            label={t("workflows:inspector.failure.retries")}
            htmlFor="node-retries"
            hint={
              spec?.retrySafe
                ? t("workflows:inspector.failure.retriesHint", { max: MAX_RETRIES })
                : t("workflows:inspector.failure.notRetrySafe")
            }
          >
            <Input
              id="node-retries"
              type="number"
              min={0}
              max={MAX_RETRIES}
              disabled={!spec?.retrySafe}
              value={policy.retry.attempts}
              onChange={(e) => {
                setPolicy({
                  retry: { ...policy.retry, attempts: Math.trunc(Number(e.target.value)) },
                })
              }}
            />
          </Field>
          <Field
            label={t("workflows:inspector.failure.backoff")}
            htmlFor="node-backoff"
            hint={t("workflows:inspector.failure.backoffHint")}
          >
            <Input
              id="node-backoff"
              type="number"
              min={0}
              step={100}
              disabled={!spec?.retrySafe || policy.retry.attempts === 0}
              value={policy.retry.backoffMs}
              onChange={(e) => {
                setPolicy({
                  retry: {
                    ...policy.retry,
                    backoffMs: Math.max(0, Math.trunc(Number(e.target.value))),
                  },
                })
              }}
            />
          </Field>
        </div>
        <Field
          label={t("workflows:inspector.failure.timeout")}
          htmlFor="node-timeout"
          hint={t(
            spec?.cancellable
              ? "workflows:inspector.failure.timeoutCancellable"
              : "workflows:inspector.failure.timeoutNotCancellable",
            { duration: formatMs(spec?.timeoutMs ?? 30000, t) },
          )}
        >
          <Input
            id="node-timeout"
            type="number"
            min={1}
            placeholder={String((spec?.timeoutMs ?? 30000) / 1000)}
            value={policy.timeoutMs === undefined ? "" : policy.timeoutMs / 1000}
            onChange={(e) => {
              const text = e.target.value
              setPolicy({
                timeoutMs: text === "" ? undefined : Math.max(1, Math.round(Number(text) * 1000)),
              })
            }}
          />
        </Field>
      </Section>
      {spec && spec.outputs.length > 0 && (
        <Section title={t("workflows:node.title.output")}>
          <ul className="grid gap-1 text-xs">
            {spec.outputs.map((output) => (
              <li key={output.key} className="flex gap-2">
                <code className="font-mono">{output.key}</code>
                <span className="flex-1 text-muted-foreground">{output.label}</span>
                <span className="text-muted-foreground">{VALUE_KIND_LABEL[output.kind]}</span>
              </li>
            ))}
          </ul>
        </Section>
      )}
      {type && <NodeDocumentation type={type} lookup={lookup} />}
    </>
  )
}

function ConditionEditor({ graph, node, lookup, projects, onChange }: InspectorProps) {
  const { t } = useTranslation()
  if (node.type !== "condition") return null
  return (
    <Section title={t("workflows:node.title.condition")}>
      <PredicateFields
        idPrefix="condition"
        graph={graph}
        nodeId={node.id}
        lookup={lookup}
        projects={projects}
        predicate={node.predicate}
        onChange={(predicate) => {
          onChange((n) => (n.type === "condition" ? { ...n, predicate } : n))
        }}
      />
      <p className="text-xs text-muted-foreground">{t("workflows:inspector.condition.hint")}</p>
    </Section>
  )
}

/** One value from earlier nodes for an input or output, or none. */
function ValueRow({
  id,
  label,
  kind,
  required,
  sensitive,
  fallbackText,
  mapping,
  outputs,
  graph,
  node,
  lookup,
  values,
  onChange,
}: {
  id: string
  label: string
  kind: ValueKind
  required?: boolean
  sensitive?: boolean
  /** What happens without a value. */
  fallbackText: string
  mapping: GraphMapping | undefined
  outputs: OutputOption[]
  graph: WorkflowGraph
  node: GraphNode
  lookup: Lookup
  values?: Record<string, Record<string, string>>
  onChange: (mapping: GraphMapping | undefined) => void
}) {
  const { t } = useTranslation()
  const first = outputs[0]?.reference
  const fallback: GraphMapping = first
    ? { type: "output", reference: first }
    : { type: "template", template: "" }
  const parameter: ParameterSpec = {
    key: id,
    label,
    kind: parameterKindOf(kind),
    required: Boolean(required),
  }
  return (
    <div className="grid grid-cols-[minmax(0,1fr)] gap-2 rounded-md border p-2.5">
      <div className="flex items-center gap-2">
        <span className="flex-1 text-xs font-medium">
          {label}
          <span className="font-normal text-muted-foreground">
            {" "}
            · {VALUE_KIND_LABEL[kind]}
            {required ? ` · ${t("workflows:inspector.valueRow.required")}` : ""}
            {sensitive ? ` · ${t("workflows:inspector.valueRow.sensitive")}` : ""}
          </span>
        </span>
        <Select
          value={mapping ? "mapped" : "unset"}
          onValueChange={(mode) => {
            onChange(mode === "mapped" ? fallback : undefined)
          }}
        >
          <SelectTrigger
            className="h-7 w-36 text-xs"
            aria-label={t("workflows:inspector.source", { label })}
          >
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value="unset">{t("workflows:inspector.valueRow.none")}</SelectItem>
            <SelectItem value="mapped">{t("workflows:inspector.mode.mapped")}</SelectItem>
          </SelectContent>
        </Select>
      </div>
      {mapping ? (
        <MappingEditor
          id={`value-${id}`}
          picker={VARIABLE_PICKER}
          mapping={mapping}
          parameter={parameter}
          outputs={outputs}
          values={values}
          problem={(reference) => referenceProblem(graph, node.id, reference, lookup)}
          onChange={onChange}
        />
      ) : (
        <p className={required ? "text-xs text-destructive" : "text-xs text-muted-foreground"}>
          {required ? t("workflows:inspector.valueRow.needsValue") : fallbackText}
        </p>
      )}
    </div>
  )
}

function withValue(
  values: Record<string, GraphMapping> | undefined,
  key: string,
  mapping: GraphMapping | undefined,
): Record<string, GraphMapping> {
  const next = Object.fromEntries(Object.entries(values ?? {}).filter(([k]) => k !== key))
  if (mapping) next[key] = mapping
  return next
}

/** A sub-workflow: the workflow it runs, its inputs and failure handling. */
function CallEditor({ graph, node, lookup, values, loopTargets, onChange }: InspectorProps) {
  const { t } = useTranslation()
  const decisions = useDecisionWorkflows()
  if (node.type !== "call") return null
  const callee = lookup.workflows.find((w) => w.id === node.workflow)
  const outputs = outputOptions(graph, node.id, lookup)
  const policy = node.policy
  const setPolicy = (change: Partial<ErrorPolicy>) => {
    onChange((n) => (n.type === "call" ? { ...n, policy: { ...n.policy, ...change } } : n))
  }
  const declared = callee?.inputs ?? []
  const unknown = Object.keys(node.inputs ?? {}).filter(
    (key) => !declared.some((input) => input.key === key),
  )
  return (
    <>
      <Section title={t("workflows:node.title.call")}>
        <Field
          label={t("workflows:inspector.workflow")}
          htmlFor="call-workflow"
          hint={t("workflows:inspector.call.hint")}
        >
          <Select
            value={callee ? node.workflow : undefined}
            onValueChange={(workflow) => {
              onChange((n) => (n.type === "call" ? { ...n, workflow, inputs: {} } : n))
            }}
          >
            <SelectTrigger id="call-workflow" className="w-full">
              <SelectValue placeholder={t("workflows:inspector.call.gone")} />
            </SelectTrigger>
            <SelectContent>
              {loopTargets.map((w) => (
                <SelectItem key={w.id} value={w.id}>
                  {w.name}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </Field>
        {callee?.description && (
          <p className="text-xs text-muted-foreground">{callee.description}</p>
        )}
      </Section>
      {callee && (
        <Section title={t("workflows:inspector.call.inputs")}>
          {declared.length === 0 && (
            <p className="text-xs text-muted-foreground">
              {t("workflows:inspector.call.noInputs", { name: callee.name })}
            </p>
          )}
          {declared.map((input) => (
            <ValueRow
              key={input.key}
              id={input.key}
              label={input.label || input.key}
              kind={input.kind}
              required={input.required}
              sensitive={input.sensitive}
              fallbackText={
                input.default !== undefined
                  ? t("workflows:inspector.call.usesDefault", { value: input.default })
                  : t("workflows:inspector.call.notSet")
              }
              mapping={node.inputs?.[input.key]}
              outputs={outputs}
              graph={graph}
              node={node}
              lookup={lookup}
              values={values}
              onChange={(mapping) => {
                onChange((n) =>
                  n.type === "call" ? { ...n, inputs: withValue(n.inputs, input.key, mapping) } : n,
                )
              }}
            />
          ))}
          {unknown.map((key) => (
            <div key={key} className="flex items-center gap-2 text-xs text-destructive">
              <span className="flex-1">
                <Trans
                  i18nKey="workflows:inspector.call.unknownInput"
                  values={{ key, workflow: callee.name }}
                  components={{ code: <code className="font-mono" /> }}
                />
              </span>
              <Button
                variant="ghost"
                size="sm"
                className="h-6 px-1.5 text-xs"
                onClick={() => {
                  onChange((n) =>
                    n.type === "call" ? { ...n, inputs: withValue(n.inputs, key, undefined) } : n,
                  )
                }}
              >
                {t("workflows:inspector.call.remove")}
              </Button>
            </div>
          ))}
        </Section>
      )}
      <Section title={t("workflows:inspector.failure.title")}>
        <Field
          label={t("workflows:inspector.failure.whenCall")}
          htmlFor="call-on-error"
          hint={t("workflows:inspector.failure.callHint")}
        >
          <Select
            value={policy.onError}
            onValueChange={(value) => {
              setPolicy({ onError: value as ErrorPolicy["onError"] })
            }}
          >
            <SelectTrigger id="call-on-error" className="w-full">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="stop">{t("workflows:inspector.failure.stop")}</SelectItem>
              <SelectItem value="continue">{t("workflows:inspector.failure.continue")}</SelectItem>
              {(decisions || policy.onError === "ask") && (
                <SelectItem value="ask">{t("workflows:inspector.failure.ask")}</SelectItem>
              )}
            </SelectContent>
          </Select>
        </Field>
        <Field
          label={t("workflows:inspector.failure.timeout")}
          htmlFor="call-timeout"
          hint={t("workflows:inspector.failure.callTimeoutHint", {
            duration: formatMs(DEFAULT_CALL_TIMEOUT_MS, t),
          })}
        >
          <Input
            id="call-timeout"
            type="number"
            min={1}
            placeholder={String(DEFAULT_CALL_TIMEOUT_MS / 1000)}
            value={policy.timeoutMs === undefined ? "" : policy.timeoutMs / 1000}
            onChange={(e) => {
              const text = e.target.value
              setPolicy({
                timeoutMs: text === "" ? undefined : Math.max(1, Math.round(Number(text) * 1000)),
              })
            }}
          />
        </Field>
      </Section>
      {callee && (
        <Section title={t("workflows:node.title.output")}>
          {(callee.outputs ?? []).length === 0 ? (
            <p className="text-xs text-muted-foreground">
              {t("workflows:inspector.call.noOutputs", { name: callee.name })}
            </p>
          ) : (
            <ul className="grid gap-1 text-xs" aria-label={t("workflows:inspector.call.outputs")}>
              {(callee.outputs ?? []).map((output) => (
                <li key={output.key} className="flex gap-2">
                  <code className="font-mono">{output.key}</code>
                  <span className="flex-1 text-muted-foreground">
                    {output.label || output.key}
                    {output.sensitive ? ` · ${t("workflows:inspector.docs.notKept")}` : ""}
                  </span>
                  <span className="text-muted-foreground">{VALUE_KIND_LABEL[output.kind]}</span>
                </li>
              ))}
            </ul>
          )}
        </Section>
      )}
    </>
  )
}

/** An Output node: values of the open workflow's declared outputs. */
function OutputEditor({ graph, node, lookup, values, onChange }: InspectorProps) {
  const { t } = useTranslation()
  if (node.type !== "output") return null
  const declared = lookup.outputs ?? []
  const outputs = outputOptions(graph, node.id, lookup)
  return (
    <Section title={t("workflows:node.title.output")}>
      {declared.length === 0 && (
        <p className="text-xs text-muted-foreground">{t("workflows:inspector.output.none")}</p>
      )}
      {declared.map((output) => (
        <ValueRow
          key={output.key}
          id={output.key}
          label={output.label || output.key}
          kind={output.kind}
          sensitive={output.sensitive}
          fallbackText={t("workflows:inspector.output.notSet")}
          mapping={node.values?.[output.key]}
          outputs={outputs}
          graph={graph}
          node={node}
          lookup={lookup}
          values={values}
          onChange={(mapping) => {
            onChange((n) =>
              n.type === "output" ? { ...n, values: withValue(n.values, output.key, mapping) } : n,
            )
          }}
        />
      ))}
      <p className="text-xs text-muted-foreground">{t("workflows:inspector.output.hint")}</p>
    </Section>
  )
}

/** A Set variable node: new values of the open workflow's variables. */
function SetVariableEditor({ graph, node, lookup, values, onChange }: InspectorProps) {
  const { t } = useTranslation()
  if (node.type !== "setVariable") return null
  const declared = lookup.variables ?? []
  const outputs = outputOptions(graph, node.id, lookup)
  return (
    <Section title={t("workflows:inspector.variables.title")}>
      {declared.length === 0 && (
        <p className="text-xs text-muted-foreground">{t("workflows:inspector.variables.none")}</p>
      )}
      {declared.map((variable) => (
        <ValueRow
          key={variable.key}
          id={`variable-${variable.key}`}
          label={variable.label || variable.key}
          kind={variable.kind}
          sensitive={variable.sensitive}
          fallbackText={t("workflows:inspector.variables.notChanged")}
          mapping={node.values?.[variable.key]}
          outputs={outputs}
          graph={graph}
          node={node}
          lookup={lookup}
          values={values}
          onChange={(mapping) => {
            onChange((n) =>
              n.type === "setVariable"
                ? { ...n, values: withValue(n.values, variable.key, mapping) }
                : n,
            )
          }}
        />
      ))}
      <p className="text-xs text-muted-foreground">{t("workflows:inspector.variables.hint")}</p>
    </Section>
  )
}
