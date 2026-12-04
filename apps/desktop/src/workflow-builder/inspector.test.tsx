// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, within } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest"

import { pluginModules } from "@/lib/plugin-actions"
import type { GraphNode, GraphPredicate, Workflow, WorkflowGraph } from "@/lib/types"
import { installDomStubs } from "@/test/dom"
import { projectsPlugin } from "@/test/first-party"
import { renderWithApp } from "@/test/render"

import type { Lookup } from "./describe"
import { DEFAULT_POLICY, withoutUnsetOverrides } from "./graph"
import { NodeInspector } from "./inspector"
import { outputOptions } from "./mapping"

const at = { x: 0, y: 0 }

const greet: Workflow = {
  id: "w-greet",
  name: "Greet",
  steps: [],
  inputs: [
    { key: "name", label: "Name", kind: "text", required: true },
    { key: "times", kind: "integer", default: "2" },
  ],
  outputs: [
    { key: "greeting", label: "Greeting", kind: "text" },
    { key: "token", kind: "text", sensitive: true },
  ],
}

const lookup: Lookup = {
  actions: [],
  types: [],
  workflows: [greet],
  projects: [],
  inputs: [{ key: "who", label: "Who", kind: "text" }],
  outputs: [{ key: "result", label: "Result", kind: "integer" }],
}

function graphWith(node: GraphNode): WorkflowGraph {
  return {
    version: 1,
    nodes: [{ id: "start", type: "trigger", position: at }, node],
    edges: [{ from: "start", port: "out", to: node.id }],
  }
}

function inspect(node: GraphNode, onChange: (node: GraphNode) => void = () => undefined) {
  return render(
    <NodeInspector
      graph={graphWith(node)}
      node={node}
      issues={[
        { node: node.id, severity: "error", message: "Greet needs a value for its input `name`" },
      ]}
      lookup={lookup}
      projects={[]}
      loopTargets={[{ id: greet.id, name: greet.name }]}
      onChange={(change) => {
        onChange(change(node))
      }}
      onDelete={() => undefined}
    />,
  )
}

describe("sub-workflow inspector", () => {
  afterEach(cleanup)

  const call: GraphNode = {
    id: "greet",
    type: "call",
    workflow: greet.id,
    inputs: {
      times: { type: "template", template: "{{ steps.start.output.who }}" },
      gone: { type: "template", template: "x" },
    },
    policy: DEFAULT_POLICY,
    position: at,
  }

  it("maps the called workflow's inputs and lists its outputs", () => {
    let changed: GraphNode | undefined
    inspect(call, (node) => (changed = node))
    expect(screen.getByRole("heading", { name: "Sub-workflow", level: 2 })).toBeTruthy()
    // Validation messages show like on any node.
    expect(screen.getByText(/needs a value for its input/)).toBeTruthy()
    // A required input without a mapping says so; the optional one is mapped
    // from the start node's input, with a preview.
    expect(screen.getByText("Needs a value.")).toBeTruthy()
    expect(screen.getByLabelText("Preview").textContent).toBe("Preview: ‹start.who›")
    // Outputs of the called workflow, with sensitive ones marked.
    const outputs = screen.getByRole("list", { name: "Sub-workflow outputs" })
    expect(within(outputs).getByText("greeting")).toBeTruthy()
    expect(within(outputs).getByText(/not kept in history/)).toBeTruthy()
    // An input the workflow no longer declares can be removed.
    expect(screen.getByText(/is no longer an input of Greet/)).toBeTruthy()
    fireEvent.click(screen.getByRole("button", { name: "Remove" }))
    expect(changed?.type === "call" && Object.keys(changed.inputs ?? {})).toEqual(["times"])
  })

  it("offers the start node's inputs and a sub-workflow's outputs to later nodes", () => {
    const graph: WorkflowGraph = {
      version: 1,
      nodes: [
        { id: "start", type: "trigger", position: at },
        call,
        { id: "out", type: "output", values: {}, position: at },
      ],
      edges: [
        { from: "start", port: "out", to: "greet" },
        { from: "greet", port: "out", to: "out" },
      ],
    }
    expect(outputOptions(graph, "out", lookup).map((o) => [o.label, o.kind])).toEqual([
      ["Inputs · Who", "text"],
      ["Greet · Greeting", "text"],
      ["Greet · token", "text"],
    ])
  })

  it("sets the workflow's declared outputs in an Output node", () => {
    let changed: GraphNode | undefined
    const output: GraphNode = { id: "out", type: "output", values: {}, position: at }
    inspect(output, (node) => (changed = node))
    expect(screen.getByText(/Result/)).toBeTruthy()
    expect(screen.getByText("Not set by this node.")).toBeTruthy()
    expect(changed).toBeUndefined()
  })
})

