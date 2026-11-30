// Paused runs (`waiting`, agent protocol 23): the agent announces a pause
// with `executionFinished` (state `waiting`) and the continuation with
// `executionStarted` for the same run; its progress follows as usual.
import { describe, expect, it } from "vitest"

import { ExecutionStore, executionProgress, isActive } from "@/lib/executions"
import type { ExecutionSummary, NodeReport } from "@/lib/types"

function summary(change: Partial<ExecutionSummary> = {}): ExecutionSummary {
  return {
    id: "e1",
    workflow: "w1",
    workflowName: "Daily",
    profile: "p1",
    trigger: "app",
    state: "running",
    startedAt: 1000,
    totalNodes: 4,
    completedNodes: 0,
    ...change,
  }
}

const node = (id: string): NodeReport => ({
  node: id,
  status: "succeeded",
  attempts: 1,
  startedMs: 0,
  durationMs: 4,
})

function finished(store: ExecutionStore, id: string) {
  store.apply({
    type: "executionProgress",
    execution: "e1",
    event: { type: "nodeFinished", report: node(id) },
    completed: 1,
    total: 4,
  })
}

describe("a paused run", () => {
  it("pauses, continues where it stopped and finishes", () => {
    const store = new ExecutionStore()
    store.apply({ type: "executionStarted", execution: summary() })
    finished(store, "start")
    store.apply({
      type: "executionFinished",
      execution: summary({ state: "waiting", completedNodes: 1 }),
    })
    expect(store.get("e1")).toMatchObject({ state: "waiting", nodes: [node("start")] })

    // Answered: the same run continues, keeping what it ran.
    store.apply({ type: "executionStarted", execution: summary({ completedNodes: 1 }) })
    expect(store.get("e1")).toMatchObject({ state: "running", nodes: [node("start")] })
    store.apply({
      type: "executionProgress",
      execution: "e1",
      event: { type: "nodeStarted", node: "ask" },
      completed: 1,
      total: 4,
    })
    expect(store.get("e1")?.runningNodes).toEqual(["ask"])
    finished(store, "ask")
    expect(store.get("e1")?.nodes.map((n) => n.node)).toEqual(["start", "ask"])
  })

  it("is not over: kept when the history is cleared, with progress", () => {
    const store = new ExecutionStore()
    store.apply({ type: "executionStarted", execution: summary({ state: "waiting" }) })
    store.apply({
      type: "executionStarted",
      execution: summary({ id: "e2", state: "succeeded", completedNodes: 4 }),
    })
    store.forget(() => true)
    expect(store.getSnapshot().map((r) => r.id)).toEqual(["e1"])
    expect(isActive("waiting")).toBe(true)
    expect(isActive("interrupted")).toBe(false)
    expect(executionProgress(summary({ state: "waiting", totalNodes: 0 }))).toBe(0)
  })

  it("does not take a running run's start for a continuation", () => {
    const store = new ExecutionStore()
    store.apply({ type: "executionStarted", execution: summary() })
    finished(store, "start")
    store.apply({ type: "executionStarted", execution: summary({ completedNodes: 0 }) })
    expect(store.get("e1")?.nodes).toEqual([node("start")])
  })
})
