import { isIncompleteIssue } from "@/lib/action-completeness"
/**
 * Pure editing operations on a workflow graph. The rules mirror the
 * engine's validation (crates/deckpilot-core/src/graph/validate.rs) so the
 * editor refuses connections the engine would reject; the engine's own
 * validation remains the authority and is shown on the nodes.
 */
import { type TranslationKey, i18n } from "@/i18n"
import { isUnset } from "@/lib/parameters"
import { stableJson } from "@/lib/stable-json"
import type {
  ActionInstance,
  ActionType,
  ErrorPolicy,
  GraphEdge,
  GraphIssue,
  GraphNode,
  GraphNodeKind,
  GraphPort,
  GraphPredicate,
  WorkflowGraph,
} from "@/lib/types"

/** The graph format written when nothing of format 2 is used (`GRAPH_VERSION_1`). */
export const GRAPH_VERSION = 1
/** The format of graphs that use decision nodes (`GRAPH_VERSION`, docs/workflow-graphs.md). */
export const GRAPH_VERSION_2 = 2
export const MAX_NODES = 200
export const MAX_LOOP_ITERATIONS = 100
export const MAX_RETRIES = 5
export const MAX_DELAY_MS = 10 * 60 * 1000
/** Default deadline of a sub-workflow (`DEFAULT_CALL_TIMEOUT_MS`). */
export const DEFAULT_CALL_TIMEOUT_MS = 10 * 60 * 1000
/** Inputs and outputs a workflow can declare, each. */
export const MAX_WORKFLOW_VALUES = 32
/** The pseudo-node whose outputs are the run's variables (`VARIABLES_NODE`). */
export const VARIABLES_NODE = "vars"
const MAX_ID_LENGTH = 48

export type NodeType = GraphNodeKind["type"]

/** Options a choice question offers, at most (`MAX_OPTIONS`). */
export const MAX_OPTIONS = 16
/** Items a checklist has, at most (`MAX_CHECKLIST_ITEMS`). */
export const MAX_CHECKLIST_ITEMS = 32
/** Longest Wait in minutes: seven days (`MAX_WAIT_MINUTES`). */
export const MAX_WAIT_MINUTES = 7 * 24 * 60
/** Characters of a text answer, at most (`MAX_TEXT_ANSWER`). */
export const MAX_TEXT_ANSWER = 2000

/** The port of the option at `index` of a branching choice. */
export function optionPort(index: number): GraphPort {
  return `option${index}`
}

/** The option index of an `option<n>` port, or `null`. */
export function optionIndex(port: GraphPort): number | null {
  const match = /^option(0|[1-9][0-9]?)$/.exec(port)
  return match ? Number(match[1]) : null
}

/** Whether a question continues through a port per option. */
export function branchesPerOption(node: GraphNodeKind): boolean {
  return (
    node.type === "question" &&
    node.answer.type === "choice" &&
    node.answer.branch === true &&
    node.answer.multiple !== true &&
    node.answer.fromProjects !== true
  )
}

/**
 * Output ports of a node, in display order (the engine's
 * `NodeKind::ports`). Given only a type, a question offers `out`.
 */
export function outputPorts(node: GraphNodeKind | NodeType): GraphPort[] {
  const kind = typeof node === "string" ? null : node
  const type = typeof node === "string" ? node : node.type
  switch (type) {
    case "action":
    case "call":
    case "command":
    case "terminal":
    case "buildUrl":
    case "transition":
      return ["out", "error"]
    case "condition":
      return ["true", "false"]
    case "stop":
      return []
    case "dynamicChoice":
      return ["out", "empty", "error"]
    case "waitEvent":
      return ["out", "timeout"]
    case "checklist":
      return kind?.type === "checklist" && kind.deadlineMinutes !== undefined
        ? ["out", "overdue"]
        : ["out"]
    case "question": {
      let ports: GraphPort[] = ["out"]
      if (kind?.type === "question" && kind.answer.type === "yesNo") ports = ["true", "false"]
      else if (
        kind?.type === "question" &&
        branchesPerOption(kind) &&
        kind.answer.type === "choice"
      ) {
        ports = (kind.answer.options ?? []).slice(0, MAX_OPTIONS).map((_, i) => optionPort(i))
      }
      // An optional or conditional question may be skipped (`question_may_skip`).
      if (kind?.type === "question" && (kind.required === false || kind.visibleWhen)) {
        ports = [...ports, "skipped"]
      }
      return ports
    }
    default:
      return ["out"]
  }
}

