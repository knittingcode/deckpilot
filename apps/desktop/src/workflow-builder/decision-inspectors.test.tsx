// @vitest-environment jsdom
// The inspectors of the decision nodes and what they say about problems:
// validation codes on the node and in the problems list, Wait for Event
// honest about sources nothing reports, business states and transitions,
// comparisons and and/or/not, question extensions, the variable picker in
// the new fields, and the Polish texts.
import "@testing-library/jest-dom/vitest"

import { cleanup, screen, waitFor, within } from "@testing-library/react"
import { useState } from "react"
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest"

import { i18n } from "@/i18n"
import { matchesFilter } from "@/lib/variables"
import type {
  CatalogEntry,
  ChoiceSource,
  GraphIssue,
  GraphNode,
  StateMachine,
  WorkflowGraph,
} from "@/lib/types"
import { api, resetApi } from "@/test/api-mock"
import { installDomStubs } from "@/test/dom"
import { agentConnection } from "@/test/fixtures"
import { renderWithApp } from "@/test/render"
import { resetToasts } from "@/test/toast"
import { resetBackend } from "@/test/tauri"

import { canvasProblems } from "./problems"
import type { Lookup } from "./describe"
import { DEFAULT_POLICY, outputPorts } from "./graph"
import { NodeInspector } from "./inspector"
import { StatesEditor } from "./states-editor"

vi.mock("@/lib/api", async () => (await import("@/test/api-mock")).apiModule)
vi.mock("sonner", async () => (await import("@/test/toast")).sonnerModule)
vi.mock("@tauri-apps/api/event", async () => (await import("@/test/tauri")).eventModule)

const at = { x: 0, y: 0 }
const decisions = agentConnection({ capabilities: ["interactiveWorkflows", "decisionWorkflows"] })

beforeAll(installDomStubs)
beforeEach(() => {
  resetApi()
  resetToasts()
  api.listVariables.mockResolvedValue([])
  api.previewReferences.mockResolvedValue([])
})
afterEach(() => {
  cleanup()
  resetBackend()
})

const states: StateMachine = {
  initial: "open",
  states: [
    { key: "open", label: "Open" },
    { key: "in_progress", label: "In progress" },
    { key: "done", label: "Done", terminal: true },
  ],
  transitions: [
    { from: "open", to: "in_progress" },
    { from: "in_progress", to: "done" },
  ],
}

/** The inspector of `node`, keeping its changes (like the builder). */
function Inspect({
  node: initial,
  issues = [],
  lookup,
  onNode,
}: {
  node: GraphNode
  issues?: GraphIssue[]
  lookup: Lookup
  onNode?: (node: GraphNode) => void
}) {
  const [node, setNode] = useState(initial)
  const graph: WorkflowGraph = {
    version: 2,
    nodes: [
      { id: "start", type: "trigger", position: at },
      {
        id: "list_tasks",
        type: "command",
        command: { type: "template", template: "bonprix\ntasks\nlist" },
        policy: DEFAULT_POLICY,
        position: at,
      },
      node,
    ],
    edges: [
      { from: "start", port: "out", to: "list_tasks" },
      { from: "list_tasks", port: "out", to: node.id },
    ],
  }
  return (
    <NodeInspector
      graph={graph}
      node={node}
      issues={issues}
      lookup={lookup}
      projects={[]}
      loopTargets={[]}
      onChange={(change) => {
        const next = change(node)
        setNode(next)
        onNode?.(next)
      }}
      onDelete={() => undefined}
    />
  )
}

const lookup: Lookup = { actions: [], types: [], workflows: [], projects: [], states }

function inspect(
  node: GraphNode,
  options: { issues?: GraphIssue[]; agent?: typeof decisions; modules?: never[] } = {},
) {
  const onNode = vi.fn<(node: GraphNode) => void>()
  const rendered = renderWithApp(
    <Inspect node={node} issues={options.issues} lookup={lookup} onNode={onNode} />,
    { agent: options.agent ?? decisions, ...(options.modules ? { modules: options.modules } : {}) },
  )
  return { ...rendered, onNode }
}

