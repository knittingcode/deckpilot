// @vitest-environment jsdom
// "Unsaved changes" after a save (QA 2026-12, W3): the agent stores a
// node's values by key (sorted maps) and leaves empty ones out, so the
// reloaded workflow brings them back in another shape than the editor
// built them. The same workflow: saved, and it can run.
import "@testing-library/jest-dom/vitest"

import { act, cleanup, fireEvent, screen, waitFor, within } from "@testing-library/react"
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest"

import { IS_MAC } from "@/hooks/use-navigation"
import type {
  ActionInstance,
  ActionType,
  GraphNode,
  ParameterSpec,
  Workflow,
  WorkflowGraph,
} from "@/lib/types"
import { api, resetApi } from "@/test/api-mock"
import { installDomStubs } from "@/test/dom"
import { builtInModules, profileView, savedByAgent } from "@/test/fixtures"
import { renderWithApp } from "@/test/render"
import { resetToasts } from "@/test/toast"
import { installCanvasLayout, removeCanvasLayout } from "@/test/workflow-canvas"

import { WorkflowBuilder } from "./builder"
import { DEFAULT_POLICY } from "./graph"

vi.mock("@/lib/api", async () => (await import("@/test/api-mock")).apiModule)
vi.mock("sonner", async () => (await import("@/test/toast")).sonnerModule)

const text = (key: string, label: string): ParameterSpec => ({
  key,
  label,
  kind: { type: "text", multiline: false },
  required: false,
})
// Keys that sort the other way round than they are set here.
const run: ActionType = {
  id: "test.run",
  name: "Run",
  description: "",
  category: "General",
  requiresProject: false,
  parameters: [text("program", "Program"), text("arguments", "Arguments")],
}
const instance: ActionInstance = {
  id: "a-run",
  name: "Run",
  actionType: run.id,
  parameters: {},
  description: "",
  icon: null,
  label: null,
}
const graph: WorkflowGraph = {
  version: 1,
  nodes: [
    { id: "start", type: "trigger", position: { x: 0, y: 0 } },
    {
      id: "run",
      type: "action",
      action: instance.id,
      policy: DEFAULT_POLICY,
      position: { x: 300, y: 0 },
    },
  ],
  edges: [{ from: "start", port: "out", to: "run" }],
}
const workflow: Workflow = { id: "w-save", name: "Save", description: "", steps: [], graph }

/**
 * `sent` as the agent stores it and the reloaded profile has it: a node's
 * overrides, mappings and values in key order (`BTreeMap`), left out when
 * empty.
 */
function asStored(sent: Workflow): Workflow {
  const sorted = <T,>(values: Record<string, T>) =>
    Object.fromEntries(
      Object.keys(values)
        .sort()
        .map((key) => [key, values[key] as T]),
    )
  const nodes = (sent.graph?.nodes ?? []).map((node): GraphNode => {
    if (node.type === "setVariable" || node.type === "output") {
      const { values, ...rest } = node
      return values && Object.keys(values).length > 0 ? { ...rest, values: sorted(values) } : rest
    }
    if (node.type !== "action") return node
    const { overrides, mappings, ...rest } = node
    return {
      ...rest,
      ...(overrides && Object.keys(overrides).length > 0 ? { overrides: sorted(overrides) } : {}),
      ...(mappings && Object.keys(mappings).length > 0 ? { mappings: sorted(mappings) } : {}),
    }
  })
  return { ...sent, graph: { ...(sent.graph as WorkflowGraph), nodes } }
}

beforeAll(() => {
  installDomStubs()
  installCanvasLayout()
})
afterAll(removeCanvasLayout)
beforeEach(() => {
  resetApi()
  resetToasts()
  localStorage.clear()
  api.validateWorkflowGraph.mockResolvedValue([])
})
afterEach(cleanup)

const ui = (initial: Workflow) => (
  <WorkflowBuilder
    profileId="profile-1"
    view={profileView({ actions: [instance], workflows: [initial] })}
    types={[run]}
    modules={builtInModules()}
    initial={initial}
    graph={initial.graph ?? graph}
    isNew={false}
    notes={[]}
    canRun
    running={false}
    onRun={vi.fn()}
    onSaved={vi.fn()}
    onDeleted={vi.fn()}
    onActionsChanged={() => Promise.resolve()}
  />
)

/** Selects a node as a click does. */
async function select(id: string) {
  const element = document.querySelector(`.react-flow__node[data-id="${id}"]`)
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
    expect(element).toHaveClass("selected")
  })
}