/** Whether a predicate uses a construct of graph format 2 (`Predicate::is_version_2`). */
function predicateIsVersion2(predicate: GraphPredicate): boolean {
  return !["equals", "notEmpty", "succeeded", "activeProject"].includes(predicate.type)
}

/** Whether a node needs graph format 2 (`NodeKind::is_version_2`). */
export function nodeIsVersion2(node: GraphNodeKind): boolean {
  switch (node.type) {
    case "dynamicChoice":
    case "command":
    case "terminal":
    case "buildUrl":
    case "waitEvent":
    case "transition":
      return true
    case "action":
      return node.confirm !== undefined || node.policy.onError === "ask"
    case "call":
      return node.policy.onError === "ask"
    case "condition":
      return predicateIsVersion2(node.predicate)
    case "wait":
      return node.minutes === undefined
    case "stop":
      return (node.outcome ?? "succeeded") !== "succeeded" || Boolean(node.message)
    case "question":
      return (
        node.required === false ||
        node.default !== undefined ||
        node.visibleWhen !== undefined ||
        node.answer.type === "dateTime" ||
        (node.answer.type === "text" && node.answer.pattern !== undefined) ||
        (node.answer.type === "number" && node.answer.step !== undefined)
      )
    case "checklist":
      return node.itemsFrom !== undefined || node.deadlineMinutes !== undefined
    default:
      return false
  }
}

const VERSION_2_PORTS = new Set<GraphPort>(["empty", "timeout", "overdue", "skipped"])

/**
 * The format `graph` is written in (`WorkflowGraph::required_version`): 1
 * unless a node or connection needs 2, so untouched workflows and their
 * exports stay readable by older versions.
 */
export function requiredVersion(graph: WorkflowGraph): number {
  const needs2 =
    graph.nodes.some(nodeIsVersion2) || graph.edges.some((e) => VERSION_2_PORTS.has(e.port))
  return needs2 ? GRAPH_VERSION_2 : GRAPH_VERSION
}

/** `graph` with the format it needs (`normalize_version`). */
export function withRequiredVersion(graph: WorkflowGraph): WorkflowGraph {
  const version = requiredVersion(graph)
  return graph.version === version ? graph : { ...graph, version }
}

/**
 * The label of `port` on `node`: an option's label (or key) for a
 * branching choice, otherwise the port's own (`PORT_LABEL`).
 */
export function portLabel(
  port: GraphPort,
  node: GraphNodeKind | undefined,
  t: (key: TranslationKey) => string,
): string {
  const index = optionIndex(port)
  if (index !== null) {
    const option =
      node?.type === "question" && node.answer.type === "choice"
        ? node.answer.options?.[index]
        : undefined
    return option ? option.label || option.key : port
  }
  return t(PORT_LABEL[port as keyof typeof PORT_LABEL])
}

/**
 * `graph` after the option at `index` of the choice question `id` was
 * removed: that option's connection goes, and later options' connections
 * move down one port, so every option keeps its own branch.
 */
export function removeOptionPort(graph: WorkflowGraph, id: string, index: number): WorkflowGraph {
  const edges = graph.edges.flatMap((edge) => {
    const port = edge.from === id ? optionIndex(edge.port) : null
    if (port === null) return [edge]
    if (port === index) return []
    return [port > index ? { ...edge, port: optionPort(port - 1) } : edge]
  })
  return { ...graph, edges }
}

/** `graph` after the options `a` and `b` of the choice question `id` swapped places. */
export function swapOptionPorts(
  graph: WorkflowGraph,
  id: string,
  a: number,
  b: number,
): WorkflowGraph {
  const edges = graph.edges.map((edge) => {
    const port = edge.from === id ? optionIndex(edge.port) : null
    if (port === a) return { ...edge, port: optionPort(b) }
    if (port === b) return { ...edge, port: optionPort(a) }
    return edge
  })
  return { ...graph, edges }
}

/** `graph` without the connections from `id` through ports it no longer offers. */
export function pruneEdges(graph: WorkflowGraph, id: string): WorkflowGraph {
  const node = graph.nodes.find((n) => n.id === id)
  if (!node) return graph
  const ports = outputPorts(node)
  return {
    ...graph,
    edges: graph.edges.filter((e) => e.from !== id || ports.includes(e.port)),
  }
}