describe("validation issues with codes", () => {
  it("say what to do, on the node and in the problems list", () => {
    const choice: GraphNode = {
      id: "task",
      type: "dynamicChoice",
      prompt: "Which task?",
      source: { type: "output", reference: { node: "list_tasks", output: "stdout" } },
      format: { type: "json", items: "/tasks" },
      map: { value: "/key", label: "/summary" },
      position: at,
    }
    const issues: GraphIssue[] = [
      {
        node: "task",
        severity: "error",
        message: "options come from a sensitive output",
        code: "choice-sensitive-source",
      },
      {
        node: "task",
        severity: "warning",
        message: "the empty output is not connected",
        code: "branch-unconnected",
      },
    ]
    inspect(choice, { issues })
    const list = screen.getByRole("list", { name: "Problems" })
    const [first, second] = within(list).getAllByRole("listitem")
    expect(first).toHaveTextContent("options come from a sensitive output")
    expect(first).toHaveTextContent("turn on “Show values from this output as options”")
    expect(second).toHaveTextContent("Connect this output, or the run stops there.")
    // The problems list of the canvas carries the same hint.
    const problems = canvasProblems(
      { version: 2, nodes: [{ id: "start", type: "trigger", position: at }, choice], edges: [] },
      issues,
    )
    expect(problems[0]).toMatchObject({ code: "choice-sensitive-source", node: "task" })
    expect(problems[0]?.hint).toMatch(/Show values from this output as options/)
  })
})

describe("Wait for Event", () => {
  const wait: GraphNode = {
    id: "ended",
    type: "waitEvent",
    source: "",
    timeoutMinutes: 60,
    position: at,
  }

  it("offers the sources this build reports and is honest about one it does not", async () => {
    expect(outputPorts(wait)).toEqual(["out", "timeout"])
    const { user, onNode } = inspect({ ...wait, source: "calls.callEnded" })
    expect(
      await screen.findByText(
        "This build does not report this event; the run waits until its time limit passes, or until it is cancelled.",
      ),
    ).toBeInTheDocument()
    await user.click(screen.getByRole("combobox", { name: "Event" }))
    await user.click(await screen.findByRole("option", { name: "Meeting ended (manual key)" }))
    expect(onNode).toHaveBeenLastCalledWith(
      expect.objectContaining({ source: "calls.meetingEnded" }),
    )
    expect(screen.queryByText(/This build does not report this event/)).toBeNull()
    expect(screen.getByText(/never detects the end of a meeting by itself/)).toBeInTheDocument()
    await user.click(screen.getByRole("button", { name: "Add field" }))
    await user.type(screen.getByRole("textbox", { name: "Field" }), "eventId")
    await user.type(screen.getByRole("textbox", { name: "Value" }), "standup")
    expect(onNode).toHaveBeenLastCalledWith(
      expect.objectContaining({ match: { eventId: "standup" } }),
    )
  })
})

describe("business states", () => {
  it("defines states and transitions, renaming a key everywhere", async () => {
    const onChange = vi.fn()
    function Holder() {
      const [value, setValue] = useState<StateMachine | undefined>(undefined)
      return (
        <StatesEditor
          states={value}
          onChange={(next) => {
            setValue(next)
            onChange(next)
          }}
        />
      )
    }
    const { user } = renderWithApp(<Holder />)
    await user.click(screen.getByRole("switch", { name: "Use business states" }))
    expect(onChange).toHaveBeenLastCalledWith(
      expect.objectContaining({ initial: "open", transitions: expect.any(Array) as unknown }),
    )
    const open = screen.getByRole("listitem", { name: "State Open" })
    const key = within(open).getByRole("textbox", { name: "Key" })
    await user.clear(key)
    await user.type(key, "new")
    const last = onChange.mock.lastCall?.[0] as StateMachine
    expect(last.initial).toBe("new")
    expect(last.transitions?.[0]).toEqual({ from: "new", to: "in_progress" })
    // A repeated key is said, not saved silently.
    await user.clear(key)
    await user.type(key, "done")
    expect(screen.getByRole("alert")).toHaveTextContent("A key is used more than once: done")
  })

  it("a Transition offers the declared states and says how it is reached", async () => {
    const { user, onNode } = inspect({ id: "finish", type: "transition", to: "", position: at })
    await user.click(screen.getByRole("combobox", { name: "Move the run to" }))
    await user.click(await screen.findByRole("option", { name: "Done" }))
    expect(onNode).toHaveBeenLastCalledWith(expect.objectContaining({ to: "done" }))
    expect(screen.getByText("Allowed from: In progress")).toBeInTheDocument()
  })
})

