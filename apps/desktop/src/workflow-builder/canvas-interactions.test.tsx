// @vitest-environment jsdom
// The graph editor's canvas (React Flow) as the user works it: drag a node,
// move it with the arrow keys, delete it, select and delete an edge, and
// connect two nodes by dragging from a port. React Flow drives these with
// mouse and key events on its own elements, so the tests send those events
// and read the result where the builder hands the graph on (the engine's
// validation, `api.validateWorkflowGraph`), not React Flow's internals.
//
// jsdom has no layout: every element measures 0 × 0 and nothing is under
// a point. The stubs below give nodes a size and say which port is under
// the pointer, which is all React Flow needs. What jsdom cannot show
// (where things are drawn, hit areas, the drag feel) is the check by hand
// in docs/workflow-canvas-checks.md.
import "@testing-library/jest-dom/vitest"

import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react"
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest"

import { i18n } from "@/i18n"
import type { ActionInstance, ActionType, Workflow, WorkflowGraph } from "@/lib/types"
import { api, resetApi } from "@/test/api-mock"
import { installDomStubs } from "@/test/dom"
import { builtInModules, profileView } from "@/test/fixtures"
import { resetToasts } from "@/test/toast"

import { DEFAULT_POLICY } from "./graph"
import { WorkflowBuilder } from "./builder"
import { loadViewport } from "./view-state"

vi.mock("@/lib/api", async () => (await import("@/test/api-mock")).apiModule)
vi.mock("sonner", async () => (await import("@/test/toast")).sonnerModule)

const NODE_SIZE = { width: 180, height: 60 }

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
const bye: ActionInstance = { ...hello, id: "a-bye", name: "Say bye" }

/** Start → hello; bye stands alone, to be connected. */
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
    {
      id: "bye",
      type: "action",
      action: bye.id,
      policy: DEFAULT_POLICY,
      position: { x: 600, y: 0 },
    },
  ],
  edges: [{ from: "start", port: "out", to: "hello" }],
}
const workflow: Workflow = { id: "w-canvas", name: "Canvas", description: "", steps: [], graph }

// ------------------------------------------------------------ jsdom layout

const restore: (() => void)[] = []

function stubProperty(target: object, key: PropertyKey, descriptor: PropertyDescriptor) {
  const previous = Object.getOwnPropertyDescriptor(target, key)
  Object.defineProperty(target, key, { configurable: true, ...descriptor })
  restore.push(() => {
    if (previous) Object.defineProperty(target, key, previous)
    else Reflect.deleteProperty(target, key)
  })
}

/** The element `document.elementFromPoint` answers with (the port the pointer is over). */
let underPointer: Element | null = null

beforeAll(() => {
  installDomStubs()
  // Nodes measure themselves with offsetWidth/offsetHeight; the canvas too.
  stubProperty(HTMLElement.prototype, "offsetWidth", {
    get(this: HTMLElement) {
      return this.classList.contains("react-flow__node") ? NODE_SIZE.width : 1000
    },
  })
  stubProperty(HTMLElement.prototype, "offsetHeight", {
    get(this: HTMLElement) {
      return this.classList.contains("react-flow__node") ? NODE_SIZE.height : 600
    },
  })
  stubProperty(HTMLElement.prototype, "clientWidth", { get: () => 1000 })
  stubProperty(HTMLElement.prototype, "clientHeight", { get: () => 600 })
  // React Flow reads the viewport's scale from the transform matrix.
  if (!("DOMMatrixReadOnly" in globalThis)) {
    vi.stubGlobal(
      "DOMMatrixReadOnly",
      class {
        m22: number
        constructor(transform?: string) {
          const scale = /scale\(([\d.]+)\)/.exec(transform ?? "")
          this.m22 = scale ? Number(scale[1]) : 1
        }
      },
    )
  }
  stubProperty(document, "elementFromPoint", { value: () => underPointer })
  // The canvas fills 1000 × 600 at the window's corner: a pointer in it
  // is not at its edge (where dragging pans the canvas), and the zoom
  // pane has a size (with none, an animated viewport change divides 0 by
  // 0 and the viewport is NaN until it ends).
  const canvas = (element: Element) =>
    element.classList.contains("react-flow") || element.classList.contains("react-flow__renderer")
  stubProperty(Element.prototype, "getBoundingClientRect", {
    value(this: Element) {
      // Everything else measures 0 × 0, as jsdom has it.
      return canvas(this) ? new DOMRect(0, 0, 1000, 600) : new DOMRect()
    },
  })
  // Nodes are measured when they are observed: call back at once.
  vi.stubGlobal(
    "ResizeObserver",
    class {
      readonly callback: ResizeObserverCallback
      constructor(callback: ResizeObserverCallback) {
        this.callback = callback
      }
      observe(target: Element) {
        const contentRect = target.getBoundingClientRect()
        const entry = { target, contentRect } as ResizeObserverEntry
        this.callback([entry], this)
      }
      unobserve() {}
      disconnect() {}
    },
  )
})
afterAll(() => {
  for (const undo of restore.reverse()) undo()
  vi.unstubAllGlobals()
})
beforeEach(() => {
  resetApi()
  resetToasts()
  localStorage.clear()
  underPointer = null
  api.validateWorkflowGraph.mockResolvedValue([])
})
afterEach(cleanup)

