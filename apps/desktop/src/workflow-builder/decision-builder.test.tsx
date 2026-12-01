// @vitest-environment jsdom
// Interactive Decision Workflows in the editor, through the UI only
// (fixtures only: the `bonprix` task list and https://jira.example.test):
// Scenario A builds "After Meeting" with CoreDev, Scrum and HR branches
// and previews the choice of a mocked command output (3 tasks); Scenario C
// adds a Planning branch to a published workflow and publishes it as a new
// revision, while a run stays on the older one. No command runs and no URL
// opens here: the agent does that (lanes L1/L2).
import "@testing-library/jest-dom/vitest"

import { act, cleanup, screen, waitFor, within } from "@testing-library/react"
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest"

import type { Workflow, WorkflowGraph, WorkflowRevision } from "@/lib/types"
import { api, resetApi } from "@/test/api-mock"
import { agentConnection, builtInModules, profileView } from "@/test/fixtures"
import { type AppRender, renderWithApp } from "@/test/render"
import { resetToasts, toast } from "@/test/toast"
import { installCanvasLayout, removeCanvasLayout } from "@/test/workflow-canvas"

import { WorkflowBuilder } from "./builder"
import { DEFAULT_POLICY, emptyGraph } from "./graph"

vi.mock("@/lib/api", async () => (await import("@/test/api-mock")).apiModule)
vi.mock("sonner", async () => (await import("@/test/toast")).sonnerModule)
const dialog = vi.hoisted(() => ({ open: vi.fn(), save: vi.fn() }))
vi.mock("@tauri-apps/plugin-dialog", () => ({ open: dialog.open, save: dialog.save }))

const TASKS = JSON.stringify({
  tasks: [
    { key: "BP-1255", summary: "Fix login" },
    { key: "BP-1256", summary: "Export report" },
    { key: "BP-1257", summary: "Update docs" },
  ],
})

const agent = agentConnection({ capabilities: ["interactiveWorkflows", "decisionWorkflows"] })

beforeAll(() => {
  installCanvasLayout()
  // Edge labels measure their text; jsdom has no SVG layout.
  Object.defineProperty(SVGElement.prototype, "getBBox", {
    configurable: true,
    value: () => ({ x: 0, y: 0, width: 40, height: 12 }),
  })
})
afterAll(() => {
  removeCanvasLayout()
  Reflect.deleteProperty(SVGElement.prototype, "getBBox")
})
beforeEach(() => {
  resetApi()
  resetToasts()
  localStorage.clear()
  // Both side panels open, as on a wide window.
  localStorage.setItem(
    "deckpilot.workflow-panels",
    JSON.stringify({ catalog: true, inspector: true }),
  )
  api.validateWorkflowGraph.mockResolvedValue([])
  api.saveWorkflow.mockImplementation((_profile, workflow) =>
    Promise.resolve({ ...workflow, agentReload: { type: "reloaded" } } as never),
  )
})
afterEach(cleanup)

function renderBuilder(workflow: Workflow, graph: WorkflowGraph, isNew: boolean) {
  return renderWithApp(
    <WorkflowBuilder
      profileId="profile-1"
      view={profileView({ workflows: isNew ? [] : [workflow] })}
      types={[]}
      modules={builtInModules()}
      initial={workflow}
      graph={graph}
      isNew={isNew}
      notes={[]}
      canRun={false}
      running={false}
      onRun={vi.fn()}
      onSaved={vi.fn()}
      onDeleted={vi.fn()}
      onActionsChanged={() => Promise.resolve()}
    />,
    { agent },
  )
}

const canvasNode = (id: string) => document.querySelector(`.react-flow__node[data-id="${id}"]`)

/** Selects a node as a click does. */
async function select(id: string) {
  const element = canvasNode(id)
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
    expect(canvasNode(id)).toHaveClass("selected")
  })
}

/** Adds a palette entry after the selected node (connected to its first free output). */
async function add(user: AppRender["user"], title: RegExp) {
  const palette = screen.getByRole("list", { name: "Nodes" })
  const entry = within(palette)
    .getAllByRole("listitem")
    .find((item) => title.test(item.textContent))
  if (!entry) throw new Error(`no palette entry ${String(title)}`)
  await user.click(entry)
}

function inspector() {
  return screen.getByRole("complementary", { name: "Inspector" })
}

