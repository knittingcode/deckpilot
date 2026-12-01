// @vitest-environment jsdom
// Undo and redo, the editing shortcuts, and the view of the graph editor:
// every change is one undo step, a text field keeps its own keys, and a
// workflow opens where it was left.
import "@testing-library/jest-dom/vitest"

import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react"
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest"

import { IS_MAC } from "@/hooks/use-navigation"
import type { ActionInstance, ActionType, Workflow, WorkflowGraph } from "@/lib/types"
import { api, resetApi } from "@/test/api-mock"
import { builtInModules, profileView } from "@/test/fixtures"
import { resetToasts } from "@/test/toast"
import { installCanvasLayout, removeCanvasLayout } from "@/test/workflow-canvas"

import { WorkflowBuilder } from "./builder"
import { DEFAULT_POLICY } from "./graph"
import { saveViewport } from "./view-state"

vi.mock("@/lib/api", async () => (await import("@/test/api-mock")).apiModule)
vi.mock("sonner", async () => (await import("@/test/toast")).sonnerModule)

const log: ActionType = {
  id: "general.log",
  name: "Log message",
  description: "",
  category: "General",
  requiresProject: false,
  parameters: [],
}
const hello: ActionInstance = {
  id: "a-hello",
  name: "Say hello",
  actionType: log.id,
  parameters: {},
  description: "",
  icon: null,
  label: null,
}

/** Start → hello. */
const graph: WorkflowGraph = {
  version: 1,
  nodes: [
    { id: "start", type: "trigger", position: { x: 0, y: 0 } },
    {
      id: "hello",
      type: "action",
      action: hello.id,
      policy: DEFAULT_POLICY,
      position: { x: 300, y: 0 },
    },
  ],
  edges: [{ from: "start", port: "out", to: "hello" }],
}
const workflow: Workflow = { id: "w-history", name: "History", description: "", steps: [], graph }

beforeAll(installCanvasLayout)
afterAll(removeCanvasLayout)
beforeEach(() => {
  resetApi()
  resetToasts()
  localStorage.clear()
  api.validateWorkflowGraph.mockResolvedValue([])
})
afterEach(cleanup)

function renderBuilder() {
  return render(
    <WorkflowBuilder
      profileId="profile-1"
      view={profileView({ actions: [hello], workflows: [workflow] })}
      types={[log]}
      modules={builtInModules()}
      initial={workflow}
      graph={graph}
      isNew={false}
      notes={[]}
      canRun={false}
      running={false}
      onRun={vi.fn()}
      onSaved={vi.fn()}
      onDeleted={vi.fn()}
      onActionsChanged={() => Promise.resolve()}
    />,
  )
}

const node = (id: string) => document.querySelector(`.react-flow__node[data-id="${id}"]`)
const ids = (g: WorkflowGraph) => g.nodes.map((n) => n.id)

/** The graph the builder last handed on (it validates every change). */
function latestGraph(match: (graph: WorkflowGraph) => boolean): Promise<WorkflowGraph> {
  return waitFor(
    () => {
      const last: Workflow | undefined = api.validateWorkflowGraph.mock.calls.at(-1)?.[1]
      const handed = last?.graph
      if (!handed || !match(handed)) throw new Error("not yet")
      return handed
    },
    { timeout: 3000 },
  )
}

/** ⌘<key> on macOS, Ctrl+<key> elsewhere, as the user presses it. */
function shortcut(key: string, options: { shift?: boolean; target?: Element } = {}) {
  fireEvent.keyDown(options.target ?? document.body, {
    key,
    shiftKey: Boolean(options.shift),
    metaKey: IS_MAC,
    ctrlKey: !IS_MAC,
  })
}

