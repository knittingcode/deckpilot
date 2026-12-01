// @vitest-environment jsdom
// The execution-state overlay as the canvas draws it: each node's state is
// on the node (`data-run-state`) and said in words.
import "@testing-library/jest-dom/vitest"

import { cleanup, render, screen } from "@testing-library/react"
import { ReactFlowProvider } from "@xyflow/react"
import { afterEach, describe, expect, it } from "vitest"

import type { NodeReport } from "@/lib/types"

import { type NodeRun, NodeView } from "./node-view"
import { NodeRunReport } from "./run-panel"

afterEach(cleanup)

const report = (status: NodeReport["status"]): NodeReport => ({
  node: "n",
  status,
  attempts: 1,
  startedMs: 0,
  durationMs: 1200,
})

function node(run: NodeRun) {
  render(
    <ReactFlowProvider>
      <NodeView
        {...({
          id: "n",
          selected: false,
          data: { type: "delay", title: "Wait a bit", detail: "", icon: null, issues: [], run },
        } as unknown as Parameters<typeof NodeView>[0])}
      />
    </ReactFlowProvider>,
  )
  const element = document.querySelector("[data-node-type]")
  if (!element) throw new Error("no node")
  return element
}

/** A node's run, its `data-run-state` and what the node says. */
const STATES: [NodeRun, string, string][] = [
  [{ state: "running" }, "running", "Running"],
  [{ state: "done", report: report("succeeded") }, "succeeded", "Succeeded"],
  [{ state: "done", report: report("failed") }, "failed", "Failed"],
  [{ state: "done", report: report("skipped") }, "skipped", "Skipped"],
  [{ state: "paused" }, "paused", "Waiting for you"],
]

describe("node states on the canvas", () => {
  it.each(STATES)("shows %o as %s", (run, state, words) => {
    expect(node(run)).toHaveAttribute("data-run-state", state)
    expect(screen.getByText(words)).toBeInTheDocument()
  })

  it("says in the inspector that the run waits at the node", () => {
    render(<NodeRunReport run={{ state: "paused" }} />)
    expect(screen.getByRole("region", { name: "Run" })).toHaveTextContent("Waiting for you")
  })
})