describe("condition inspector without the Projects plugin", () => {
  beforeAll(installDomStubs)
  afterEach(() => {
    cleanup()
    vi.unstubAllEnvs()
  })

  const condition = (predicate: GraphPredicate): GraphNode => ({
    id: "check",
    type: "condition",
    predicate,
    position: at,
  })
  const ui = (node: GraphNode) => (
    <NodeInspector
      graph={graphWith(node)}
      node={node}
      issues={[]}
      lookup={lookup}
      projects={[]}
      loopTargets={[]}
      onChange={() => undefined}
      onDelete={() => undefined}
    />
  )

  it("offers the active project check only while the plugin is on", async () => {
    vi.stubEnv("VITE_DECKPILOT_PLUGINS", "1")
    const user = userEvent.setup()
    const node = condition({ type: "succeeded", node: "start" })
    const { rerender, context } = renderWithApp(ui(node), { pluginModules: [] })
    await user.click(screen.getByLabelText("Check"))
    expect(screen.queryByRole("option", { name: "The active project is" })).toBeNull()
    expect(screen.getByRole("option", { name: "A node succeeded" })).toBeTruthy()
    await user.keyboard("{Escape}")

    rerender(ui(node), { ...context, pluginModules: pluginModules([projectsPlugin()]) })
    await user.click(screen.getByLabelText("Check"))
    expect(screen.getByRole("option", { name: "The active project is" })).toBeTruthy()
  })

  it("keeps a saved active project check shown while the plugin is off", async () => {
    vi.stubEnv("VITE_DECKPILOT_PLUGINS", "1")
    const user = userEvent.setup()
    renderWithApp(ui(condition({ type: "activeProject", key: "SHOP" })), { pluginModules: [] })
    await user.click(screen.getByLabelText("Check"))
    expect(screen.getByRole("option", { name: "The active project is" })).toBeTruthy()
  })
})

describe("an action node's fixed value", () => {
  afterEach(cleanup)

  const repeatType = {
    id: "general.log",
    name: "Log message",
    description: "",
    category: "General",
    requiresProject: false,
    parameters: [
      {
        key: "repeat",
        label: "Repeat",
        kind: { type: "integer" as const, min: 1, max: 10 },
        required: false,
      },
    ],
  }
  const sayHello = { id: "a-log", name: "Say hello", actionType: "general.log", parameters: {} }
  const overridesOf = (node: GraphNode) => (node.type === "action" ? node.overrides : null)

  it("keeps an emptied number while typing; saved, it is no fixed value", async () => {
    const user = userEvent.setup()
    let node: GraphNode = {
      id: "say",
      type: "action",
      action: "a-log",
      policy: DEFAULT_POLICY,
      overrides: { repeat: { type: "integer", value: 3 } },
      position: at,
    }
    const view = () => (
      <NodeInspector
        graph={graphWith(node)}
        node={node}
        issues={[]}
        lookup={{ ...lookup, actions: [sayHello], types: [repeatType] }}
        projects={[]}
        loopTargets={[]}
        onChange={(change) => {
          node = change(node)
          rerender(view())
        }}
        onDelete={() => undefined}
      />
    )
    const { rerender } = render(view())
    await user.clear(screen.getByDisplayValue("3"))
    // The field stays, empty, while the user types.
    expect(overridesOf(node)).toEqual({ repeat: { type: "text", value: "" } })
    // Saved like this, it is no fixed value at all.
    expect(
      withoutUnsetOverrides(graphWith(node), { actions: [sayHello], types: [repeatType] }).nodes[1],
    ).toMatchObject({ overrides: {} })
    await user.type(screen.getByRole("spinbutton", { name: /Value/ }), "5")
    expect(overridesOf(node)).toEqual({
      repeat: { type: "integer", value: 5 },
    })
  })
})