describe("conditions of graph format 2", () => {
  it("compares any variable and nests all/any/not", async () => {
    const { user, onNode } = inspect({
      id: "check",
      type: "condition",
      predicate: { type: "succeeded", node: "list_tasks" },
      position: at,
    })
    await user.click(screen.getByRole("combobox", { name: "Check" }))
    await user.click(await screen.findByRole("option", { name: "Compares two values" }))
    await user.type(screen.getAllByRole("textbox")[1] as HTMLElement, "x")
    const field = screen.getByRole("textbox", { name: "Value" })
    await user.clear(field)
    await user.type(field, "projects.current.environment")
    await user.click(screen.getByRole("combobox", { name: "Comparison" }))
    await user.click(await screen.findByRole("option", { name: "is one of" }))
    await user.type(screen.getByRole("textbox", { name: "Compared with" }), "frg,plg")
    expect(onNode).toHaveBeenLastCalledWith(
      expect.objectContaining({
        predicate: {
          type: "compare",
          left: { reference: "projects.current.environment" },
          op: "in",
          right: { value: "frg,plg" },
        },
      }),
    )
    expect(screen.getByText("A comma-separated list of values.")).toBeInTheDocument()
  })

  it("are not offered by an agent that cannot run them", async () => {
    const { user } = inspect(
      {
        id: "check",
        type: "condition",
        predicate: { type: "succeeded", node: "list_tasks" },
        position: at,
      },
      { agent: agentConnection({ capabilities: ["interactiveWorkflows"] }) },
    )
    await user.click(screen.getByRole("combobox", { name: "Check" }))
    expect(await screen.findByRole("option", { name: "A node succeeded" })).toBeInTheDocument()
    expect(screen.queryByRole("option", { name: "Compares two values" })).toBeNull()
  })
})

describe("checklist deadline", () => {
  it("sets a deadline, which adds the Overdue port and output", async () => {
    const { user, onNode } = inspect({
      id: "prep",
      type: "checklist",
      items: [{ key: "agenda", label: "Agenda sent" }],
      completion: { type: "allRequired" },
      position: at,
    })
    await user.type(screen.getByRole("spinbutton", { name: "Deadline (minutes)" }), "30")
    const node = onNode.mock.lastCall?.[0] as GraphNode
    expect(node).toMatchObject({ deadlineMinutes: 30 })
    expect(outputPorts(node)).toEqual(["out", "overdue"])
    expect(screen.getByText(/ends through Overdue with the items ticked so far/)).toBeVisible()
  })
})

describe("showing private data in a Choice", () => {
  const choice = (source: ChoiceSource): GraphNode => ({
    id: "task",
    type: "dynamicChoice",
    prompt: "Which task?",
    source,
    format: { type: "json", items: "/tasks" },
    map: { value: "/key", label: "/summary" },
    position: at,
  })

  it("is offered for a command's output, never for a secret variable", async () => {
    const { user, onNode } = inspect(
      choice({ type: "output", reference: { node: "list_tasks", output: "stdout" } }),
    )
    await user.click(
      screen.getByRole("switch", { name: "Show values from this output as options" }),
    )
    expect(onNode).toHaveBeenLastCalledWith(expect.objectContaining({ showsSensitiveSource: true }))
    cleanup()
    inspect(choice({ type: "variable", reference: "projects.current.jira_token" }))
    expect(
      screen.queryByRole("switch", { name: "Show values from this output as options" }),
    ).toBeNull()
  })
})

