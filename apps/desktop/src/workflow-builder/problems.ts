// The problems of the open workflow, where the user can find and fix them:
// on the nodes and connections of the canvas, and in one list whose entries
// lead to them.
//
// The engine's validation (`validate_workflow_graph`) is the authority:
// whatever it reports stays on its node (or on the workflow). Its issues
// name nodes only, so the connections that break the graph's rules are
// found here as well, with the same rules the canvas applies while
// connecting (`connectionProblem`, graph.ts): into the start node, a second
// connection from one output, a second incoming connection, a cycle, or an
// end that no longer exists. The engine reports these too, on a node.

import { type TranslationKey, i18n } from "@/i18n"
import { isIncompleteIssue } from "@/lib/action-completeness"
import type { GraphEdge, GraphIssue, WorkflowGraph } from "@/lib/types"

/** A connection's identifier on the canvas. */
export const edgeId = (e: GraphEdge) => `${e.from}:${e.port}:${e.to}`

const EDGE_TEXT = {
  missingNode: "workflows:problems.edge.missingNode",
  intoStart: "workflows:problems.edge.intoStart",
  oneTarget: "workflows:problems.edge.oneTarget",
  oneIncoming: "workflows:problems.edge.oneIncoming",
  cycle: "workflows:problems.edge.cycle",
} as const satisfies Record<string, TranslationKey>

export type EdgeProblemCode = keyof typeof EDGE_TEXT

function reaches(graph: WorkflowGraph, start: string, target: string) {
  const seen = new Set<string>()
  const stack = [start]
  while (stack.length > 0) {
    const id = stack.pop() as string
    if (id === target) return true
    if (seen.has(id)) continue
    seen.add(id)
    for (const edge of graph.edges) if (edge.from === id) stack.push(edge.to)
  }
  return false
}

/** What is wrong with each connection that breaks the graph's rules, by its id. */
export function edgeProblems(graph: WorkflowGraph): Map<string, EdgeProblemCode> {
  const nodes = new Map(graph.nodes.map((n) => [n.id, n]))
  const result = new Map<string, EdgeProblemCode>()
  for (const edge of graph.edges) {
    const from = nodes.get(edge.from)
    const to = nodes.get(edge.to)
    const problem: EdgeProblemCode | null =
      !from || !to
        ? "missingNode"
        : to.type === "trigger"
          ? "intoStart"
          : reaches(graph, edge.to, edge.from)
            ? "cycle"
            : from.type !== "parallel" &&
                graph.edges.some((e) => e !== edge && e.from === edge.from && e.port === edge.port)
              ? "oneTarget"
              : to.type !== "join" && graph.edges.some((e) => e !== edge && e.to === edge.to)
                ? "oneIncoming"
                : null
    if (problem) result.set(edgeId(edge), problem)
  }
  return result
}

const PROBLEM_CODE: Record<string, TranslationKey> = {
  "action-unsupported": "workflows:problemCode.action-unsupported",
  "branch-unconnected": "workflows:problemCode.branch-unconnected",
  "choice-sensitive-source": "workflows:problemCode.choice-sensitive-source",
  "command-denied-class": "workflows:problemCode.command-denied-class",
  "command-secret": "workflows:problemCode.command-secret",
  "command-shell-interpolation": "workflows:problemCode.command-shell-interpolation",
  "condition-invalid": "workflows:problemCode.condition-invalid",
  "graph-version-unsupported": "workflows:problemCode.graph-version-unsupported",
  "pointer-invalid": "workflows:problemCode.pointer-invalid",
  "reference-undefined": "workflows:problemCode.reference-undefined",
  "state-unknown": "workflows:problemCode.state-unknown",
  "transition-invalid": "workflows:problemCode.transition-invalid",
  "url-base-invalid": "workflows:problemCode.url-base-invalid",
  "permission-commands-off": "workflows:problemCode.permission-commands-off",
  "permission-consent-needed": "workflows:problemCode.permission-consent-needed",
  "revision-incompatible": "workflows:problemCode.revision-incompatible",
}

/**
 * What to do about an issue with a stable code (graph format 2,
 * `GraphIssue.code`), in the window's language; `null` for issues without
 * one, which keep the engine's own text.
 */
export function issueHint(issue: Pick<GraphIssue, "code">): string | null {
  const key = issue.code ? PROBLEM_CODE[issue.code] : undefined
  return key ? i18n.t(key) : null
}

export function edgeProblemText(code: EdgeProblemCode) {
  return i18n.t(EDGE_TEXT[code])
}

/** One entry of the list of problems: what is wrong, and where. */
export interface CanvasProblem {
  severity: "error" | "warning"
  /** Only configuration missing: the node is a draft, not broken. */
  incomplete: boolean
  message: string
  /** The node it is on, when it is on one. */
  node?: string
  /** The connection it is on (its id), when it is on one. */
  edge?: string
  /** The issue's stable code (`GraphIssue.code`), and what to do about it. */
  code?: string
  hint?: string
}

/**
 * Every problem of the workflow, errors first, then the drafts, then
 * warnings; in each, the engine's issues in its order, then the
 * connections. Issues on nodes that are no longer in the graph are kept,
 * without a place to lead to.
 */
export function canvasProblems(
  graph: WorkflowGraph,
  issues: GraphIssue[],
  edges: Map<string, EdgeProblemCode> = edgeProblems(graph),
): CanvasProblem[] {
  const present = new Set(graph.nodes.map((n) => n.id))
  const fromEngine = issues.map((issue): CanvasProblem => ({
    severity: issue.severity,
    incomplete: isIncompleteIssue(issue),
    message:
      isIncompleteIssue(issue) && issue.parameter
        ? i18n.t("actions:completeness.missing", { parameters: issue.parameter })
        : issue.message,
    ...(issue.node && present.has(issue.node) ? { node: issue.node } : {}),
    ...(issue.code && !isIncompleteIssue(issue) ? { code: issue.code } : {}),
    ...(issueHint(issue) ? { hint: issueHint(issue) ?? undefined } : {}),
  }))
  const fromEdges = [...edges].map(([edge, code]): CanvasProblem => ({
    severity: "error",
    incomplete: false,
    message: edgeProblemText(code),
    edge,
  }))
  const rank = (p: CanvasProblem) => (p.incomplete ? 1 : p.severity === "error" ? 0 : 2)
  return [...fromEngine, ...fromEdges]
    .map((problem, index) => ({ problem, index }))
    .sort((a, b) => rank(a.problem) - rank(b.problem) || a.index - b.index)
    .map(({ problem }) => problem)
}