/** Whether a node kind has an input. */
export function hasInput(type: NodeType) {
  return type !== "trigger"
}

/** Translation keys of the output ports' labels (`t(PORT_LABEL[port])`). */
export const PORT_LABEL: Record<
  "out" | "error" | "true" | "false" | "empty" | "timeout" | "overdue" | "skipped",
  TranslationKey
> = {
  out: "workflows:node.port.out",
  error: "workflows:node.port.error",
  true: "workflows:node.port.true",
  false: "workflows:node.port.false",
  empty: "workflows:node.port.empty",
  timeout: "workflows:node.port.timeout",
  overdue: "workflows:node.port.overdue",
  skipped: "workflows:node.port.skipped",
}

export const DEFAULT_POLICY: ErrorPolicy = {
  onError: "stop",
  retry: { attempts: 0, backoffMs: 1000 },
}

export function emptyGraph(): WorkflowGraph {
  return {
    version: GRAPH_VERSION,
    nodes: [{ id: "start", type: "trigger", position: { x: 0, y: 0 } }],
    edges: [],
  }
}

/** Whether `id` is a valid node id: lowercase letters, digits and `_`. */
export function isNodeId(id: string) {
  return id.length <= MAX_ID_LENGTH && /^[a-z][a-z0-9_]*$/.test(id)
}

/** A readable, unused node id derived from `base` (e.g. an action name). */
export function nodeId(base: string, taken: Iterable<string>) {
  // `vars` names the run's variables in references.
  const used = new Set([...taken, VARIABLES_NODE])
  let slug = base
    .normalize("NFKD")
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "_")
    .replace(/^_+|_+$/g, "")
  if (!/^[a-z]/.test(slug)) slug = `node_${slug}`.replace(/_+$/, "")
  slug = slug.slice(0, MAX_ID_LENGTH - 4).replace(/_+$/, "") || "node"
  if (!used.has(slug)) return slug
  for (let n = 2; ; n++) {
    const candidate = `${slug}_${n}`
    if (!used.has(candidate)) return candidate
  }
}

export function addNode(
  graph: WorkflowGraph,
  kind: GraphNodeKind,
  position: { x: number; y: number },
  name: string,
): { graph: WorkflowGraph; id: string } {
  const id = nodeId(
    name,
    graph.nodes.map((n) => n.id),
  )
  const node = { ...kind, id, position } as GraphNode
  return { graph: { ...graph, nodes: [...graph.nodes, node] }, id }
}

export function updateNode(
  graph: WorkflowGraph,
  id: string,
  change: (node: GraphNode) => GraphNode,
): WorkflowGraph {
  return { ...graph, nodes: graph.nodes.map((n) => (n.id === id ? change(n) : n)) }
}

/** Removes nodes (never the start node) and their connections. */
export function removeNodes(graph: WorkflowGraph, ids: Iterable<string>): WorkflowGraph {
  const remove = new Set(ids)
  for (const node of graph.nodes) if (node.type === "trigger") remove.delete(node.id)
  return {
    ...graph,
    nodes: graph.nodes.filter((n) => !remove.has(n.id)),
    edges: graph.edges.filter((e) => !remove.has(e.from) && !remove.has(e.to)),
  }
}

export function sameEdge(a: GraphEdge, b: GraphEdge) {
  return a.from === b.from && a.port === b.port && a.to === b.to
}

export function removeEdges(graph: WorkflowGraph, edges: GraphEdge[]): WorkflowGraph {
  return { ...graph, edges: graph.edges.filter((e) => !edges.some((r) => sameEdge(e, r))) }
}

/** Whether `to` can reach `from` (a connection from → to would close a cycle). */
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