describe("question extensions", () => {
  it("asks for a date, may be skipped, and is asked only when a condition holds", async () => {
    const { user, onNode } = inspect({
      id: "when",
      type: "question",
      prompt: "When is the follow-up?",
      answer: { type: "yesNo" },
      position: at,
    })
    await user.click(screen.getByRole("combobox", { name: "Answer" }))
    await user.click(await screen.findByRole("option", { name: "Date or time" }))
    await user.click(screen.getByRole("switch", { name: "An answer is required" }))
    await user.click(screen.getByRole("switch", { name: "Ask only when" }))
    const node = onNode.mock.lastCall?.[0] as GraphNode
    expect(node).toMatchObject({
      answer: { type: "dateTime", mode: "date" },
      required: false,
      // The first condition that fits: an earlier output equals a value.
      visibleWhen: { type: "equals", reference: { node: "list_tasks", output: "exitCode" } },
    })
    expect(outputPorts(node)).toEqual(["out", "skipped"])
  })
})

describe("Run command and Build URL", () => {
  it("never writes a shell command line: one item per line, limits, and asking first", async () => {
    const { user, onNode } = inspect({
      id: "run",
      type: "command",
      command: { type: "template", template: "" },
      policy: DEFAULT_POLICY,
      position: at,
    })
    await user.type(
      screen.getByRole("textbox", { name: "Program and arguments" }),
      "bonprix{Enter}start{Enter}--frg",
    )
    await user.type(screen.getByRole("spinbutton", { name: "Output kept (KiB)" }), "999")
    await user.click(screen.getByRole("combobox", { name: "When it fails" }))
    await user.click(
      await screen.findByRole("option", { name: "Ask me (retry, continue or cancel)" }),
    )
    await user.click(screen.getByRole("switch", { name: "Ask before running" }))
    expect(onNode.mock.lastCall?.[0]).toMatchObject({
      command: { type: "template", template: "bonprix\nstart\n--frg" },
      maxOutputKib: 256,
      policy: { onError: "ask" },
      confirm: { prompt: "Run this command?" },
    })
    expect(screen.getByText(/private data: they never appear in the history/)).toBeVisible()
  })

  it("an Interactive Terminal takes Run Command's fields without its limits", async () => {
    const { user, onNode } = inspect({
      id: "shell",
      type: "terminal",
      command: { type: "template", template: "" },
      policy: DEFAULT_POLICY,
      position: at,
    })
    expect(screen.getAllByRole("heading", { name: "Interactive terminal" }).length).toBeGreaterThan(
      0,
    )
    // No time limit or output limit: the user ends the session.
    expect(screen.queryByRole("spinbutton", { name: "Time limit (seconds)" })).toBeNull()
    expect(screen.queryByRole("spinbutton", { name: "Output kept (KiB)" })).toBeNull()
    await user.type(
      screen.getByRole("textbox", { name: "Program and arguments" }),
      "bonprix{Enter}shell",
    )
    await user.type(
      screen.getByRole("textbox", { name: "Exit codes that count as success" }),
      "0, 130",
    )
    await user.click(screen.getByRole("switch", { name: "Ask before running" }))
    const node = onNode.mock.lastCall?.[0] as GraphNode
    expect(node).toMatchObject({
      type: "terminal",
      command: { type: "template", template: "bonprix\nshell" },
      acceptExitCodes: [0, 130],
      confirm: { prompt: "Run this command?" },
    })
    expect(node).not.toHaveProperty("timeoutSeconds")
    expect(node).not.toHaveProperty("maxOutputKib")
    expect(outputPorts(node)).toEqual(["out", "error"])
    // Both gates are named: running commands, and terminal sessions.
    expect(screen.getByText(/Settings › Modules › System/)).toBeVisible()
    expect(screen.getByText(/Terminal sessions must also be allowed/)).toBeVisible()
    expect(screen.getByText(/There is no time limit: you end the session/)).toBeVisible()
    expect(screen.queryByRole("alert")).toBeNull()
  })

  it("says so where the agent does not support terminal sessions, never by platform", () => {
    const node: GraphNode = {
      id: "shell",
      type: "terminal",
      command: { type: "template", template: "bonprix\nshell" },
      policy: DEFAULT_POLICY,
      position: at,
    }
    const terminal = (supported: boolean) => ({ id: "terminal", enabled: true, supported }) as never
    inspect(node, { modules: [terminal(false)] })
    expect(screen.getByRole("alert")).toHaveTextContent(
      "Terminal sessions are not supported by the agent on this computer",
    )
    cleanup()
    // Windows with an agent that supports sessions: no warning.
    const agent = vi
      .spyOn(navigator, "userAgent", "get")
      .mockReturnValue("Mozilla/5.0 (Windows NT 10.0; Win64; x64)")
    try {
      inspect(node, { modules: [terminal(true)] })
      expect(screen.queryByRole("alert")).toBeNull()
    } finally {
      agent.mockRestore()
    }
  })

  it("previews the encoded URL and refuses one that leaves the base's origin", async () => {
    const { user } = inspect({
      id: "url",
      type: "buildUrl",
      base: { type: "template", template: "{{ projects.current.jira_base_url }}" },
      path: [{ type: "template", template: "{{ steps.task.output.value }}" }],
      position: at,
    })
    await user.type(
      screen.getByRole("textbox", { name: "Sample value of projects.current.jira_base_url" }),
      "https://jira.example.test",
    )
    const sample = screen.getByRole("textbox", { name: "Sample value of steps.task.output.value" })
    await user.type(sample, "../evil")
    expect(screen.getByRole("status")).toHaveTextContent("https://jira.example.test/..%2Fevil")
    await user.clear(sample)
    await user.type(sample, "..")
    expect(screen.getByRole("alert")).toHaveTextContent("A path segment is . or ..")
  })
})

