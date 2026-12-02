import type { TFunction } from "i18next"

import { type TranslationKey, currentLanguage, i18n } from "@/i18n"
import { formatNumber } from "@/i18n/format"
import type {
  ActionInstance,
  ActionType,
  GraphMapping,
  GraphNode,
  GraphOperand,
  GraphPredicate,
  ModuleInfo,
  StateMachine,
  ValueKind,
  Workflow,
  WorkflowGraph,
  WorkflowInput,
  WorkflowOutput,
  WorkflowTrigger,
  WorkflowVariable,
} from "@/lib/types"

import { FLOW_TITLE } from "./catalog"
import { OP_LABEL } from "./decision-model"
import { VARIABLES_NODE, upstream } from "./graph"
import { triggersSummary } from "./trigger-model"

export interface Lookup {
  actions: ActionInstance[]
  types: ActionType[]
  workflows: Workflow[]
  projects: { key: string; name: string }[]
  /** The module registry, for node documentation. */
  modules?: ModuleInfo[]
  /** The open workflow's declared inputs: outputs of its start node. */
  inputs?: WorkflowInput[]
  /** The open workflow's declared outputs, set by its Output nodes. */
  outputs?: WorkflowOutput[]
  /** The open workflow's variables, readable as `steps.vars.output.<key>`. */
  variables?: WorkflowVariable[]
  /** The open workflow's triggers, shown on its start node. */
  triggers?: WorkflowTrigger[]
  triggersPaused?: boolean
  /** The open workflow's business states, for Transition nodes. */
  states?: StateMachine
}

/** The program of a command mapping, as far as it is literal (its first line). */
export function commandProgram(command: GraphMapping): string {
  if (command.type === "template") return command.template.split("\n")[0]?.trim() ?? ""
  if (command.type === "variable") return `{{ ${command.reference} }}`
  return `${command.reference.node}.${command.reference.output}`
}

/** An output a node provides to later nodes. */
export interface NodeOutput {
  key: string
  label: string
  kind: ValueKind
  sensitive?: boolean
}

/**
 * What a node provides to later nodes, mirroring the engine's validation:
 * an action its type's declared outputs, the start node the workflow's
 * inputs, a sub-workflow the called workflow's declared outputs.
 */
export function nodeOutputs(node: GraphNode, lookup: Lookup): NodeOutput[] {
  const named = (values: { key: string; label?: string; kind: ValueKind; sensitive?: boolean }[]) =>
    values.map((v) => ({ ...v, label: v.label || v.key }))
  switch (node.type) {
    case "action":
      return actionOf(node, lookup).type?.node?.outputs ?? []
    case "trigger":
      return named(lookup.inputs ?? [])
    case "call":
      return named(lookup.workflows.find((w) => w.id === node.workflow)?.outputs ?? [])
    case "question":
    case "checklist":
      return interactiveOutputs(node)
    case "dynamicChoice":
    case "command":
    case "terminal":
    case "buildUrl":
    case "waitEvent":
      return decisionOutputs(node)
    default:
      return []
  }
}

/** The words of the decision nodes' outputs. */
const DECISION_OUTPUT = {
  value: "workflows:decision.outputs.value",
  label: "workflows:decision.outputs.label",
  description: "workflows:decision.outputs.description",
  group: "workflows:decision.outputs.group",
  values: "workflows:decision.outputs.values",
  count: "workflows:decision.outputs.count",
  exitCode: "workflows:decision.outputs.exitCode",
  stdout: "workflows:decision.outputs.stdout",
  stderr: "workflows:decision.outputs.stderr",
  truncated: "workflows:decision.outputs.truncated",
  timedOut: "workflows:decision.outputs.timedOut",
  durationMs: "workflows:decision.outputs.durationMs",
  ended: "workflows:decision.outputs.ended",
  errorCode: "workflows:decision.outputs.errorCode",
  url: "workflows:decision.outputs.url",
  eventId: "workflows:decision.outputs.eventId",
  source: "workflows:decision.outputs.source",
} as const satisfies Record<string, TranslationKey>