/** Why `edge` cannot be added, or `null` if it can. */
export function connectionProblem(graph: WorkflowGraph, edge: GraphEdge): string | null {
  const from = graph.nodes.find((n) => n.id === edge.from)
  const to = graph.nodes.find((n) => n.id === edge.to)
  if (!from || !to) return i18n.t("workflows:validation.connection.missingNodes")
  if (from.id === to.id) return i18n.t("workflows:validation.connection.self")
  if (!outputPorts(from).includes(edge.port))
    return i18n.t("workflows:validation.connection.noOutput")
  if (!hasInput(to.type)) return i18n.t("workflows:validation.connection.intoStart")
  if (graph.edges.some((e) => sameEdge(e, edge)))
    return i18n.t("workflows:validation.connection.exists")
  if (
    from.type !== "parallel" &&
    graph.edges.some((e) => e.from === from.id && e.port === edge.port)
  ) {
    return i18n.t("workflows:validation.connection.oneTarget")
  }
  if (to.type !== "join" && graph.edges.some((e) => e.to === to.id)) {
    return i18n.t("workflows:validation.connection.oneIncoming")
  }
  if (reaches(graph, to.id, from.id)) return i18n.t("workflows:validation.connection.cycle")
  return null
}

export function connect(graph: WorkflowGraph, edge: GraphEdge): WorkflowGraph {
  if (connectionProblem(graph, edge)) return graph
  return { ...graph, edges: [...graph.edges, edge] }
}

/** Nodes that always run before `id`: everything that reaches it. */
export function upstream(graph: WorkflowGraph, id: string): string[] {
  const result = new Set<string>()
  const stack = [id]
  while (stack.length > 0) {
    const current = stack.pop() as string
    for (const edge of graph.edges) {
      if (edge.to === current && !result.has(edge.from)) {
        result.add(edge.from)
        stack.push(edge.from)
      }
    }
  }
  return graph.nodes.map((n) => n.id).filter((n) => result.has(n))
}

/** A copied selection: nodes and the connections between them. */
export interface Clipboard {
  nodes: GraphNode[]
  edges: GraphEdge[]
}

export function copy(graph: WorkflowGraph, ids: Iterable<string>): Clipboard | null {
  const selected = new Set(ids)
  const nodes = graph.nodes.filter((n) => selected.has(n.id) && n.type !== "trigger")
  if (nodes.length === 0) return null
  const kept = new Set(nodes.map((n) => n.id))
  return {
    nodes: structuredClone(nodes),
    edges: graph.edges.filter((e) => kept.has(e.from) && kept.has(e.to)),
  }
}

/**
 * Pastes a copy with fresh ids, offset so it does not cover the original.
 * References to pasted nodes inside the pasted nodes are kept as they were
 * (they point at the originals); the engine's validation reports them if
 * they no longer run before.
 */
export function paste(
  graph: WorkflowGraph,
  clipboard: Clipboard,
  offset = 40,
): { graph: WorkflowGraph; ids: string[] } {
  const taken = new Set(graph.nodes.map((n) => n.id))
  const renamed = new Map<string, string>()
  const nodes = clipboard.nodes.slice(0, MAX_NODES - graph.nodes.length).map((node) => {
    const id = nodeId(node.id, taken)
    taken.add(id)
    renamed.set(node.id, id)
    return {
      ...structuredClone(node),
      id,
      position: { x: node.position.x + offset, y: node.position.y + offset },
    }
  })
  const edges = clipboard.edges
    .filter((e) => renamed.has(e.from) && renamed.has(e.to))
    .map((e) => ({ ...e, from: renamed.get(e.from) as string, to: renamed.get(e.to) as string }))
  return {
    graph: { ...graph, nodes: [...graph.nodes, ...nodes], edges: [...graph.edges, ...edges] },
    ids: nodes.map((n) => n.id),
  }
}

const COLUMN = 280
const ROW = 140
/** A node's footprint on the canvas, for overlap checks. */
const NODE_WIDTH = 224
const NODE_HEIGHT = 96

/** Replaces `old` with `edge`, if the engine's rules allow the new one. */
export function reconnect(
  graph: WorkflowGraph,
  old: GraphEdge,
  edge: GraphEdge,
): { graph: WorkflowGraph; problem: string | null } {
  const without = removeEdges(graph, [old])
  const problem = connectionProblem(without, edge)
  if (problem) return { graph, problem }
  return { graph: { ...without, edges: [...without.edges, edge] }, problem: null }
}

function overlaps(a: { x: number; y: number }, b: { x: number; y: number }) {
  return Math.abs(a.x - b.x) < NODE_WIDTH && Math.abs(a.y - b.y) < NODE_HEIGHT
}

/**
 * The nearest position at or below `wanted` where a new node covers no
 * existing one, so adding nodes never moves or hides what the user placed.
 */