describe("the variable picker in the new fields", () => {
  it("offers workflow, step and project variables in a prompt, and no secret", async () => {
    const catalog: CatalogEntry[] = [
      {
        reference: "projects.current.jira_base_url",
        label: "JIRA base URL",
        group: "project",
        valueType: { type: "string" },
        availability: "available",
      },
      {
        reference: "workflow.state",
        label: "Business state",
        group: "workflow",
        valueType: { type: "string" },
        availability: "runtimeOnly",
      },
      {
        reference: "steps.list_tasks.stdout",
        label: "Task list output",
        group: "stepOutput",
        valueType: { type: "string" },
        availability: "runtimeOnly",
      },
      {
        reference: "projects.current.jira_token",
        label: "JIRA token",
        group: "project",
        valueType: { type: "secretRef" },
        availability: "available",
      },
    ]
    // The agent filters like `CatalogFilter::matches` (mirrored by `matchesFilter`).
    api.listVariables.mockImplementation((_context, filter) =>
      Promise.resolve(catalog.filter((entry) => matchesFilter(entry, filter))),
    )
    const { user } = inspect(
      {
        id: "task",
        type: "dynamicChoice",
        prompt: "",
        source: { type: "output", reference: { node: "list_tasks", output: "stdout" } },
        format: { type: "json", items: "" },
        map: { value: "/key", label: "/summary" },
        position: at,
      },
      {
        agent: agentConnection({
          capabilities: ["interactiveWorkflows", "decisionWorkflows", "variables"],
        }),
      },
    )
    const prompt = screen.getByRole("combobox", { name: /^Question/ })
    await user.type(prompt, "{{{{")
    await waitFor(() => {
      const labels = screen.getAllByRole("option").map((o) => o.textContent)
      expect(labels.some((l) => l.includes("JIRA base URL"))).toBe(true)
      expect(labels.some((l) => l.includes("Business state"))).toBe(true)
      expect(labels.some((l) => l.includes("Task list output"))).toBe(true)
    })
    // A secret never becomes text: the picker asks for text, and none is offered.
    expect(api.listVariables).toHaveBeenLastCalledWith(
      expect.anything(),
      expect.objectContaining({ compatibleWith: { type: "text", multiline: false } }),
    )
    expect(screen.getAllByRole("option").some((o) => o.textContent.includes("JIRA token"))).toBe(
      false,
    )
  })
})

describe("in Polish", () => {
  afterEach(async () => {
    await i18n.changeLanguage("en")
  })

  it("shows the decision inspectors in Polish", async () => {
    await i18n.changeLanguage("pl")
    inspect({
      id: "run",
      type: "command",
      command: { type: "template", template: "" },
      policy: DEFAULT_POLICY,
      position: at,
    })
    expect(screen.getAllByRole("heading", { name: "Uruchom polecenie" }).length).toBeGreaterThan(0)
    expect(screen.getByRole("textbox", { name: "Program i argumenty" })).toBeInTheDocument()
    expect(screen.getByRole("switch", { name: "Zapytaj przed uruchomieniem" })).toBeInTheDocument()
  })
})