// ---------------------------------------------------------------- helpers

function renderBuilder() {
  const view = profileView({ actions: [hello, bye], workflows: [workflow] })
  return render(
    <WorkflowBuilder
      profileId="profile-1"
      view={view}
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

function nodeElement(id: string): HTMLElement {
  const element = document.querySelector<HTMLElement>(`.react-flow__node[data-id="${id}"]`)
  if (!element) throw new Error(`no node ${id} on the canvas`)
  return element
}

function edgeElement(id: string): Element {
  const element = document.querySelector(
    `.react-flow__edge[data-id="${id}"], [data-testid="rf__edge-${id}"]`,
  )
  if (!element) throw new Error(`no edge ${id} on the canvas`)
  return element
}

function handle(node: string, type: "source" | "target", id?: string): HTMLElement {
  const handles = [
    ...nodeElement(node).querySelectorAll<HTMLElement>(`.react-flow__handle.${type}`),
  ]
  const found = id ? handles.find((h) => h.dataset.handleid === id) : handles[0]
  if (!found) throw new Error(`no ${type} port ${id ?? ""} on ${node}`)
  return found
}

/** The graph the builder last handed on (it validates every change). */
async function latestGraph(match: (graph: WorkflowGraph) => boolean): Promise<WorkflowGraph> {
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

/** Where node `id` is in `g`. */
function position(g: WorkflowGraph, id: string) {
  const node = g.nodes.find((n) => n.id === id)
  if (!node) throw new Error(`no node ${id} in the graph`)
  return node.position
}

/** The canvas is ready: every node is on it and measured. */
async function canvasReady() {
  await waitFor(() => {
    for (const id of ["start", "hello", "bye"]) {
      expect(nodeElement(id)).toBeInTheDocument()
    }
  })
}

/**
 * A mouse event as a browser sends it. d3-drag (React Flow's node drag)
 * reads the event's window, which jsdom leaves unset on synthetic events.
 */
function send(target: EventTarget, type: string, x: number, y: number) {
  const event = new MouseEvent(type, {
    bubbles: true,
    cancelable: true,
    clientX: x,
    clientY: y,
    button: 0,
    buttons: type === "mouseup" || type === "click" ? 0 : 1,
  })
  Object.defineProperty(event, "view", { value: window })
  act(() => {
    target.dispatchEvent(event)
  })
}

async function select(id: string) {
  const element = nodeElement(id)
  // React Flow selects on a click without movement (mousedown + mouseup + click).
  send(element, "mousedown", 10, 10)
  send(element, "mouseup", 10, 10)
  send(element, "click", 10, 10)
  await waitFor(() => {
    expect(nodeElement(id)).toHaveClass("selected")
  })
}

// ------------------------------------------------------------------ tests

describe("workflow canvas", () => {
  it("drags a node: it follows the pointer, and one drag is one undo step", async () => {
    renderBuilder()
    await canvasReady()
    // The first view (an animated fit) is in place: it is remembered when
    // it ends. Pointer movements are in screen pixels, at its zoom.
    const view = await waitFor(() => {
      const saved = loadViewport(workflow.id)
      if (!saved) throw new Error("the first view is not in place yet")
      return saved
    })
    const element = nodeElement("bye")
    send(element, "mousedown", 100, 100)
    // A browser targets pointer events at the element under the pointer
    // (here still the node); they bubble to the window, where the drag
    // listens. React Flow starts the drag at the first move past its
    // threshold and moves the node from there; each later move lands in
    // its own update (a frame between them, as in a browser).
    const path = [
      [102, 100],
      [140, 160],
      [180, 220],
      [222, 280],
    ] as const
    for (const [x, y] of path) {
      send(element, "mousemove", x, y)
      await act(
        () =>
          new Promise((resolve) =>
            requestAnimationFrame(() => {
              resolve(undefined)
            }),
          ),
      )
    }
    send(element, "mouseup", 222, 280)
    const [start] = path
    const end = path[path.length - 1] ?? start
    const expected = {
      x: 600 + (end[0] - start[0]) / view.zoom,
      y: 0 + (end[1] - start[1]) / view.zoom,
    }
    const moved = await latestGraph((g) => position(g, "bye").x !== 600)
    expect(position(moved, "bye").x).toBeCloseTo(expected.x)
    expect(position(moved, "bye").y).toBeCloseTo(expected.y)
    // The other nodes stay.
    expect(position(moved, "hello")).toEqual({ x: 300, y: 0 })
    // One drag is one step to undo: a single Undo puts it back where it was.
    fireEvent.click(screen.getByRole("button", { name: "Undo" }))
    await latestGraph((g) => position(g, "bye").x === 600 && position(g, "bye").y === 0)
    expect(screen.getByRole("button", { name: "Undo" })).toBeDisabled()
  })

  it("moves the selected node with the arrow keys", async () => {
    renderBuilder()
    await canvasReady()
    await select("hello")
    const element = nodeElement("hello")
    element.focus()
    fireEvent.keyDown(element, { key: "ArrowRight" })
    const right = await latestGraph((g) => position(g, "hello").x > 300)
    expect(position(right, "hello").y).toBe(0)
    fireEvent.keyDown(element, { key: "ArrowDown" })
    const down = await latestGraph((g) => position(g, "hello").y > 0)
    expect(position(down, "hello").x).toBe(position(right, "hello").x)
  })

  it("deletes the selected node, with its edges", async () => {
    renderBuilder()
    await canvasReady()
    await select("hello")
    fireEvent.keyDown(document.body, { key: "Delete" })
    fireEvent.keyUp(document.body, { key: "Delete" })
    const after = await latestGraph((g) => !g.nodes.some((n) => n.id === "hello"))
    expect(after.edges).toEqual([])
    expect(after.nodes.map((n) => n.id)).toEqual(["start", "bye"])
  })

  it("names connections by their steps and React Flow's texts in the window's language", async () => {
    renderBuilder()
    await canvasReady()
    const id = "start:out:hello"
    await waitFor(() => {
      expect(edgeElement(id)).toHaveAttribute("aria-label", "Connection from Start to Say hello")
    })
    await act(async () => {
      await i18n.changeLanguage("pl")
    })
    try {
      await waitFor(() => {
        expect(edgeElement(id)).toHaveAttribute("aria-label", "Połączenie od: Start do: Say hello")
      })
      expect(screen.getByRole("button", { name: "Powiększ" })).toBeInTheDocument()
      expect(document.body).toHaveTextContent("Naciśnij Enter lub spację, aby zaznaczyć połączenie")
    } finally {
      await act(async () => {
        await i18n.changeLanguage("en")
      })
    }
  })

  it("selects an edge with a click and deletes it", async () => {
    renderBuilder()
    await canvasReady()
    const id = "start:out:hello"
    await waitFor(() => {
      expect(edgeElement(id)).toBeInTheDocument()
    })
    send(edgeElement(id), "click", 10, 10)
    await waitFor(() => {
      expect(edgeElement(id)).toHaveClass("selected")
    })
    fireEvent.keyDown(document.body, { key: "Backspace" })
    fireEvent.keyUp(document.body, { key: "Backspace" })
    const after = await latestGraph((g) => g.edges.length === 0)
    // The nodes stay.
    expect(after.nodes).toHaveLength(3)
  })

  it("connects two nodes by dragging from a port to another node's input", async () => {
    renderBuilder()
    await canvasReady()
    const from = handle("hello", "source", "out")
    const to = handle("bye", "target")
    underPointer = to
    send(from, "mousedown", 480, 30)
    send(to, "mousemove", 560, 30)
    send(to, "mousemove", 600, 30)
    send(to, "mouseup", 600, 30)
    const after = await latestGraph((g) => g.edges.length === 2)
    expect(after.edges).toContainEqual({ from: "hello", port: "out", to: "bye" })
  })
})
