// What the canvas shows of the run on it (execution-state overlay): each
// node running, done (succeeded, failed, skipped, cancelled) or paused,
// from the run data the agent already sends (`ExecutionStore`: the run's
// summary, node reports and running nodes).
//
// Paused runs (agent protocol 23, capability `interactiveWorkflows`) are
// `waiting`, with the nodes they ran reported; the agent's events do not
// say which nodes wait. The app's list of paused runs does
// (`listPendingInteractions`: each run's interactions name their node);
// whoever has it passes those nodes as `waiting`. Without it, the nodes
// that wait are the ones that can: a question, checklist or wait node that
// has not reported and follows a node that succeeded. With an older agent a
// paused run is reported as `running` with no node running, and the canvas
// shows what it ran.

import type { LiveExecution } from "@/lib/executions"
import type { WorkflowGraph } from "@/lib/types"

import type { NodeRun } from "./node-view"

/** Node types that pause a run until the user answers, or the time is up. */
export const PAUSING_NODE_TYPES: ReadonlySet<string> = new Set(["question", "checklist", "wait"])

/**
 * The nodes a paused run waits at: `waiting` when known (the run's pending
 * interactions), else the pausing nodes it reached and has not finished.
 * Nothing for a run that is not paused.
 */
export function pausedNodes(
  run: Pick<LiveExecution, "state" | "nodes" | "runningNodes">,
  graph: WorkflowGraph | undefined,
  waiting?: Iterable<string>,
): string[] {
  if (run.state !== "waiting") return []
  if (waiting) return [...new Set(waiting)]
  if (!graph) return []
  const reported = new Map(run.nodes.map((report) => [report.node, report.status]))
  const running = new Set(run.runningNodes ?? [])
  const reached = (id: string) => {
    const node = graph.nodes.find((n) => n.id === id)
    // The start node runs first; it may not be reported.
    return reported.get(id) === "succeeded" || (node?.type === "trigger" && !reported.has(id))
  }
  return graph.nodes
    .filter(
      (node) =>
        PAUSING_NODE_TYPES.has(node.type) &&
        !reported.has(node.id) &&
        !running.has(node.id) &&
        graph.edges.some((edge) => edge.to === node.id && reached(edge.from)),
    )
    .map((node) => node.id)
}

/** The run state of every node of `run`, for the canvas. */
export function nodeRuns(
  run: LiveExecution | undefined,
  graph?: WorkflowGraph,
  waiting?: Iterable<string>,
): Record<string, NodeRun> | undefined {
  if (!run) return undefined
  const result: Record<string, NodeRun> = {}
  for (const report of run.nodes) result[report.node] = { state: "done", report }
  for (const node of run.runningNodes ?? []) {
    result[node] = {
      state: "running",
      attempt: run.attempts?.[node],
      progress: run.progress?.[node],
    }
  }
  for (const node of pausedNodes(run, graph, waiting)) {
    if (!(node in result)) result[node] = { state: "paused" }
  }
  return result
}
