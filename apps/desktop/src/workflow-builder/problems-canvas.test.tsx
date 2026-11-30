// @vitest-environment jsdom
// The workflow's problems where the user finds them: connections that break
// the graph's rules are drawn as such, and the list of problems leads to the
// node or connection of each (selected, and brought into view).
import "@testing-library/jest-dom/vitest"

import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react"
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest"

import type { ActionInstance, ActionType, GraphIssue, Workflow, WorkflowGraph } from "@/lib/types"
import { api, resetApi } from "@/test/api-mock"
import { builtInModules, profileView } from "@/test/fixtures"
import { resetToasts } from "@/test/toast"
import { installCanvasLayout, removeCanvasLayout } from "@/test/workflow-canvas"

import { WorkflowBuilder } from "./builder"
import { DEFAULT_POLICY } from "./graph"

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
const action = (id: string, name: string): ActionInstance => ({
  id,
  name,
  actionType: log.id,
  parameters: {},
  description: "",
  icon: null,
  label: null,
})
const hello = action("a-hello", "Say hello")
const bye = action("a-bye", "Say bye")

/** Start → hello, and bye → hello: two connections into one node, and bye is never reached. */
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
      position: { x: 1600, y: 900 },
    },
  ],
  edges: [
    { from: "start", port: "out", to: "hello" },
    { from: "bye", port: "out", to: "hello" },
  ],
}
const workflow: Workflow = { id: "w-problems", name: "Problems", description: "", steps: [], graph }
const unreached: GraphIssue = { node: "bye", severity: "warning", message: "bye is never reached" }

beforeAll(installCanvasLayout)
afterAll(removeCanvasLayout)
beforeEach(() => {
  resetApi()
  resetToasts()
  localStorage.clear()
  api.validateWorkflowGraph.mockResolvedValue([unreached])
})
afterEach(cleanup)

function renderBuilder() {
  return render(
    <WorkflowBuilder
      profileId="profile-1"
      view={profileView({ actions: [hello, bye], workflows: [workflow] })}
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

const edge = (id: string) => document.querySelector(`[data-testid="rf__edge-${id}"]`)
const node = (id: string) => document.querySelector(`.react-flow__node[data-id="${id}"]`)
const viewport = () => document.querySelector(".react-flow__viewport")?.getAttribute("style")

async function openList() {
  fireEvent.click(await screen.findByRole("button", { name: /3 problems/ }))
  return screen.getByRole("list", { name: "Problems in this workflow" })
}

describe("problems on the canvas", () => {
  it("draws the connections that break the rules as such, with why", async () => {
    renderBuilder()
    await waitFor(() => {
      expect(edge("bye:out:hello")).toHaveClass("invalid")
    })
    expect(edge("start:out:hello")).toHaveClass("invalid")
    expect(edge("bye:out:hello")).toHaveAttribute(
      "aria-label",
      expect.stringContaining("only a Join node can have several"),
    )
  })

  it("lists every problem, errors first, with where it is", async () => {
    renderBuilder()
    const list = await openList()
    expect(
      within(list)
        .getAllByRole("listitem")
        .map((item) => item.textContent),
    ).toEqual([
      "Start → Say hello: This node already has an incoming connection; only a Join node can have several",
      "Say bye → Say hello: This node already has an incoming connection; only a Join node can have several",
      "Say bye: bye is never reached",
    ])
  })

  it("leads from a problem to its node: selected and in view", async () => {
    renderBuilder()
    // The first view is in place before the list moves it.
    await waitFor(() => {
      expect(localStorage.length).toBeGreaterThan(0)
    })
    const list = await openList()
    const before = viewport()
    fireEvent.click(await within(list).findByRole("button", { name: /^Say bye:/ }))
    await waitFor(() => {
      expect(node("bye")).toHaveClass("selected")
    })
    await waitFor(() => {
      expect(viewport()).not.toBe(before)
    })
  })

  it("leads from a problem to its connection", async () => {
    renderBuilder()
    const list = await openList()
    fireEvent.click(within(list).getByRole("button", { name: /^Say bye → Say hello/ }))
    await waitFor(() => {
      expect(edge("bye:out:hello")).toHaveClass("selected")
    })
    expect(node("bye")).not.toHaveClass("selected")
  })
})