/**
 * The outputs of a decision node (graph format 2, docs/workflow-graphs.md
 * "Decision nodes"). A command's output streams are sensitive: they may
 * hold anything the program prints.
 */
export function decisionOutputs(node: GraphNode): NodeOutput[] {
  const t = defaultT()
  const out = (
    key: keyof typeof DECISION_OUTPUT,
    kind: ValueKind = "text",
    sensitive = false,
  ): NodeOutput => ({
    key,
    label: t(DECISION_OUTPUT[key]),
    kind,
    ...(sensitive ? { sensitive } : {}),
  })
  switch (node.type) {
    case "dynamicChoice":
      return node.multiple
        ? [out("values"), out("count", "integer")]
        : [
            out("value"),
            out("label"),
            ...(node.map.description ? [out("description")] : []),
            ...(node.map.group ? [out("group")] : []),
            ...Object.keys(node.map.metadata ?? {}).map((key) => ({
              key: `meta_${key}`,
              label: key,
              kind: "text" as const,
            })),
          ]
    case "terminal":
      // `terminal_outputs`: the exit code when the session ended.
      return [out("exitCode", "integer"), out("ended", "boolean"), out("errorCode")]
    case "command":
      return [
        out("exitCode", "integer"),
        out("stdout", "text", true),
        out("stderr", "text", true),
        out("truncated", "boolean"),
        out("timedOut", "boolean"),
        out("durationMs", "integer"),
      ]
    case "buildUrl":
      return [out("url", "url")]
    case "waitEvent":
      return [out("eventId"), out("source")]
    default:
      return []
  }
}

/**
 * The outputs of a question or checklist (the engine's
 * `interactive_outputs`). Labels are the user's own texts where there are
 * some; the fixed ones are translated.
 */
export function interactiveOutputs(node: GraphNode): NodeOutput[] {
  const t = defaultT()
  if (node.type === "checklist") {
    return [
      { key: "checked", label: t("workflows:interactive.outputs.checked"), kind: "integer" },
      { key: "total", label: t("workflows:interactive.outputs.total"), kind: "integer" },
      ...node.items.map((item) => ({
        key: item.key,
        label: item.label || item.key,
        kind: "boolean" as const,
      })),
      // With a deadline: `true` when it ended through Overdue.
      ...(node.deadlineMinutes !== undefined
        ? [
            {
              key: "overdue",
              label: t("workflows:interactive.outputs.overdue"),
              kind: "boolean" as const,
            },
          ]
        : []),
    ]
  }
  if (node.type !== "question") return []
  const answer = t("workflows:interactive.outputs.answer")
  const spec = node.answer
  switch (spec.type) {
    case "yesNo":
    case "confirm":
      return [{ key: "answer", label: answer, kind: "boolean" }, ...skipped(node)]
    case "number":
      return [{ key: "answer", label: answer, kind: "integer" }, ...skipped(node)]
    case "dateTime":
      return [{ key: "answer", label: answer, kind: "text" }, ...skipped(node)]
    case "text":
      return [
        { key: "answer", label: answer, kind: "text", sensitive: spec.sensitive === true },
        ...skipped(node),
      ]
    case "choice":
      if (spec.multiple) {
        return [
          { key: "answer", label: t("workflows:interactive.outputs.chosen"), kind: "text" },
          { key: "count", label: t("workflows:interactive.outputs.count"), kind: "integer" },
          ...(spec.options ?? []).map((o) => ({
            key: o.key,
            label: o.label || o.key,
            kind: "boolean" as const,
          })),
        ]
      }
      return [
        {
          key: "answer",
          label: answer,
          kind: spec.fromProjects && !spec.options?.length ? "projectKey" : "text",
        },
        { key: "label", label: t("workflows:interactive.outputs.label"), kind: "text" },
      ]
  }
}

/** `skipped` of an optional or conditional question (graph format 2). */
function skipped(node: GraphNode): NodeOutput[] {
  if (node.type !== "question" || (node.required !== false && !node.visibleWhen)) return []
  return [
    { key: "skipped", label: defaultT()("workflows:interactive.outputs.skipped"), kind: "boolean" },
  ]
}

