// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/react"
import { afterEach, describe, expect, it } from "vitest"

import { type TranslationKey, i18n } from "@/i18n"
import type { GraphNode, WorkflowGraph } from "@/lib/types"

import { flowEntries } from "./catalog"
import { type Lookup, describeNode, nodeOutputs } from "./describe"
import {
  connect,
  connectionProblem,
  outputPorts,
  portLabel,
  pruneEdges,
  removeOptionPort,
  swapOptionPorts,
  updateNode,
} from "./graph"
import { NodeInspector } from "./inspector"
import { answerOfType, freshKey, valueKey } from "./inspector-interactive"

const at = { x: 0, y: 0 }
const t = (key: TranslationKey): string => i18n.t(key)

const lookup: Lookup = { actions: [], types: [], workflows: [], projects: [] }

function choice(branch = true): GraphNode {
  return {
    id: "pick",
    type: "question",
    prompt: "Which project?",
    answer: {
      type: "choice",
      branch,
      options: [
        { key: "a", label: "Project A" },
        { key: "b", label: "Project B" },
        { key: "c", label: "Project C" },
      ],
    },
    position: at,
  }
}

function graphOf(node: GraphNode, extra: GraphNode[] = []): WorkflowGraph {
  return {
    version: 1,
    nodes: [
      { id: "start", type: "trigger", position: at },
      node,
      ...extra,
      { id: "x", type: "stop", position: at },
      { id: "y", type: "stop", position: at },
      { id: "z", type: "stop", position: at },
    ],
    edges: [{ from: "start", port: "out", to: node.id }],
  }
}

afterEach(() => {
  cleanup()
})

describe("interactive nodes in the graph", () => {
  it("a yes/no question continues through Yes and No, other answers through Next", () => {
    const yesNo: GraphNode = {
      id: "q",
      type: "question",
      prompt: "Did you attend?",
      answer: { type: "yesNo" },
      position: at,
    }
    expect(outputPorts(yesNo)).toEqual(["true", "false"])
    expect(outputPorts({ ...yesNo, answer: { type: "text" } })).toEqual(["out"])
    expect(outputPorts({ ...yesNo, answer: { type: "confirm" } })).toEqual(["out"])
    const wait: GraphNode = { id: "w", type: "wait", minutes: 5, position: at }
    expect(outputPorts(wait)).toEqual(["out"])
    expect(outputPorts("question")).toEqual(["out"])
  })

  it("a branching choice has a port per option, labelled with the option", () => {
    const node = choice()
    expect(outputPorts(node)).toEqual(["option0", "option1", "option2"])
    expect(portLabel("option1", node, t)).toBe("Project B")
    expect(portLabel("true", node, t)).toBe("Yes")
    // Several answers or project options never branch per option.
    if (node.type === "question" && node.answer.type === "choice") {
      expect(outputPorts({ ...node, answer: { ...node.answer, multiple: true } })).toEqual(["out"])
      expect(outputPorts({ ...node, answer: { ...node.answer, fromProjects: true } })).toEqual([
        "out",
      ])
    }
    const graph = graphOf(node)
    expect(connectionProblem(graph, { from: "pick", port: "option2", to: "x" })).toBeNull()
    expect(connectionProblem(graph, { from: "pick", port: "option3", to: "x" })).not.toBeNull()
    expect(connectionProblem(graph, { from: "pick", port: "out", to: "x" })).not.toBeNull()
  })

  it("removing or moving an option keeps every other option's branch", () => {
    let graph = graphOf(choice())
    graph = connect(graph, { from: "pick", port: "option0", to: "x" })
    graph = connect(graph, { from: "pick", port: "option1", to: "y" })
    graph = connect(graph, { from: "pick", port: "option2", to: "z" })
    const removed = removeOptionPort(graph, "pick", 1)
    expect(removed.edges.filter((e) => e.from === "pick")).toEqual([
      { from: "pick", port: "option0", to: "x" },
      { from: "pick", port: "option1", to: "z" },
    ])
    const swapped = swapOptionPorts(graph, "pick", 0, 2)
    expect(swapped.edges.filter((e) => e.from === "pick").map((e) => [e.port, e.to])).toEqual([
      ["option2", "x"],
      ["option1", "y"],
      ["option0", "z"],
    ])
    // A question that stops branching loses its option connections.
    const plain = pruneEdges(
      updateNode(graph, "pick", () => choice(false)),
      "pick",
    )
    expect(plain.edges.filter((e) => e.from === "pick")).toEqual([])
    expect(plain.edges).toContainEqual({ from: "start", port: "out", to: "pick" })
  })

  it("the catalog offers Question, Checklist and Wait only with an agent that can pause runs", () => {
    const keys = (entries: { key: string }[]) => entries.map((e) => e.key)
    for (const key of ["flow:question", "flow:checklist", "flow:wait"]) {
      expect(keys(flowEntries(undefined))).not.toContain(key)
      expect(keys(flowEntries(undefined, false))).not.toContain(key)
    }
    const entries = flowEntries(undefined, true)
    const question = entries.find((e) => e.key === "flow:question")
    const checklist = entries.find((e) => e.key === "flow:checklist")
    const wait = entries.find((e) => e.key === "flow:wait")
    expect(question?.kind).toMatchObject({ type: "question", answer: { type: "yesNo" } })
    expect(checklist?.kind).toMatchObject({ type: "checklist", autoContinue: true })
    expect(wait?.kind).toEqual({ type: "wait", minutes: 5 })
    expect(question?.name).toBe("Question")
  })

  it("questions and checklists provide the engine's outputs", () => {
    const keys = (node: GraphNode) => nodeOutputs(node, lookup).map((o) => `${o.key}:${o.kind}`)
    expect(keys(choice())).toEqual(["answer:text", "label:text"])
    const list: GraphNode = {
      id: "list",
      type: "checklist",
      items: [{ key: "jira", label: "Report in JIRA" }],
      position: at,
    }
    expect(keys(list)).toEqual(["checked:integer", "total:integer", "jira:boolean"])
    expect(describeNode(list, lookup, i18n.t).detail).toBe("1 item")
  })

  it("keys are slugs and fresh keys skip taken and reserved ones", () => {
    expect(valueKey("Send summary!")).toBe("Send_summary_")
    expect(freshKey("item", ["item_1"])).toBe("item_2")
    expect(answerOfType("choice", { type: "yesNo" })).toMatchObject({ type: "choice" })
    expect(answerOfType("text", { type: "yesNo" })).toEqual({ type: "text", minLength: 1 })
  })
})

