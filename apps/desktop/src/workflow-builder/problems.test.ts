import { describe, expect, it } from "vitest"

import type { GraphEdge, GraphIssue, GraphNode, WorkflowGraph } from "@/lib/types"

import { DEFAULT_POLICY } from "./graph"
import { canvasProblems, edgeId, edgeProblems } from "./problems"

const at = { x: 0, y: 0 }
const action = (id: string): GraphNode => ({
  id,
  type: "action",
  action: `a-${id}`,
  policy: DEFAULT_POLICY,
  position: at,
})

function graph(edges: GraphEdge[]): WorkflowGraph {
  return {
    version: 1,
    nodes: [
      { id: "start", type: "trigger", position: at },
      action("a"),
      action("b"),
      action("c"),
      { id: "fork", type: "parallel", position: at },
      { id: "join", type: "join", position: at },
    ],
    edges,
  }
}

const e = (from: string, to: string, port: GraphEdge["port"] = "out"): GraphEdge => ({
  from,
  port,
  to,
})

describe("edge problems", () => {
  it("are none for a graph that keeps the rules", () => {
    const fine = graph([
      e("start", "fork"),
      e("fork", "a"),
      e("fork", "b"),
      e("a", "join"),
      e("b", "join"),
      e("join", "c"),
    ])
    expect(edgeProblems(fine).size).toBe(0)
  })

  it("name each rule a connection breaks", () => {
    const broken = graph([
      e("start", "a"),
      // A second connection from one output (not a Parallel's).
      e("a", "b"),
      e("a", "c"),
      // A second incoming connection (not into a Join).
      e("start", "fork", "out"),
      e("fork", "b"),
      // To a node that is gone.
      e("b", "gone", "error"),
    ])
    expect(Object.fromEntries(edgeProblems(broken))).toEqual({
      "start:out:a": "oneTarget",
      "start:out:fork": "oneTarget",
      "a:out:b": "oneTarget",
      "a:out:c": "oneTarget",
      "fork:out:b": "oneIncoming",
      "b:error:gone": "missingNode",
    })
  })

  it("say that nothing connects into the start node", () => {
    expect(Object.fromEntries(edgeProblems(graph([e("a", "start", "error")])))).toEqual({
      "a:error:start": "intoStart",
    })
  })

  it("mark every connection of a cycle", () => {
    const cycle = graph([e("start", "a"), e("a", "b"), e("b", "c"), e("c", "a", "error")])
    expect(Object.fromEntries(edgeProblems(cycle))).toEqual({
      "a:out:b": "cycle",
      "b:out:c": "cycle",
      "c:error:a": "cycle",
      // The way into the cycle is a second incoming connection of `a`.
      "start:out:a": "oneIncoming",
    })
  })
})

describe("the list of problems", () => {
  const g = graph([e("start", "a"), e("a", "b"), e("c", "b")])
  const issues: GraphIssue[] = [
    { node: "c", severity: "warning", message: "c is never reached" },
    {
      node: "b",
      severity: "error",
      message: "parameter `url` is required",
      code: "configuration-incomplete",
      parameter: "url",
    },
    { severity: "error", message: "the workflow has no name" },
    { node: "gone", severity: "error", message: "gone is not in the graph" },
  ]

  it("lists errors first, then drafts, then warnings, with where they are", () => {
    expect(canvasProblems(g, issues)).toEqual([
      { severity: "error", incomplete: false, message: "the workflow has no name" },
      // A node that is no longer there has no place to lead to.
      { severity: "error", incomplete: false, message: "gone is not in the graph" },
      {
        severity: "error",
        incomplete: false,
        message: "This node already has an incoming connection; only a Join node can have several",
        edge: edgeId(e("a", "b")),
      },
      {
        severity: "error",
        incomplete: false,
        message: "This node already has an incoming connection; only a Join node can have several",
        edge: edgeId(e("c", "b")),
      },
      { severity: "error", incomplete: true, message: "Missing: url", node: "b" },
      { severity: "warning", incomplete: false, message: "c is never reached", node: "c" },
    ])
  })
})