/** Selects a node as a click does. */
async function select(id: string) {
  const element = node(id)
  if (!element) throw new Error(`no node ${id}`)
  for (const type of ["mousedown", "mouseup", "click"]) {
    const event = new MouseEvent(type, {
      bubbles: true,
      cancelable: true,
      clientX: 10,
      clientY: 10,
    })
    Object.defineProperty(event, "view", { value: window })
    act(() => {
      element.dispatchEvent(event)
    })
  }
  await waitFor(() => {
    expect(node(id)).toHaveClass("selected")
  })
}

async function ready() {
  await waitFor(() => {
    expect(node("hello")).toBeInTheDocument()
  })
  await latestGraph(() => true)
}

describe("undo and redo", () => {
  it("undo a delete in one step, and redo it", async () => {
    renderBuilder()
    await ready()
    await select("hello")
    fireEvent.keyDown(document.body, { key: "Delete" })
    fireEvent.keyUp(document.body, { key: "Delete" })
    await latestGraph((g) => !ids(g).includes("hello"))
    shortcut("z")
    const back = await latestGraph((g) => ids(g).includes("hello"))
    expect(back).toEqual(graph)
    shortcut("z", { shift: true })
    await latestGraph((g) => !ids(g).includes("hello") && g.edges.length === 0)
    // The toolbar's buttons say the same.
    expect(screen.getByRole("button", { name: "Redo" })).toBeDisabled()
    expect(screen.getByRole("button", { name: "Undo" })).toBeEnabled()
  })

  it("leave a text field's own undo alone", async () => {
    renderBuilder()
    await ready()
    await select("hello")
    fireEvent.keyDown(document.body, { key: "Delete" })
    fireEvent.keyUp(document.body, { key: "Delete" })
    await latestGraph((g) => !ids(g).includes("hello"))
    const field = document.createElement("input")
    document.body.append(field)
    shortcut("z", { target: field })
    field.remove()
    // Still deleted: the field's key was not the editor's.
    await new Promise((resolve) => requestAnimationFrame(resolve))
    expect(node("hello")).toBeNull()
  })
})

describe("copy, cut, paste and duplicate", () => {
  it("paste a copy with a new id, in one undo step", async () => {
    renderBuilder()
    await ready()
    await select("hello")
    shortcut("c")
    shortcut("v")
    const pasted = await latestGraph((g) => g.nodes.length === 3)
    const copy = pasted.nodes.find((n) => !["start", "hello"].includes(n.id))
    expect(copy).toMatchObject({ type: "action", action: hello.id })
    shortcut("z")
    await latestGraph((g) => g.nodes.length === 2)
  })

  it("cut: removed now, pasted later; the start node is never cut", async () => {
    renderBuilder()
    await ready()
    await select("hello")
    shortcut("x")
    await latestGraph((g) => !ids(g).includes("hello") && g.edges.length === 0)
    shortcut("v")
    const pasted = await latestGraph((g) => g.nodes.length === 2)
    expect(pasted.nodes.find((n) => n.id !== "start")).toMatchObject({ action: hello.id })
    await select("start")
    shortcut("x")
    // Nothing to cut: the graph stays.
    await new Promise((resolve) => requestAnimationFrame(resolve))
    expect(node("start")).toBeInTheDocument()
  })

  it("duplicate next to the selection, in one undo step", async () => {
    renderBuilder()
    await ready()
    await select("hello")
    shortcut("d")
    const duplicated = await latestGraph((g) => g.nodes.length === 3)
    const copy = duplicated.nodes.find((n) => !["start", "hello"].includes(n.id))
    expect(copy?.position).not.toEqual({ x: 300, y: 0 })
    shortcut("z")
    await latestGraph((g) => g.nodes.length === 2)
  })
})

describe("the view", () => {
  it("opens where the workflow was left", async () => {
    saveViewport(workflow.id, { x: 120, y: -40, zoom: 1.5 })
    renderBuilder()
    await waitFor(() => {
      expect(document.querySelector(".react-flow__viewport")).toHaveStyle({
        transform: "translate(120px, -40px) scale(1.5)",
      })
    })
  })
})