describe("saving a workflow", () => {
  it("is saved, and can run, once the agent's copy of its node values comes back", async () => {
    api.saveWorkflow.mockImplementation((_profile: string, sent: Workflow) =>
      Promise.resolve(savedByAgent(sent)),
    )
    const { rerender, titlebar, user } = renderWithApp(ui(workflow))
    /** The titlebar's command `id` (Save, Run workflow) as it is now. */
    const command = (id: string) => titlebar.action(id)
    await waitFor(() => {
      expect(document.querySelector('.react-flow__node[data-id="run"]')).toBeInTheDocument()
    })
    await select("run")
    // Program first, then Arguments, each a value of this node.
    for (const [label, value] of [
      ["Program", "/bin/echo"],
      ["Arguments", "hi"],
    ] as const) {
      await user.click(screen.getByRole("combobox", { name: `${label} source` }))
      await user.click(await screen.findByRole("option", { name: "Value for this node" }))
      // The parameter's box: its source and the value under it.
      const box = screen.getByRole("combobox", { name: `${label} source` }).parentElement
        ?.parentElement
      if (!box) throw new Error(`no box for ${label}`)
      await user.type(within(box).getByRole("textbox"), value)
    }
    expect(screen.getByText("Unsaved changes")).toBeInTheDocument()
    await waitFor(() => {
      expect(command("workflows.run")?.disabled).toBe(true)
    })

    // As the titlebar's Save does: the action's latest callback.
    await waitFor(() => {
      expect(titlebar.action("workflows.save")?.disabled).toBe(false)
    })
    act(() => {
      titlebar.action("workflows.save")?.onSelect?.()
    })
    await waitFor(() => {
      expect(api.saveWorkflow).toHaveBeenCalledTimes(1)
    })
    const sent = api.saveWorkflow.mock.calls[0]?.[1] as Workflow
    const node = sent.graph?.nodes.find((n) => n.id === "run")
    expect(node?.type === "action" && Object.keys(node.overrides ?? {})).toEqual([
      "program",
      "arguments",
    ])
    // The reloaded profile: the same workflow as the agent stores it.
    rerender(ui(asStored(sent)))
    await waitFor(() => {
      expect(screen.getByText("Saved")).toBeInTheDocument()
    })
    expect(screen.queryByText("Unsaved changes")).not.toBeInTheDocument()
    await waitFor(() => {
      expect(command("workflows.run")?.disabled).toBe(false)
    })
    expect(command("workflows.save")?.disabled).toBe(true)

    // QA W6: the Program changed again, by the keyboard only, and saved
    // with ⌘S from the field: what is sent and stored is the new one.
    const program = (
      screen.getByRole("combobox", { name: "Program source" }).parentElement?.parentElement as
        HTMLElement | undefined
    )?.querySelector("input")
    if (!program) throw new Error("no Program field")
    await user.clear(program)
    await user.type(program, "/bin/true")
    expect(screen.getByText("Unsaved changes")).toBeInTheDocument()
    fireEvent.keyDown(program, { key: "s", metaKey: IS_MAC, ctrlKey: !IS_MAC })
    await waitFor(() => {
      expect(api.saveWorkflow).toHaveBeenCalledTimes(2)
    })
    const again = api.saveWorkflow.mock.calls[1]?.[1] as Workflow
    expect(again.graph?.nodes.find((n) => n.id === "run")).toMatchObject({
      overrides: {
        program: { type: "text", value: "/bin/true" },
        arguments: { type: "text", value: "hi" },
      },
    })
    rerender(ui(asStored(again)))
    await waitFor(() => {
      expect(screen.getByText("Saved")).toBeInTheDocument()
    })
  })

  it("is saved, and can run, after a Set variable node is added", async () => {
    // The node catalog open, as on a wide window.
    localStorage.setItem(
      "deckpilot.workflow-panels",
      JSON.stringify({ catalog: true, inspector: true }),
    )
    api.saveWorkflow.mockImplementation((_profile: string, sent: Workflow) =>
      Promise.resolve(savedByAgent(sent)),
    )
    const { rerender, titlebar, user } = renderWithApp(ui(workflow))
    await waitFor(() => {
      expect(document.querySelector('.react-flow__node[data-id="run"]')).toBeInTheDocument()
    })
    // A new Set variable node has no values yet (`values: {}`).
    const entry = within(screen.getByRole("list", { name: "Nodes" }))
      .getAllByRole("listitem")
      .find((item) => item.textContent.startsWith("Set variable"))
    if (!entry) throw new Error("no Set variable entry")
    await user.click(entry)
    expect(screen.getByText("Unsaved changes")).toBeInTheDocument()
    await waitFor(() => {
      expect(titlebar.action("workflows.save")?.disabled).toBe(false)
    })
    act(() => {
      titlebar.action("workflows.save")?.onSelect?.()
    })
    await waitFor(() => {
      expect(api.saveWorkflow).toHaveBeenCalledTimes(1)
    })
    const sent = api.saveWorkflow.mock.calls[0]?.[1] as Workflow
    expect(sent.graph?.nodes.find((n) => n.type === "setVariable")).toMatchObject({ values: {} })
    // The agent leaves the empty values out.
    const stored = asStored(sent)
    expect(stored.graph?.nodes.find((n) => n.type === "setVariable")).not.toHaveProperty("values")
    rerender(ui(stored))
    await waitFor(() => {
      expect(screen.getByText("Saved")).toBeInTheDocument()
    })
    expect(screen.queryByText("Unsaved changes")).not.toBeInTheDocument()
    await waitFor(() => {
      expect(titlebar.action("workflows.run")?.disabled).toBe(false)
    })
  })
})