export function freePosition(
  graph: WorkflowGraph,
  wanted: { x: number; y: number },
): { x: number; y: number } {
  let position = wanted
  for (let step = 0; step < MAX_NODES; step++) {
    if (!graph.nodes.some((node) => overlaps(node.position, position))) return position
    position = { x: wanted.x, y: wanted.y + (step + 1) * (NODE_HEIGHT + 24) }
  }
  return position
}

const FIXED_OFFSET: Record<string, number> = {
  out: 0,
  true: -0.3,
  false: 0.3,
  error: 0.4,
  empty: 0.25,
  timeout: 0.3,
  overdue: 0.3,
  skipped: 0.35,
}

/** Where on its source a connection leaves: Yes above No, options in order. */
function portOffset(port: GraphPort): number {
  const index = optionIndex(port)
  return index !== null ? -0.4 + index * 0.1 : (FIXED_OFFSET[port] ?? 0)
}

/** Columns by longest distance from the start; unreachable nodes last. */
function columns(graph: WorkflowGraph): Map<string, number> {
  const depth = new Map<string, number>()
  const indegree = new Map(graph.nodes.map((n) => [n.id, 0]))
  for (const edge of graph.edges) indegree.set(edge.to, (indegree.get(edge.to) ?? 0) + 1)
  const queue = graph.nodes.filter((n) => indegree.get(n.id) === 0).map((n) => n.id)
  for (const id of queue) {
    if (graph.nodes.find((n) => n.id === id)?.type === "trigger") depth.set(id, 0)
  }
  const remaining = new Map(indegree)
  while (queue.length > 0) {
    const id = queue.shift() as string
    for (const edge of graph.edges.filter((e) => e.from === id)) {
      if (depth.has(id)) {
        depth.set(edge.to, Math.max(depth.get(edge.to) ?? 0, (depth.get(id) ?? 0) + 1))
      }
      const left = (remaining.get(edge.to) ?? 1) - 1
      remaining.set(edge.to, left)
      if (left === 0) queue.push(edge.to)
    }
  }
  const last = Math.max(0, ...depth.values()) + 1
  return new Map(graph.nodes.map((n) => [n.id, depth.get(n.id) ?? last]))
}

/** Connections that cross between neighbouring columns of `order`. */
export function crossings(graph: WorkflowGraph, order: Map<string, number>): number {
  const column = columns(graph)
  const spans = graph.edges
    .filter((e) => (column.get(e.to) ?? 0) === (column.get(e.from) ?? 0) + 1)
    .map((e) => ({
      column: column.get(e.from) ?? 0,
      from: (order.get(e.from) ?? 0) + portOffset(e.port),
      to: order.get(e.to) ?? 0,
    }))
  let count = 0
  for (let i = 0; i < spans.length; i++) {
    for (let j = i + 1; j < spans.length; j++) {
      const [a, b] = [spans[i], spans[j]]
      if (a && b && a.column === b.column && (a.from - b.from) * (a.to - b.to) < 0) count++
    }
  }
  return count
}

/** The vertical order of nodes within each column. */
function layerOrder(graph: WorkflowGraph): Map<string, number> {
  const column = columns(graph)
  const layers = new Map<number, string[]>()
  const byPosition = [...graph.nodes].sort(
    (a, b) => a.position.y - b.position.y || a.id.localeCompare(b.id),
  )
  for (const node of byPosition) {
    const c = column.get(node.id) ?? 0
    layers.set(c, [...(layers.get(c) ?? []), node.id])
  }
  const order = new Map<string, number>()
  const index = () => {
    for (const ids of layers.values()) ids.forEach((id, i) => order.set(id, i))
  }
  index()
  const sorted = [...layers.keys()].sort((a, b) => a - b)
  // Barycenter sweeps: order each column by the mean position of its
  // neighbours in the previous (forward) or next (backward) column.
  const sweep = (from: number[], neighbours: (id: string) => number[]) => {
    for (const c of from) {
      const ids = layers.get(c) ?? []
      const key = new Map(
        ids.map((id) => {
          const values = neighbours(id)
          const mean = values.length
            ? values.reduce((sum, v) => sum + v, 0) / values.length
            : (order.get(id) ?? 0)
          return [id, mean]
        }),
      )
      ids.sort((a, b) => (key.get(a) ?? 0) - (key.get(b) ?? 0) || a.localeCompare(b))
      index()
    }
  }
  const previous = (id: string) =>
    graph.edges
      .filter((e) => e.to === id && (column.get(e.from) ?? 0) < (column.get(id) ?? 0))
      .map((e) => (order.get(e.from) ?? 0) + portOffset(e.port))
  const next = (id: string) =>
    graph.edges
      .filter((e) => e.from === id && (column.get(e.to) ?? 0) > (column.get(id) ?? 0))
      .map((e) => (order.get(e.to) ?? 0) - portOffset(e.port))
  for (let pass = 0; pass < 4; pass++) {
    sweep(sorted.slice(1), previous)
    sweep(sorted.slice(0, -1).reverse(), next)
  }
  sweep(sorted.slice(1), previous)
  return order
}

