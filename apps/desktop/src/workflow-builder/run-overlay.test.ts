import { describe, expect, it } from "vitest"

import type { LiveExecution } from "@/lib/executions"
import type { GraphNode, NodeReport, WorkflowGraph } from "@/lib/types"

import { nodeRuns, pausedNodes } from "./run-overlay"

const at = { x: 0, y: 0 }

/** A node of a type this app may not know yet (lane 3's interactive nodes). */
const pausing = (id: string, type: "question" | "checklist" | "wait") =>
  ({ id, type, position: at }) as unknown as GraphNode

/**
 * start → ask (question) → build (action) → done (wait, not reached);
 * start → tick (checklist), in parallel.
 */
const graph: WorkflowGraph = {
  version: 1,
  nodes: [
    { id: "start", type: "trigger", position: at },
    pausing("ask", "question"),
    { id: "build", type: "delay", ms: 10, position: at },
    pausing("done", "wait"),
    pausing("tick", "checklist"),
  ],
  edges: [
    { from: "start", port: "out", to: "ask" },
    { from: "ask", port: "out", to: "build" },
    { from: "build", port: "out", to: "done" },
    { from: "start", port: "out", to: "tick" },
  ],
}

const report = (node: string, status: NodeReport["status"] = "succeeded"): NodeReport => ({
  node,
  status,
  attempts: 0,
  startedMs: 0,
  durationMs: 1,
})

function run(change: Partial<LiveExecution> = {}): LiveExecution {
  return {
    id: "e1",
    workflow: "w1",
    workflowName: "Daily",
    profile: "p1",
    trigger: "app",
    state: "waiting",
    startedAt: 1_000,
    totalNodes: 5,
    completedNodes: 1,
    nodes: [report("start")],
    runningNodes: [],
    ...change,
  }
}

describe("paused nodes", () => {
  it("are the pausing nodes a paused run reached and has not finished", () => {
    expect(pausedNodes(run(), graph)).toEqual(["ask", "tick"])
    // Answered and run on: the next pausing node waits.
    const later = run({ nodes: [report("start"), report("ask"), report("build"), report("tick")] })
    expect(pausedNodes(later, graph)).toEqual(["done"])
  })

  it("are not after a node that failed or was skipped", () => {
    const failed = run({ nodes: [report("start"), report("ask"), report("build", "failed")] })
    expect(pausedNodes(failed, graph)).toEqual(["tick"])
  })

  it("count the start node as reached when it was not reported", () => {
    expect(pausedNodes(run({ nodes: [] }), graph)).toEqual(["ask", "tick"])
  })

  it("are the run's pending interactions when they are known", () => {
    expect(pausedNodes(run(), graph, ["tick", "tick"])).toEqual(["tick"])
  })

  it("are none for a run that is not paused", () => {
    for (const state of ["running", "succeeded", "failed", "cancelled", "interrupted"] as const) {
      expect(pausedNodes(run({ state }), graph)).toEqual([])
    }
    // An older agent reports a paused run as running: no node is marked.
    expect(nodeRuns(run({ state: "running" }), graph)).toEqual({
      start: { state: "done", report: report("start") },
    })
  })
})

describe("the overlay", () => {
  it("marks every node as done, running or paused", () => {
    const runs = nodeRuns(
      run({ nodes: [report("start"), report("ask", "skipped")], runningNodes: [] }),
      graph,
    )
    expect(runs).toEqual({
      start: { state: "done", report: report("start") },
      ask: { state: "done", report: report("ask", "skipped") },
      tick: { state: "paused" },
    })
  })

  it("never marks a reported or running node as paused", () => {
    const runs = nodeRuns(run({ runningNodes: ["tick"] }), graph, ["tick", "start"])
    expect(runs?.tick).toEqual({ state: "running", attempt: undefined, progress: undefined })
    expect(runs?.start).toMatchObject({ state: "done" })
  })
})