export function actionOf(node: GraphNode, lookup: Lookup) {
  if (node.type !== "action") return { action: undefined, type: undefined }
  const action = lookup.actions.find((a) => a.id === node.action)
  const type = action ? lookup.types.find((t) => t.id === action.actionType) : undefined
  return { action, type }
}

/**
 * Translates with the window's instance by default; components pass the `t`
 * of `useTranslation` so memoized texts follow a language change.
 */
function defaultT(): TFunction {
  return i18n.getFixedT(currentLanguage())
}

function predicateText(predicate: GraphPredicate, t: TFunction): string {
  switch (predicate.type) {
    case "equals":
      return t("workflows:node.predicate.equals", {
        output: `${predicate.reference.node}.${predicate.reference.output}`,
        value: predicate.value,
      })
    case "notEmpty":
      return t("workflows:node.predicate.notEmpty", {
        output: `${predicate.reference.node}.${predicate.reference.output}`,
      })
    case "succeeded":
      return t("workflows:node.predicate.succeeded", { node: predicate.node })
    case "activeProject":
      return t("workflows:node.predicate.activeProject", { key: predicate.key || "…" })
    case "compare":
      return t("workflows:node.predicate.compare", {
        left: operandText(predicate.left),
        op: t(OP_LABEL[predicate.op]),
        right: operandText(predicate.right),
      })
    case "isEmpty":
      return t("workflows:node.predicate.isEmpty", { operand: operandText(predicate.operand) })
    case "all":
      return t("workflows:node.predicate.all", { count: predicate.of.length })
    case "any":
      return t("workflows:node.predicate.any", { count: predicate.of.length })
    case "not":
      return t("workflows:node.predicate.not", { inner: predicateText(predicate.of, t) })
  }
}

function operandText(operand: GraphOperand): string {
  return "reference" in operand ? operand.reference || "…" : `"${operand.value}"`
}