/**
 * Arranges nodes in columns by their longest distance from the start, and
 * orders each column to keep branches together and connections from
 * crossing (Yes above No). Columns are centred on the start's row.
 * Unconnected nodes go into a last column. Only runs when asked for.
 */
export function autoLayout(graph: WorkflowGraph): WorkflowGraph {
  const column = columns(graph)
  const order = layerOrder(graph)
  const sizes = new Map<number, number>()
  for (const id of order.keys()) {
    const c = column.get(id) ?? 0
    sizes.set(c, (sizes.get(c) ?? 0) + 1)
  }
  return {
    ...graph,
    nodes: graph.nodes.map((n) => {
      const c = column.get(n.id) ?? 0
      const size = sizes.get(c) ?? 1
      return {
        ...n,
        position: { x: c * COLUMN, y: ((order.get(n.id) ?? 0) - (size - 1) / 2) * ROW },
      }
    }),
  }
}

/** The order of nodes in the layout, for tests and crossing counts. */
export function layoutOrder(graph: WorkflowGraph): Map<string, number> {
  return layerOrder(graph)
}

/**
 * The issues that keep a workflow from being saved: its errors, except a
 * node that only needs configuration (required settings not filled in yet;
 * saved as a draft, it does not run until they are).
 */
export function blockingIssues(issues: GraphIssue[]): GraphIssue[] {
  return issues.filter((issue) => issue.severity === "error" && !isIncompleteIssue(issue))
}

/**
 * `graph` as JSON for telling whether it differs from the stored graph:
 * as Save sends it (`withoutUnsetOverrides`, `withRequiredVersion`) and as
 * the agent stores it, a node's overrides and mappings in key order and
 * left out when empty. Two graphs that save the same are the same here.
 */
export function comparableGraph(
  graph: WorkflowGraph | undefined,
  lookup: { actions: ActionInstance[]; types: ActionType[] },
): string {
  if (!graph) return stableJson(null)
  const saved = withRequiredVersion(withoutUnsetOverrides(graph, lookup))
  const nodes = saved.nodes.map((node) => {
    if (node.type !== "action") return node
    const { overrides, mappings, ...rest } = node
    return {
      ...rest,
      ...(overrides && Object.keys(overrides).length > 0 ? { overrides } : {}),
      ...(mappings && Object.keys(mappings).length > 0 ? { mappings } : {}),
    }
  })
  return stableJson({ ...saved, nodes })
}

/**
 * `graph` as saved: an action node's fixed value left unset (an emptied
 * number, or Default) is no fixed value, so the action's own applies, as
 * the action editor leaves such a value out. The editor keeps it while
 * the user types.
 */
export function withoutUnsetOverrides(
  graph: WorkflowGraph,
  lookup: { actions: ActionInstance[]; types: ActionType[] },
): WorkflowGraph {
  const nodes = graph.nodes.map((node) => {
    if (node.type !== "action" || !node.overrides) return node
    const action = lookup.actions.find((a) => a.id === node.action)
    const specs = lookup.types.find((t) => t.id === action?.actionType)?.parameters ?? []
    const overrides = Object.fromEntries(
      Object.entries(node.overrides).filter(([key, value]) => {
        const spec = specs.find((s) => s.key === key)
        return !spec || !isUnset(spec, value)
      }),
    )
    if (Object.keys(overrides).length === Object.keys(node.overrides).length) return node
    return { ...node, overrides }
  })
  return nodes.every((node, index) => node === graph.nodes[index]) ? graph : { ...graph, nodes }
}