async function choose(user: AppRender["user"], label: string, option: RegExp | string) {
  await user.click(within(inspector()).getByRole("combobox", { name: label }))
  await user.click(await screen.findByRole("option", { name: option }))
}

/** The workflow the builder last handed to the agent's validation. */
function latest(): Workflow {
  const last = api.validateWorkflowGraph.mock.calls.at(-1)?.[1]
  if (!last) throw new Error("not validated yet")
  return last
}

describe("Scenario A: After Meeting through the editor", { timeout: 60_000 }, () => {
  it("builds the CoreDev, Scrum and HR branches, previews 3 tasks and saves format 2", async () => {
    const workflow: Workflow = {
      id: "w-after-meeting",
      name: "After Meeting",
      description: "",
      steps: [],
      projectScope: "execution",
    }
    const { user, titlebar } = renderBuilder(workflow, emptyGraph(), true)
    await waitFor(() => {
      expect(canvasNode("start")).toBeInTheDocument()
    })
    await select("start")

    // Which meeting? CoreDev, Scrum, HR, a branch each.
    await add(user, /^Question/)
    await choose(user, "Answer", "Choice")
    const labels = () => within(inspector()).getAllByRole("textbox", { name: /^Label of option/ })
    await user.clear(labels()[0] as HTMLElement)
    await user.type(labels()[0] as HTMLElement, "CoreDev")
    await user.clear(labels()[1] as HTMLElement)
    await user.type(labels()[1] as HTMLElement, "Scrum")
    await user.click(within(inspector()).getByRole("button", { name: "Add option" }))
    await user.clear(labels()[2] as HTMLElement)
    await user.type(labels()[2] as HTMLElement, "HR")
    await user.click(within(inspector()).getByRole("switch", { name: "A branch per option" }))
    const meeting = await waitFor(() => {
      const id = latest().graph?.nodes.find((n) => n.type === "question")?.id
      if (!id) throw new Error("no question yet")
      return id
    })

    // CoreDev: list my tasks with the bonprix tool (program and arguments).
    await add(user, /^Run command/)
    await user.type(
      within(inspector()).getByRole("textbox", { name: "Program and arguments" }),
      "bonprix{Enter}tasks{Enter}list",
    )
    await user.type(
      within(inspector()).getByRole("spinbutton", { name: "Time limit (seconds)" }),
      "30",
    )
    expect(
      within(inspector()).getByText(/runs only if it is on this computer's allowed/),
    ).toBeVisible()

    // Which task: the command's output, read as JSON.
    await add(user, /^Dynamic choice/)
    await choose(user, "Options from", "An earlier step's output")
    await user.click(within(inspector()).getByRole("combobox", { name: "Step output" }))
    const stdout = (await screen.findAllByRole("option")).find((o) =>
      /· Output · /.test(o.textContent),
    )
    if (!stdout) throw new Error("no stdout option")
    await user.click(stdout)
    // A sensitive output: options only with the explicit switch.
    await user.click(
      within(inspector()).getByRole("switch", { name: "Show values from this output as options" }),
    )
    const field = (name: string) => within(inspector()).getByRole("textbox", { name })
    await user.type(field("Items at (JSON pointer)"), "/tasks")
    await user.clear(field("Value (what the run gets)"))
    await user.type(field("Value (what the run gets)"), "/key")
    await user.clear(field("Label (what you see)"))
    await user.type(field("Label (what you see)"), "/summary")
    // The mocked command output: three tasks, in the preview.
    await user.click(field("Sample of the source"))
    await user.paste(TASKS)
    const preview = within(inspector()).getByRole("group", { name: "Preview" })
    expect(within(preview).getByRole("status")).toHaveTextContent("3 options")
    const options = within(preview).getByRole("list", { name: "Options in the preview" })
    expect(
      within(options)
        .getAllByRole("listitem")
        .map((li) => li.textContent),
    ).toEqual(["BP-1255Fix login", "BP-1256Export report", "BP-1257Update docs"])
    const choice = await waitFor(() => {
      const id = latest().graph?.nodes.find((n) => n.type === "dynamicChoice")?.id
      if (!id) throw new Error("no choice yet")
      return id
    })

    // How long, then the task's JIRA link from the project's base URL.
    await add(user, /^Question/)
    await choose(user, "Answer", "Number")
    await add(user, /^Build URL/)
    await user.type(field("Base URL"), "{{{{ projects.current.jira_base_url }}")
    await user.click(within(inspector()).getByRole("button", { name: "Add segment" }))
    await user.type(field("Segment 1"), "browse")
    await user.click(within(inspector()).getByRole("button", { name: "Add segment" }))
    await user.type(field("Segment 2"), `{{{{ steps.${choice}.output.value }}`)
    await user.type(
      field("Sample value of projects.current.jira_base_url"),
      "https://jira.example.test",
    )
    await user.type(field(`Sample value of steps.${choice}.output.value`), "BP-1256")
    expect(
      within(within(inspector()).getByRole("group", { name: "Preview" })).getByRole("status"),
    ).toHaveTextContent("https://jira.example.test/browse/BP-1256")

    // Scrum and HR end at once: they never reach the command.
    await select(meeting)
    await add(user, /^Stop/)
    await select(meeting)
    await add(user, /^Stop/)

    await waitFor(() => {
      expect(latest().graph?.edges.filter((e) => e.from === meeting)).toHaveLength(3)
    })
    act(() => {
      titlebar.action("workflows.save")?.onSelect?.()
    })
    await waitFor(() => {
      expect(api.saveWorkflow).toHaveBeenCalled()
    })
    const saved = api.saveWorkflow.mock.calls[0]?.[1]
    const graph = saved?.graph
    expect(graph?.version).toBe(2)
    const kinds = graph?.nodes.map((n) => n.type)
    expect(kinds).toEqual([
      "trigger",
      "question",
      "command",
      "dynamicChoice",
      "question",
      "buildUrl",
      "stop",
      "stop",
    ])
    const byType = (type: string) => graph?.nodes.find((n) => n.type === type)
    const command = byType("command")
    expect(command).toMatchObject({
      command: { type: "template", template: "bonprix\ntasks\nlist" },
      timeoutSeconds: 30,
    })
    expect(byType("dynamicChoice")).toMatchObject({
      source: { type: "output", reference: { node: command?.id, output: "stdout" } },
      format: { type: "json", items: "/tasks" },
      map: { value: "/key", label: "/summary" },
      showsSensitiveSource: true,
    })
    expect(byType("buildUrl")).toMatchObject({
      base: { type: "template", template: "{{ projects.current.jira_base_url }}" },
      path: [
        { type: "template", template: "browse" },
        { type: "template", template: `{{ steps.${choice}.output.value }}` },
      ],
    })
    const stops = graph?.nodes.filter((n) => n.type === "stop").map((n) => n.id) ?? []
    expect(graph?.edges.filter((e) => e.from === meeting)).toEqual([
      { from: meeting, port: "option0", to: command?.id },
      { from: meeting, port: "option1", to: stops[0] },
      { from: meeting, port: "option2", to: stops[1] },
    ])
    // No host is written into the workflow: the base is a variable.
    expect(JSON.stringify(graph)).not.toMatch(/jira\.example\.test/)
  })
})

describe("Scenario C: a Planning branch becomes revision 2", { timeout: 60_000 }, () => {
  const published: Workflow = {
    id: "w-meeting",
    name: "Meeting",
    description: "",
    steps: [],
    projectScope: "execution",
    graph: {
      version: 1,
      nodes: [
        { id: "start", type: "trigger", position: { x: 0, y: 0 } },
        {
          id: "meeting",
          type: "question",
          prompt: "Which meeting?",
          answer: {
            type: "choice",
            branch: true,
            options: [
              { key: "coredev", label: "CoreDev" },
              { key: "scrum", label: "Scrum" },
            ],
          },
          position: { x: 280, y: 0 },
        },
        { id: "coredev", type: "stop", position: { x: 560, y: -80 } },
        { id: "scrum", type: "stop", position: { x: 560, y: 80 } },
      ],
      edges: [
        { from: "start", port: "out", to: "meeting" },
        { from: "meeting", port: "option0", to: "coredev" },
        { from: "meeting", port: "option1", to: "scrum" },
      ],
    },
  }

  it("publishes the new branch as a new revision; the run on revision 1 is shown", async () => {
    let revisions: WorkflowRevision[] = [
      {
        revision: 1,
        state: "published",
        definitionVersion: "a",
        createdAt: 0,
        publishedAt: 0,
        head: true,
        pausedRuns: 1,
      },
    ]
    api.listWorkflowRevisions.mockImplementation(() => Promise.resolve(revisions))
    api.saveWorkflow.mockImplementation((_profile, workflow) => {
      // Save publishes revision 2; the paused run stays on revision 1.
      revisions = [
        {
          revision: 2,
          state: "published",
          definitionVersion: "b",
          createdAt: 1,
          publishedAt: 1,
          head: true,
        },
        ...revisions.map((r) => ({ ...r, head: false })),
      ]
      return Promise.resolve({ ...workflow, agentReload: { type: "reloaded" } } as never)
    })
    const graph = published.graph as WorkflowGraph
    const { user, titlebar } = renderBuilder(published, graph, false)
    const panel = await screen.findByRole("region", { name: "Revisions" })
    expect(await within(panel).findByRole("listitem", { name: "Revision 1" })).toHaveTextContent(
      "1 run on it",
    )

    await select("meeting")
    await user.click(within(inspector()).getByRole("button", { name: "Add option" }))
    const labels = within(inspector()).getAllByRole("textbox", { name: /^Label of option/ })
    await user.clear(labels[2] as HTMLElement)
    await user.type(labels[2] as HTMLElement, "Planning")
    await add(user, /^Stop/)
    await waitFor(() => {
      expect(latest().graph?.edges).toContainEqual(
        expect.objectContaining({ from: "meeting", port: "option2" }),
      )
    })
    act(() => {
      titlebar.action("workflows.save")?.onSelect?.()
    })
    await waitFor(() => {
      expect(api.saveWorkflow).toHaveBeenCalledTimes(1)
    })
    const saved = api.saveWorkflow.mock.calls[0]?.[1]
    expect(saved?.graph?.nodes.find((n) => n.id === "meeting")).toMatchObject({
      answer: { options: [{ label: "CoreDev" }, { label: "Scrum" }, { label: "Planning" }] },
    })
    // Untouched by format 2: still written as version 1.
    expect(saved?.graph?.version).toBe(1)
    expect(toast.success).toHaveBeenCalled()
  })

  it("saves a draft apart, and restores revision 1 as a new revision", async () => {
    const before: WorkflowRevision[] = [
      // The draft is revision 0 (the storage's contract): it has no number yet.
      { revision: 0, state: "draft", definitionVersion: "c", createdAt: 2 },
      {
        revision: 2,
        state: "published",
        definitionVersion: "b",
        createdAt: 1,
        publishedAt: 1,
        head: true,
      },
      {
        revision: 1,
        state: "published",
        definitionVersion: "a",
        createdAt: 0,
        publishedAt: 0,
        pausedRuns: 2,
      },
    ]
    api.listWorkflowRevisions.mockResolvedValue(before)
    api.saveWorkflowDraft.mockResolvedValue(before)
    // Restoring publishes a copy of revision 1 as revision 3, the new head.
    api.restoreWorkflowRevision.mockResolvedValue([
      {
        revision: 3,
        state: "published",
        definitionVersion: "a",
        createdAt: 3,
        publishedAt: 3,
        head: true,
      },
      ...before.map((r) => ({ ...r, head: false })),
    ])
    const { user, titlebar } = renderBuilder(published, published.graph as WorkflowGraph, false)
    const panel = await screen.findByRole("region", { name: "Revisions" })
    expect(
      await within(panel).findByText("2 runs are still on older revisions."),
    ).toBeInTheDocument()
    expect(within(panel).getByRole("listitem", { name: "Draft" })).toBeInTheDocument()
    expect(within(panel).getByRole("listitem", { name: "Revision 2" })).toHaveTextContent("Current")

    // A change kept as a draft: nothing that runs changes.
    const name = screen.getByRole("textbox", { name: "Name" })
    await user.type(name, " (draft)")
    act(() => {
      titlebar.action("workflows.save-draft")?.onSelect?.()
    })
    await waitFor(() => {
      expect(api.saveWorkflowDraft).toHaveBeenCalledWith(
        "profile-1",
        expect.objectContaining({ id: published.id, name: "Meeting (draft)" }),
      )
    })
    expect(api.saveWorkflow).not.toHaveBeenCalled()

    // Restore = publish a copy of revision 1 as the next revision.
    await user.click(
      within(within(panel).getByRole("listitem", { name: "Revision 1" })).getByRole("button", {
        name: "Restore",
      }),
    )
    const confirm = await screen.findByRole("alertdialog", { name: "Restore revision 1?" })
    await user.click(within(confirm).getByRole("button", { name: "Restore" }))
    await waitFor(() => {
      expect(api.restoreWorkflowRevision).toHaveBeenCalledWith("profile-1", published.id, 1)
    })
    expect(toast.success).toHaveBeenCalledWith("Revision 1 restored as revision 3")
  })
})

describe("the workflow panel", { timeout: 60_000 }, () => {
  const workflow: Workflow = {
    id: "w-panel",
    name: "After Meeting",
    description: "",
    steps: [],
    projectScope: "execution",
    graph: emptyGraph(),
  }

  const revisionOne: WorkflowRevision = {
    revision: 1,
    state: "published",
    definitionVersion: "a",
    createdAt: 0,
    publishedAt: 0,
  }
  const head: WorkflowRevision = {
    revision: 2,
    state: "published",
    definitionVersion: "b",
    createdAt: 1,
    publishedAt: 1,
    head: true,
  }

  async function open(user: AppRender["user"], item: string, button: string) {
    const panel = await screen.findByRole("region", { name: "Revisions" })
    const entry = await within(panel).findByRole("listitem", { name: item })
    await user.click(within(entry).getByRole("button", { name: button }))
  }

  it("publishes the edited draft on Save, so no stale draft is left to publish", async () => {
    const draft: WorkflowRevision = {
      revision: 0,
      state: "draft",
      definitionVersion: "c",
      createdAt: 2,
    }
    let revisions: WorkflowRevision[] = [draft, head, revisionOne]
    api.listWorkflowRevisions.mockImplementation(() => Promise.resolve(revisions))
    api.getWorkflowRevision.mockResolvedValue({
      info: draft,
      workflow: { ...workflow, name: "After Meeting (draft)" },
    })
    api.saveWorkflowDraft.mockImplementation(() => Promise.resolve(revisions))
    api.publishWorkflowDraft.mockImplementation(() => {
      // Publishing consumes the draft.
      revisions = [
        { ...draft, revision: 3, state: "published", publishedAt: 3, head: true },
        { ...head, head: false },
        revisionOne,
      ]
      return Promise.resolve(revisions)
    })
    const onSaved = vi.fn()
    const { user, titlebar } = renderWithApp(
      <WorkflowBuilder
        profileId="profile-1"
        view={profileView({ workflows: [workflow] })}
        types={[]}
        modules={builtInModules()}
        initial={workflow}
        graph={workflow.graph as WorkflowGraph}
        isNew={false}
        notes={[]}
        canRun={false}
        running={false}
        onRun={vi.fn()}
        onSaved={onSaved}
        onDeleted={vi.fn()}
        onActionsChanged={() => Promise.resolve()}
      />,
      { agent },
    )
    await open(user, "Draft", "Edit draft")
    expect(await screen.findByText("Editing the draft")).toBeInTheDocument()
    const name = screen.getByRole("textbox", { name: "Name" })
    await user.clear(name)
    await user.type(name, "After Meeting v3")
    act(() => {
      titlebar.action("workflows.save")?.onSelect?.()
    })
    await waitFor(() => {
      expect(api.publishWorkflowDraft).toHaveBeenCalledWith("profile-1", workflow.id)
    })
    // The edit went into the draft first, then that draft was published.
    expect(api.saveWorkflowDraft).toHaveBeenCalledWith(
      "profile-1",
      expect.objectContaining({ name: "After Meeting v3" }),
    )
    expect(api.saveWorkflowDraft.mock.invocationCallOrder[0]).toBeLessThan(
      api.publishWorkflowDraft.mock.invocationCallOrder[0] ?? 0,
    )
    expect(api.saveWorkflow).not.toHaveBeenCalled()
    expect(onSaved).toHaveBeenCalledWith(workflow.id)
    expect(toast.success).toHaveBeenCalledWith("Revision 3 published")
    // No draft is left, so nothing can publish the old content over the edit.
    const panel = screen.getByRole("region", { name: "Revisions" })
    await waitFor(() => {
      expect(within(panel).queryByRole("listitem", { name: "Draft" })).toBeNull()
    })
    expect(within(panel).queryByRole("button", { name: "Publish" })).toBeNull()
  })

  it("keeps a turned-off workflow off when an older revision is saved", async () => {
    api.listWorkflowRevisions.mockResolvedValue([head, revisionOne])
    api.setWorkflowEnabled.mockResolvedValue([head, revisionOne])
    // Revision 1 was recorded while the workflow was on.
    api.getWorkflowRevision.mockResolvedValue({
      info: revisionOne,
      workflow: { ...workflow, name: "After Meeting (old)", enabled: true },
    })
    const { user, titlebar } = renderBuilder(workflow, workflow.graph as WorkflowGraph, false)
    await user.click(await screen.findByRole("switch", { name: "Enabled" }))
    await waitFor(() => {
      expect(api.setWorkflowEnabled).toHaveBeenCalledWith("profile-1", workflow.id, false)
    })
    await open(user, "Revision 1", "View")
    expect(await screen.findByRole("textbox", { name: "Name" })).toHaveValue("After Meeting (old)")
    // The switch shows the workflow's state now, not the revision's.
    expect(screen.getByRole("switch", { name: "Enabled" })).not.toBeChecked()
    act(() => {
      titlebar.action("workflows.save")?.onSelect?.()
    })
    await waitFor(() => {
      expect(api.saveWorkflow).toHaveBeenCalledTimes(1)
    })
    expect(api.saveWorkflow.mock.calls[0]?.[1]).toMatchObject({
      name: "After Meeting (old)",
      enabled: false,
    })
    expect(api.setWorkflowEnabled).toHaveBeenCalledTimes(1)
  })

  it("turns the workflow off at once", async () => {
    api.listWorkflowRevisions.mockResolvedValue([])
    api.setWorkflowEnabled.mockResolvedValue([])
    const { user } = renderBuilder(workflow, workflow.graph as WorkflowGraph, false)
    await user.click(await screen.findByRole("switch", { name: "Enabled" }))
    await waitFor(() => {
      expect(api.setWorkflowEnabled).toHaveBeenCalledWith("profile-1", workflow.id, false)
    })
    expect(
      await screen.findByText(/Does not start from keys, triggers or the app/),
    ).toBeInTheDocument()
  })
})

describe("Interactive Terminal and checklist deadlines on the canvas", { timeout: 60_000 }, () => {
  it("shows the terminal's and the overdue checklist's ports, and saves format 2", async () => {
    const workflow: Workflow = {
      id: "w-terminal",
      name: "Debug session",
      description: "",
      steps: [],
      projectScope: "execution",
      graph: {
        version: 1,
        nodes: [
          { id: "start", type: "trigger", position: { x: 0, y: 0 } },
          {
            id: "prep",
            type: "checklist",
            items: [{ key: "agenda", label: "Agenda sent" }],
            completion: { type: "allRequired" },
            deadlineMinutes: 30,
            position: { x: 280, y: 0 },
          },
        ],
        edges: [{ from: "start", port: "out", to: "prep" }],
      },
    }
    api.listWorkflowRevisions.mockResolvedValue([])
    const { user, titlebar } = renderBuilder(workflow, workflow.graph as WorkflowGraph, false)
    await waitFor(() => {
      expect(canvasNode("prep")?.querySelector('[aria-label="Overdue"]')).not.toBeNull()
    })
    await select("prep")
    await add(user, /^Interactive terminal/)
    const terminal = await waitFor(() => {
      const id = latest().graph?.nodes.find((n) => n.type === "terminal")?.id
      if (!id) throw new Error("no terminal yet")
      return id
    })
    const node = canvasNode(terminal)
    expect(node?.querySelector('[aria-label="Next"]')).not.toBeNull()
    expect(node?.querySelector('[aria-label="On error"]')).not.toBeNull()
    await user.type(
      within(inspector()).getByRole("textbox", { name: "Program and arguments" }),
      "bonprix{Enter}shell",
    )
    act(() => {
      titlebar.action("workflows.save")?.onSelect?.()
    })
    await waitFor(() => {
      expect(api.saveWorkflow).toHaveBeenCalledTimes(1)
    })
    const saved = api.saveWorkflow.mock.calls[0]?.[1]
    // A terminal needs graph format 2; it has no time or output limit.
    expect(saved?.graph?.version).toBe(2)
    const written = saved?.graph?.nodes.find((n) => n.id === terminal)
    expect(written).toMatchObject({
      type: "terminal",
      command: { type: "template", template: "bonprix\nshell" },
    })
    expect(written).not.toHaveProperty("timeoutSeconds")
    expect(saved?.graph?.edges).toContainEqual(
      expect.objectContaining({ from: "prep", port: "out", to: terminal }),
    )
  })
})

describe("an imported workflow file", { timeout: 60_000 }, () => {
  const draft: Workflow = {
    id: "w-imported",
    name: "After Meeting (imported)",
    description: "",
    steps: [],
    projectScope: "execution",
    graph: {
      version: 2,
      nodes: [
        { id: "start", type: "trigger", position: { x: 0, y: 0 } },
        {
          id: "list_tasks",
          type: "command",
          // Stripped on export: set on this computer.
          command: { type: "template", template: "" },
          policy: DEFAULT_POLICY,
          position: { x: 280, y: 0 },
          label: "List tasks",
        },
      ],
      edges: [{ from: "start", port: "out", to: "list_tasks" }],
    },
  }

  it("opens the draft and links each command to set to its node", async () => {
    api.listWorkflowRevisions.mockResolvedValue([
      { revision: 0, state: "draft", definitionVersion: "d", createdAt: 1 },
    ])
    const { user } = renderWithApp(
      <WorkflowBuilder
        profileId="profile-1"
        view={profileView({ workflows: [] })}
        types={[]}
        modules={builtInModules()}
        initial={draft}
        graph={draft.graph as WorkflowGraph}
        isNew={false}
        notes={[]}
        canRun={false}
        running={false}
        onRun={vi.fn()}
        onSaved={vi.fn()}
        onDeleted={vi.fn()}
        onActionsChanged={() => Promise.resolve()}
        imported={{
          workflow: draft,
          result: {
            workflow: draft.id,
            revision: 0,
            existing: false,
            missingActions: ["http.request"],
            missingProjectVariables: ["jira_base_url"],
            commandsToSet: ["w-imported/list_tasks", "w-sub/run"],
          },
        }}
      />,
      { agent },
    )
    const summary = await screen.findByRole("region", { name: "Imported workflow file" })
    expect(summary).toHaveTextContent("Imported as a new workflow's draft")
    expect(summary).toHaveTextContent("http.request")
    expect(summary).toHaveTextContent("projects.current.jira_base_url")
    expect(summary).toHaveTextContent("And 1 in a sub-workflow.")
    // A new workflow has no head to go back to yet.
    expect(screen.queryByRole("button", { name: "Back to the current revision" })).toBeNull()
    await user.click(within(summary).getByRole("button", { name: "List tasks" }))
    await waitFor(() => {
      expect(canvasNode("list_tasks")).toHaveClass("selected")
    })
    expect(within(inspector()).getByRole("textbox", { name: "Program and arguments" })).toHaveValue(
      "",
    )
  })

  it("exports the revision shown: the draft as revision 0", async () => {
    dialog.save.mockResolvedValue("/home/me/after-meeting.deckpilot-workflow.json")
    api.exportWorkflowFile.mockResolvedValue(null)
    api.listWorkflowRevisions.mockResolvedValue([])
    const { titlebar } = renderWithApp(
      <WorkflowBuilder
        profileId="profile-1"
        view={profileView({ workflows: [draft] })}
        types={[]}
        modules={builtInModules()}
        initial={draft}
        graph={draft.graph as WorkflowGraph}
        isNew={false}
        notes={[]}
        canRun={false}
        running={false}
        onRun={vi.fn()}
        onSaved={vi.fn()}
        onDeleted={vi.fn()}
        onActionsChanged={() => Promise.resolve()}
        imported={{
          workflow: draft,
          result: { workflow: draft.id, revision: 0, existing: true },
        }}
      />,
      { agent },
    )
    await screen.findByRole("region", { name: "Imported workflow file" })
    act(() => {
      titlebar.action("workflows.export")?.onSelect?.()
    })
    await waitFor(() => {
      expect(api.exportWorkflowFile).toHaveBeenCalledWith(
        "profile-1",
        draft.id,
        "/home/me/after-meeting.deckpilot-workflow.json",
        0,
      )
    })
    expect(toast.success).toHaveBeenCalledWith("After Meeting (imported) exported")
  })
})