/** Title and one-line summary of a node. */
export function describeNode(
  node: GraphNode,
  lookup: Lookup,
  t: TFunction = defaultT(),
): { title: string; detail: string } {
  const label = node.label?.trim()
  switch (node.type) {
    case "action": {
      const { action, type } = actionOf(node, lookup)
      return {
        title: label || action?.name || t("workflows:node.missingAction"),
        detail: type?.name ?? (action ? action.actionType : t("workflows:node.actionGone")),
      }
    }
    case "condition":
      return {
        title: label || t(FLOW_TITLE.condition),
        detail: predicateText(node.predicate, t),
      }
    case "loop": {
      const workflow = lookup.workflows.find((w) => w.id === node.workflow)
      return {
        title: label || t(FLOW_TITLE.loop),
        detail: t("workflows:node.loopDetail", {
          workflow: workflow?.name ?? t("workflows:node.missingWorkflow"),
          times: node.times,
        }),
      }
    }
    case "call": {
      const workflow = lookup.workflows.find((w) => w.id === node.workflow)
      return {
        title: label || workflow?.name || t(FLOW_TITLE.call),
        detail: workflow ? t(FLOW_TITLE.call) : t("workflows:node.missingWorkflow"),
      }
    }
    case "output": {
      const keys = Object.keys(node.values ?? {})
      return {
        title: label || t(FLOW_TITLE.output),
        detail: keys.length ? keys.join(", ") : t("workflows:node.noOutputs"),
      }
    }
    case "setVariable": {
      const keys = Object.keys(node.values ?? {})
      return {
        title: label || t(FLOW_TITLE.setVariable),
        detail: keys.length ? keys.join(", ") : t("workflows:node.noVariables"),
      }
    }
    case "trigger":
      return {
        title: label || t(FLOW_TITLE.trigger),
        detail: triggersSummary(lookup.triggers, lookup.triggersPaused),
      }
    case "delay":
      return { title: label || t(FLOW_TITLE.delay), detail: formatMs(node.ms, t) }
    case "question":
      return {
        title: label || node.prompt || t(FLOW_TITLE.question),
        detail: t(
          `workflows:interactive.answerType.${node.answer.type}` as "workflows:interactive.answerType.text",
        ),
      }
    case "checklist":
      return {
        title: label || node.title || t(FLOW_TITLE.checklist),
        detail: t("workflows:interactive.itemCount", { count: node.items.length }),
      }
    case "wait":
      return node.minutes === undefined
        ? {
            title: label || t("workflows:node.title.waitUser"),
            detail: t("workflows:decision.waitUser.detail"),
          }
        : { title: label || t(FLOW_TITLE.wait), detail: formatMs(node.minutes * 60_000, t) }
    case "stop":
      return {
        title: label || t(FLOW_TITLE.stop),
        detail:
          node.outcome === "failed"
            ? t("workflows:decision.stop.failedDetail")
            : t("workflows:decision.stop.succeededDetail"),
      }
    case "dynamicChoice":
      return {
        title: label || node.prompt || t(FLOW_TITLE.dynamicChoice),
        detail:
          node.source.type === "output"
            ? t("workflows:decision.choice.fromOutput", {
                node: node.source.reference.node,
                output: node.source.reference.output,
              })
            : t("workflows:decision.choice.fromVariable", {
                reference: node.source.reference || "…",
              }),
      }
    case "command":
      return {
        title: label || t(FLOW_TITLE.command),
        detail: commandProgram(node.command) || t("workflows:decision.command.noProgram"),
      }
    case "terminal":
      return {
        title: label || t(FLOW_TITLE.terminal),
        detail: commandProgram(node.command) || t("workflows:decision.command.noProgram"),
      }
    case "buildUrl":
      return { title: label || t(FLOW_TITLE.buildUrl), detail: t("workflows:decision.url.detail") }
    case "waitEvent":
      return {
        title: label || t(FLOW_TITLE.waitEvent),
        detail: node.source || t("workflows:decision.event.noSource"),
      }
    case "transition":
      return {
        title: label || t(FLOW_TITLE.transition),
        detail: node.to
          ? t("workflows:decision.transition.detail", {
              state: lookup.states?.states.find((s) => s.key === node.to)?.label ?? node.to,
            })
          : t("workflows:decision.transition.noState"),
      }
    default:
      return { title: label || t(FLOW_TITLE[node.type]), detail: "" }
  }
}

/** A duration for people: "250 ms", "1.5 s", "2 min 5 s" (numbers in the window's language). */
export function formatMs(ms: number, t: TFunction = defaultT()) {
  const number = (value: number) =>
    formatNumber(currentLanguage(), value, { maximumFractionDigits: 1, useGrouping: false })
  if (ms < 1000) return t("workflows:node.duration.ms", { value: number(ms) })
  const seconds = ms / 1000
  if (seconds < 60) return t("workflows:node.duration.seconds", { value: number(seconds) })
  const minutes = Math.floor(seconds / 60)
  const rest = Math.round(seconds % 60)
  return rest
    ? t("workflows:node.duration.minutesSeconds", {
        minutes: number(minutes),
        seconds: number(rest),
      })
    : t("workflows:node.duration.minutes", { minutes: number(minutes) })
}

/** Outputs of the nodes that run before `id`, for mappings and conditions. */
export function availableOutputs(graph: WorkflowGraph, id: string, lookup: Lookup) {
  return [
    ...upstream(graph, id).flatMap((nodeId) => {
      const node = graph.nodes.find((n) => n.id === nodeId)
      if (!node) return []
      return nodeOutputs(node, lookup).map((output) => ({
        reference: { node: nodeId, output: output.key },
        label: `${node.label || nodeId} · ${output.label}`,
      }))
    }),
    ...(lookup.variables ?? []).map((variable) => ({
      reference: { node: VARIABLES_NODE, output: variable.key },
      label: i18n.t("workflows:node.variableOutput", { label: variable.label || variable.key }),
    })),
  ]
}