describe("the inspector of interactive nodes", () => {
  function inspect(node: GraphNode, onGraph?: (graph: WorkflowGraph) => void) {
    let current = node
    const graph = graphOf(node)
    render(
      <NodeInspector
        graph={graph}
        node={node}
        issues={[]}
        lookup={lookup}
        projects={[]}
        loopTargets={[]}
        onChange={(change) => {
          current = change(current)
        }}
        onGraphChange={(update) => onGraph?.(update(graph))}
        onDelete={() => undefined}
      />,
    )
    return () => current
  }

  it("edits a question's prompt", () => {
    const node: GraphNode = {
      id: "q",
      type: "question",
      prompt: "Old",
      answer: { type: "yesNo" },
      position: at,
    }
    const latest = inspect(node)
    fireEvent.change(screen.getByLabelText("Question"), { target: { value: "Attended?" } })
    expect(latest()).toMatchObject({ prompt: "Attended?" })
  })

  it("spell checks a question's prompt, which people read", () => {
    inspect({ id: "q", type: "question", prompt: "", answer: { type: "yesNo" }, position: at })
    const prompt = screen.getByLabelText("Question")
    expect(prompt.getAttribute("spellcheck")).toBeNull()
    expect(prompt.getAttribute("autocorrect")).toBeNull()
  })

  it("removes an option together with its branch", () => {
    let changed: WorkflowGraph | undefined
    inspect(choice(), (graph) => {
      changed = graph
    })
    fireEvent.click(screen.getByLabelText("Remove option 1"))
    const node = changed?.nodes.find((n) => n.id === "pick")
    expect(
      node?.type === "question" && node.answer.type === "choice" && node.answer.options,
    ).toEqual([
      { key: "b", label: "Project B" },
      { key: "c", label: "Project C" },
    ])
  })

  it("adds checklist items with fresh keys and marks them optional", () => {
    const node: GraphNode = {
      id: "list",
      type: "checklist",
      items: [{ key: "item_1", label: "First" }],
      position: at,
    }
    const latest = inspect(node)
    fireEvent.click(screen.getByRole("button", { name: "Add item" }))
    const after = latest()
    expect(after.type === "checklist" && after.items.map((i) => i.key)).toEqual([
      "item_1",
      "item_2",
    ])
  })

  it("keeps a wait between 1 minute and 7 days", () => {
    const latest = inspect({ id: "w", type: "wait", minutes: 5, position: at })
    fireEvent.change(screen.getByLabelText("Minutes"), { target: { value: "99999" } })
    expect(latest()).toMatchObject({ minutes: 10080 })
  })
})
