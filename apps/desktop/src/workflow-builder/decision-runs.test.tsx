// @vitest-environment jsdom
import "@testing-library/jest-dom/vitest"

import { cleanup, screen, waitFor, within } from "@testing-library/react"
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest"

import en from "@/i18n/locales/en/runs.json"
import pl from "@/i18n/locales/pl/runs.json"
import type { LiveExecution } from "@/lib/executions"
import type {
  ActionType,
  Interaction,
  NodeReport,
  PendingRun,
  TranscriptEntry,
  Workflow,
  WorkflowGraph,
} from "@/lib/types"
import { api, resetApi } from "@/test/api-mock"
import { installDomStubs } from "@/test/dom"
import { ACTION_TYPES, action, agentConnection } from "@/test/fixtures"
import { renderWithApp } from "@/test/render"
import { resetBackend } from "@/test/tauri"

import { takeRequestedSession } from "@/modules/terminal/model"

import { PendingTasks, usePendingRuns } from "./pending-tasks"
import { SEARCH_FROM, answerProblem, dateTimeFits } from "./run-interaction-model"
import { RunView } from "./run-view"
import { buildTest, defaultSource, revisionsSummary } from "./test-run-model"
import { TestRunPanel } from "./test-run-panel"

vi.mock("@/lib/api", async () => (await import("@/test/api-mock")).apiModule)
vi.mock("@tauri-apps/api/event", async () => (await import("@/test/tauri")).eventModule)

// Scenario fixtures (IDW-AUDIT §5): three tasks, the Jira base URL from a
// variable resolved to the test host; never a real host.
const TASKS = [
  { value: "BP-1255", label: "Fix login", description: "In progress", group: "Sprint 12" },
  { value: "BP-1256", label: "Export report", description: "To do", group: "Sprint 12" },
  { value: "BP-1257", label: "Update docs", description: "To do", group: "Backlog" },
]
const JIRA_URL = "https://jira.example.test/browse/BP-1256"

const decisions = agentConnection({
  capabilities: [
    "workflows",
    "backgroundExecutions",
    "interactiveWorkflows",
    "decisionWorkflows",
  ] as never,
})

/** The item at `index`; fails the test when there is none. */
function at<T>(list: readonly T[], index: number): T {
  const item = list[index]
  if (item === undefined) throw new Error(`no item ${index}`)
  return item
}

function run(interactions: Interaction[], change: Partial<PendingRun> = {}): PendingRun {
  return {
    execution: "e-1",
    workflow: "w-1",
    workflowName: "After Meeting",
    trigger: "event",
    startedAt: 1_700_000_000_000,
    updatedAt: 1_700_000_000_000,
    interactions,
    ...change,
  }
}

function pendingTasks(runs: PendingRun[], reload = vi.fn(), agent = decisions) {
  return renderWithApp(<PendingTasks runs={runs} reload={reload} />, { agent })
}

beforeAll(() => {
  installDomStubs()
})

beforeEach(() => {
  resetApi()
  resetBackend()
  api.answerInteraction.mockResolvedValue(null)
  api.getRunTranscript.mockResolvedValue([])
})

afterEach(() => {
  cleanup()
})

describe("Decision interactions", () => {
  const task: Interaction = {
    node: "task",
    label: "Task",
    type: "dynamicChoice",
    prompt: "Which task?",
    options: TASKS,
  }

  it("offers dynamic options with descriptions and groups, never preselected", async () => {
    const { user } = pendingTasks([run([task])])
    const group = screen.getByRole("radiogroup", { name: "Which task?" })
    expect(within(group).getByText("Sprint 12")).toBeInTheDocument()
    expect(within(group).getByText("Backlog")).toBeInTheDocument()
    expect(within(group).getAllByText("To do")).toHaveLength(2)
    const radios = within(group).getAllByRole("radio")
    expect(radios).toHaveLength(3)
    for (const radio of radios) expect(radio).not.toBeChecked()
    const choose = screen.getByRole("button", { name: "Choose" })
    expect(choose).toBeDisabled()
    await user.click(screen.getByRole("radio", { name: /Export report/ }))
    await user.click(choose)
    expect(api.answerInteraction).toHaveBeenCalledWith("e-1", "task", {
      type: "choice",
      selected: ["BP-1256"],
    })
  })

  it("never preselects even a single option", () => {
    pendingTasks([run([{ ...task, options: [at(TASKS, 0)] }])])
    expect(screen.getByRole("radio", { name: /Fix login/ })).not.toBeChecked()
    expect(screen.getByRole("button", { name: "Choose" })).toBeDisabled()
  })

  it("renders option texts as text, never markup", () => {
    pendingTasks([
      run([{ ...task, options: [{ value: "x", label: "<b>bold</b>", description: "<i>d</i>" }] }]),
    ])
    expect(screen.getByText("<b>bold</b>")).toBeInTheDocument()
    expect(document.querySelector("b")).toBeNull()
  })

  it("searches long option lists", async () => {
    const options = Array.from({ length: SEARCH_FROM + 4 }, (_, i) => ({
      value: `T-${i}`,
      label: `Task number ${i}`,
    }))
    const { user } = pendingTasks([run([{ ...task, options }])])
    expect(screen.getAllByRole("radio")).toHaveLength(options.length)
    await user.type(screen.getByRole("searchbox", { name: "Search the options" }), "number 17")
    expect(screen.getAllByRole("radio")).toHaveLength(1)
    await user.clear(screen.getByRole("searchbox"))
    await user.type(screen.getByRole("searchbox"), "nothing like it")
    expect(screen.getByText(/No option matches/)).toBeInTheDocument()
  })

  it("keeps several choices within min and max", async () => {
    const { user } = pendingTasks([run([{ ...task, multiple: true, min: 2, max: 2 }])])
    const choose = screen.getByRole("button", { name: "Choose" })
    await user.click(screen.getByRole("checkbox", { name: /Fix login/ }))
    expect(choose).toBeDisabled()
    await user.click(screen.getByRole("checkbox", { name: /Update docs/ }))
    await user.click(choose)
    expect(api.answerInteraction).toHaveBeenCalledWith("e-1", "task", {
      type: "choice",
      selected: ["BP-1255", "BP-1257"],
    })
  })

  it("says when there is nothing to choose", () => {
    pendingTasks([run([{ ...task, options: [] }])])
    expect(screen.getByText("There is nothing to choose from.")).toBeInTheDocument()
  })

  it("asks consent for a program, showing only the program", async () => {
    const consent: Interaction = {
      node: "list_tasks",
      type: "consent",
      executable: "/opt/bonprix/bin/bonprix",
      workingDirectory: "/home/dev/project",
    }
    const { user } = pendingTasks([run([consent])])
    expect(screen.getByText("/opt/bonprix/bin/bonprix")).toBeInTheDocument()
    expect(screen.getByText("/home/dev/project")).toBeInTheDocument()
    await user.click(screen.getByRole("button", { name: "Allow and remember" }))
    expect(api.answerInteraction).toHaveBeenLastCalledWith("e-1", "list_tasks", {
      type: "consent",
      allow: true,
    })
    await user.click(screen.getByRole("button", { name: "Deny" }))
    expect(api.answerInteraction).toHaveBeenLastCalledWith("e-1", "list_tasks", {
      type: "consent",
      allow: false,
    })
  })

  it("confirms an action showing its URL", async () => {
    const open: Interaction = {
      node: "open_jira",
      type: "confirmAction",
      prompt: "Open the task in Jira?",
      target: JIRA_URL,
    }
    const { user } = pendingTasks([run([open])])
    expect(screen.getByText(JIRA_URL)).toBeInTheDocument()
    await user.click(screen.getByRole("button", { name: "Continue" }))
    expect(api.answerInteraction).toHaveBeenLastCalledWith("e-1", "open_jira", {
      type: "yesNo",
      value: true,
    })
    await user.click(screen.getByRole("button", { name: "Don't continue" }))
    expect(api.answerInteraction).toHaveBeenLastCalledWith("e-1", "open_jira", {
      type: "yesNo",
      value: false,
    })
  })

  it("offers retry and continue after a failure", async () => {
    const failure: Interaction = {
      node: "list_tasks",
      label: "List tasks",
      type: "failure",
      code: "command-exit",
      message: "the command exited with 2",
    }
    const { user } = pendingTasks([run([failure])])
    expect(screen.getByText("A step failed")).toBeInTheDocument()
    expect(screen.getByText("command-exit")).toBeInTheDocument()
    expect(screen.getByText("the command exited with 2")).toBeInTheDocument()
    await user.click(screen.getByRole("button", { name: "Retry" }))
    expect(api.answerInteraction).toHaveBeenLastCalledWith("e-1", "list_tasks", { type: "retry" })
    await user.click(screen.getByRole("button", { name: "Continue anyway" }))
    expect(api.answerInteraction).toHaveBeenLastCalledWith("e-1", "list_tasks", {
      type: "continueAfterFailure",
    })
    expect(screen.getByRole("button", { name: "Cancel run" })).toBeInTheDocument()
  })

  it("explains an interrupted step and never reruns it without a choice", async () => {
    const interrupted: Interaction = {
      node: "start_task",
      label: "Start task",
      type: "interrupted",
      effect: "modifies",
    }
    const { user } = pendingTasks([run([interrupted])])
    expect(screen.getByText(/may have run completely, partly or not at all/)).toBeInTheDocument()
    expect(api.answerInteraction).not.toHaveBeenCalled()
    await user.click(screen.getByRole("button", { name: "Run it again" }))
    expect(api.answerInteraction).toHaveBeenLastCalledWith("e-1", "start_task", { type: "retry" })
    await user.click(screen.getByRole("button", { name: "It finished: continue" }))
    expect(api.answerInteraction).toHaveBeenLastCalledWith("e-1", "start_task", {
      type: "markDone",
    })
  })

  it("shows an event wait with its timeout and nothing to answer", () => {
    pendingTasks([
      run([{ node: "ended", type: "event", source: "calls.meetingEnded", timeoutMinutes: 90 }]),
    ])
    expect(screen.getByText("Waiting for “Meeting ended (manual key)”")).toBeInTheDocument()
    expect(screen.getByText(/within 90 minutes/)).toBeInTheDocument()
    expect(screen.queryByRole("button", { name: "Continue" })).toBeNull()
  })

  it("continues a Wait for User", async () => {
    const { user } = pendingTasks([
      run([{ node: "ready", type: "waitForUser", prompt: "Tell me when the build is green" }]),
    ])
    expect(screen.getByText("Tell me when the build is green")).toBeInTheDocument()
    await user.click(screen.getByRole("button", { name: "Continue" }))
    expect(api.answerInteraction).toHaveBeenCalledWith("e-1", "ready", { type: "continue" })
  })

  it("answers a date question as local ISO text", async () => {
    const { user } = pendingTasks([
      run([
        {
          node: "due",
          type: "question",
          prompt: "Due date?",
          answer: { type: "dateTime", mode: "date", min: "2026-01-01" },
        },
      ]),
    ])
    const field = screen.getByLabelText("Due date?", { selector: "input" })
    expect(field).toHaveAttribute("type", "date")
    expect(field).toHaveAttribute("min", "2026-01-01")
    await user.type(field, "2026-12-03")
    await user.click(screen.getByRole("button", { name: "Answer" }))
    expect(api.answerInteraction).toHaveBeenCalledWith("e-1", "due", {
      type: "dateTime",
      value: "2026-12-03",
    })
  })

  it("pre-fills a default without answering it, and skips an optional question", async () => {
    const { user } = pendingTasks([
      run([
        {
          node: "minutes",
          type: "question",
          prompt: "How many minutes?",
          answer: { type: "number", min: 0 },
          optional: true,
          default: "15",
        },
      ]),
    ])
    expect(screen.getByLabelText("How many minutes?")).toHaveValue(15)
    expect(api.answerInteraction).not.toHaveBeenCalled()
    await user.click(screen.getByRole("button", { name: "Skip" }))
    expect(api.answerInteraction).toHaveBeenCalledWith("e-1", "minutes", { type: "skip" })
  })

  it("leaves a text pattern to the agent and shows its verdict", async () => {
    api.answerInteraction.mockRejectedValue(new Error("the answer does not have the required form"))
    const { user } = pendingTasks([
      run([
        {
          node: "key",
          type: "question",
          prompt: "Task key?",
          // `\d` is Unicode in the engine and ASCII in JavaScript: this
          // window does not judge patterns.
          answer: { type: "text", pattern: "[A-Z]+-\\d+" } as never,
        },
      ]),
    ])
    await user.type(screen.getByLabelText("Task key?"), "BP-١٢٥٦")
    const submit = screen.getByRole("button", { name: "Answer" })
    expect(submit).toBeEnabled()
    await user.click(submit)
    expect(api.answerInteraction).toHaveBeenCalledWith("e-1", "key", {
      type: "text",
      value: "BP-١٢٥٦",
    })
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "the answer does not have the required form",
    )
  })

  it("checks a number step and text lengths as the engine does", async () => {
    const { user } = pendingTasks([
      run([
        {
          node: "minutes",
          type: "question",
          prompt: "Minutes?",
          answer: { type: "number", step: 15 } as never,
        },
        {
          node: "note",
          type: "question",
          prompt: "Note?",
          answer: { type: "text", minLength: 3, maxLength: 5 },
        },
      ]),
    ])
    const [minutesSubmit, noteSubmit] = screen.getAllByRole("button", { name: "Answer" })
    await user.type(screen.getByLabelText("Minutes?"), "20")
    expect(screen.getByText("The number must be a multiple of 15.")).toBeInTheDocument()
    expect(minutesSubmit).toBeDisabled()
    await user.clear(screen.getByLabelText("Minutes?"))
    await user.type(screen.getByLabelText("Minutes?"), "-30")
    expect(minutesSubmit).toBeEnabled()
    // Required by its minimum: nothing said until something is typed.
    expect(noteSubmit).toBeDisabled()
    expect(screen.queryByText(/at least 3 characters/)).toBeNull()
    await user.type(screen.getByLabelText("Note?"), " a ")
    expect(screen.getByText("The answer needs at least 3 characters.")).toBeInTheDocument()
    await user.clear(screen.getByLabelText("Note?"))
    await user.type(screen.getByLabelText("Note?"), "żółw")
    expect(noteSubmit).toBeEnabled()
  })

  it("judges lengths, steps and dates like the engine", () => {
    // Code points, like `chars().count()`: an emoji is one character.
    expect(answerProblem({ type: "text", maxLength: 2 }, "😀😀")).toBeNull()
    expect(answerProblem({ type: "text", minLength: 1 }, "   ")).toBe("An answer is required.")
    expect(answerProblem({ type: "number", step: 5 } as never, "-10")).toBeNull()
    expect(answerProblem({ type: "number", step: 5 } as never, "-7")).not.toBeNull()
    expect(dateTimeFits("date", "2026-02-29")).toBe(false)
    expect(dateTimeFits("date", "2028-02-29")).toBe(true)
    expect(dateTimeFits("time", "24:00")).toBe(false)
    expect(dateTimeFits("dateTime", "2026-12-01T09:30")).toBe(true)
  })

  it("shows an Interactive Terminal: the program, Open terminal and Continue", async () => {
    const terminal = { id: "terminal", enabled: true, supported: true } as never
    const navigate = vi.fn()
    const session: Interaction = {
      node: "shell",
      type: "terminalSession",
      session: 9,
      program: "/opt/bonprix/bin/bonprix",
    }
    const { user } = renderWithApp(<PendingTasks runs={[run([session])]} reload={vi.fn()} />, {
      agent: decisions,
      modules: [terminal],
      navigate,
    })
    expect(screen.getByText("/opt/bonprix/bin/bonprix")).toBeInTheDocument()
    expect(screen.getByText(/the step then has no exit code/)).toBeInTheDocument()
    await user.click(screen.getByRole("button", { name: "Open terminal" }))
    expect(navigate).toHaveBeenCalledWith("terminal/terminals")
    expect(takeRequestedSession([{ id: 9 }])).toBe(9)
    await user.click(screen.getByRole("button", { name: "Continue without waiting" }))
    expect(api.answerInteraction).toHaveBeenCalledWith("e-1", "shell", { type: "continue" })
    cleanup()
    // Where sessions are refused (Windows), no way to a terminal; Continue stays.
    renderWithApp(<PendingTasks runs={[run([session])]} reload={vi.fn()} />, {
      agent: decisions,
      modules: [{ ...(terminal as object), supported: false } as never],
    })
    expect(screen.queryByRole("button", { name: "Open terminal" })).toBeNull()
    expect(screen.getByRole("button", { name: "Continue without waiting" })).toBeInTheDocument()
    // The text does not point to a terminal that cannot be opened.
    expect(screen.queryByText(/Open terminal/)).toBeNull()
    expect(screen.getByText(/When the session ends, the run goes on by itself/)).toBeInTheDocument()
  })

  it("offers every terminal session the run started, but not twice", () => {
    const terminal = { id: "terminal", enabled: true, supported: true } as never
    const session: Interaction = {
      node: "shell",
      type: "terminalSession",
      session: 9,
      program: "/bin/zsh",
    }
    renderWithApp(
      <PendingTasks
        runs={[run([session], { terminalSessions: [4, 9, 5], terminalSessionId: 9 })]}
        reload={vi.fn()}
      />,
      { agent: decisions, modules: [terminal] },
    )
    // The card's own button for 9, and one per other session.
    expect(screen.getAllByRole("button", { name: /^Open terminal/ })).toHaveLength(3)
    expect(screen.getByRole("button", { name: "Open terminal 1" })).toBeInTheDocument()
    expect(screen.getByRole("button", { name: "Open terminal 2" })).toBeInTheDocument()
  })

  it("shows a checklist's deadline and when it is overdue", () => {
    const checklist = (dueAt: number): Interaction => ({
      node: "after",
      type: "checklist",
      items: [{ key: "a", label: "A", required: true }],
      completion: { type: "all" },
      autoContinue: true,
      deadlineMinutes: 60,
      dueAt,
    })
    pendingTasks([run([checklist(Date.now() + 3_600_000)])])
    expect(screen.getByText(/^Due /)).toBeInTheDocument()
    expect(screen.queryByText(/Overdue since/)).toBeNull()
    cleanup()
    pendingTasks([run([checklist(Date.now() - 60_000)])])
    expect(screen.getByText(/Overdue since/)).toBeInTheDocument()
  })

  it("keeps a run with interactions this app cannot show cancellable", () => {
    pendingTasks([run([], { unsupported: true })])
    expect(screen.getByText(/need a newer version of DeckPilot/)).toBeInTheDocument()
    expect(screen.getByRole("button", { name: "Cancel run" })).toBeEnabled()
  })
})

describe("The paused run", () => {
  const minutes: Interaction = {
    node: "minutes",
    label: "Minutes",
    type: "question",
    prompt: "How many minutes?",
    answer: { type: "number" },
  }
  const transcript: TranscriptEntry[] = [
    { node: "team", label: "Team", answer: "CoreDev" },
    { node: "token", label: "Token", answer: "••••", sensitive: true },
    { node: "task", label: "Task", answer: "BP-1256" },
    { node: "minutes", label: "Minutes" },
  ]

  it("shows revision, business state, test flag, current step and previous answers", async () => {
    api.getRunTranscript.mockResolvedValue(transcript)
    renderWithApp(
      <PendingTasks
        runs={[run([minutes], { revision: 3, businessState: "Planning", test: true })]}
        reload={vi.fn()}
        currentRevision={() => 5}
      />,
      { agent: decisions },
    )
    expect(screen.getByText("Runs on revision 3; current is 5")).toBeInTheDocument()
    expect(screen.getByText("State: Planning")).toBeInTheDocument()
    expect(screen.getByText("Test run")).toBeInTheDocument()
    const answers = await screen.findByRole("region", { name: "Previous answers" })
    expect(within(answers).getByText("CoreDev")).toBeInTheDocument()
    expect(within(answers).getByText("BP-1256")).toBeInTheDocument()
    expect(within(answers).getByLabelText("Hidden: sensitive answer")).toHaveTextContent("••••")
    expect(screen.getByText(/Current step: Minutes · step 4/)).toBeInTheDocument()
  })

  it("never shows a sensitive answer even when a value came along", async () => {
    api.getRunTranscript.mockResolvedValue([
      { node: "token", label: "Token", answer: "s3cr3t", sensitive: true },
    ])
    pendingTasks([run([minutes])])
    await screen.findByRole("region", { name: "Previous answers" })
    expect(screen.queryByText("s3cr3t")).toBeNull()
  })

  it("goes back to the previous question when nothing acted since", async () => {
    api.getRunTranscript.mockResolvedValue(transcript)
    api.rewindInteraction.mockResolvedValue(null)
    const reload = vi.fn()
    const { user } = pendingTasks([run([minutes], { back: { to: "task" } })], reload)
    const back = await screen.findByRole("button", { name: "Back to Task" })
    await user.click(back)
    expect(api.rewindInteraction).toHaveBeenCalledWith("e-1", "task")
    await waitFor(() => {
      expect(reload).toHaveBeenCalled()
    })
  })

  it("disables Back after a side effect, naming the step", async () => {
    api.getRunTranscript.mockResolvedValue(transcript)
    const { user } = pendingTasks([run([minutes], { back: { blockedBy: "start_task" } })])
    const back = await screen.findByRole("button", { name: "Back" })
    expect(back).toBeDisabled()
    expect(screen.getByText(/“start_task” opened or changed something since/)).toBeInTheDocument()
    await user.click(back)
    expect(api.rewindInteraction).not.toHaveBeenCalled()
  })

  it("disables Back with the agent's reason when it refuses", async () => {
    api.getRunTranscript.mockResolvedValue(transcript)
    api.rewindInteraction.mockRejectedValue({
      code: "agent.invalidRequest",
      message: "start_task opened or changed something since; going back would repeat it",
      params: { reason: "rewindRefused" },
    })
    const { user } = pendingTasks([run([minutes], { back: { to: "task" } })])
    await user.click(await screen.findByRole("button", { name: "Back to Task" }))
    const back = await screen.findByRole("button", { name: "Back" })
    expect(back).toBeDisabled()
    expect(screen.getByText(/going back would repeat it/)).toBeInTheDocument()
    expect(screen.queryByRole("alert")).toBeNull()
  })

  it("uses the agent's Back target when it says", async () => {
    api.getRunTranscript.mockResolvedValue(transcript)
    api.rewindInteraction.mockResolvedValue(null)
    const { user } = pendingTasks([run([minutes], { back: { to: "team" } })])
    await user.click(await screen.findByRole("button", { name: "Back to Team" }))
    expect(api.rewindInteraction).toHaveBeenCalledWith("e-1", "team")
  })

  it("opens the run's terminal session where terminals work", async () => {
    const terminal = {
      id: "terminal",
      enabled: true,
      supported: true,
    } as never
    const navigate = vi.fn()
    const { user } = renderWithApp(
      <PendingTasks runs={[run([minutes], { terminalSessionId: 7 })]} reload={vi.fn()} />,
      { agent: decisions, modules: [terminal], navigate },
    )
    await user.click(screen.getByRole("button", { name: "Open terminal" }))
    expect(navigate).toHaveBeenCalledWith("terminal/terminals")
    expect(takeRequestedSession([{ id: 3 }, { id: 7 }])).toBe(7)
    // Used up once.
    expect(takeRequestedSession([{ id: 7 }])).toBeNull()
    cleanup()
    // Windows: the module is not supported; no session: nothing to open.
    renderWithApp(
      <PendingTasks runs={[run([minutes], { terminalSessionId: 7 })]} reload={vi.fn()} />,
      { agent: decisions, modules: [{ ...(terminal as object), supported: false } as never] },
    )
    expect(screen.queryByRole("button", { name: "Open terminal" })).toBeNull()
    cleanup()
    renderWithApp(<PendingTasks runs={[run([minutes])]} reload={vi.fn()} />, {
      agent: decisions,
      modules: [terminal],
    })
    expect(screen.queryByRole("button", { name: "Open terminal" })).toBeNull()
  })

  it("offers no Back without an earlier question, and none without decision workflows", async () => {
    // Answers exist, but the agent names no question to go back to.
    api.getRunTranscript.mockResolvedValue(transcript)
    pendingTasks([run([minutes])])
    expect(await screen.findByRole("button", { name: "Back" })).toBeDisabled()
    expect(screen.getByText(/there is no earlier question/)).toBeInTheDocument()
    cleanup()
    renderWithApp(<PendingTasks runs={[run([minutes])]} reload={vi.fn()} />)
    expect(screen.queryByRole("button", { name: /Back/ })).toBeNull()
    expect(api.getRunTranscript).toHaveBeenCalledTimes(1)
  })
})

/** Pending tasks as the window reads them from the agent (`usePendingRuns`). */
function Pending() {
  const { runs, reload } = usePendingRuns()
  return <PendingTasks runs={runs} reload={reload} />
}

describe("Scenario D: a paused run after a reload", () => {
  it("shows the paused run again with its previous answers", async () => {
    const paused = run(
      [
        {
          node: "task",
          label: "Task",
          type: "dynamicChoice",
          prompt: "Which task?",
          options: TASKS,
        },
      ],
      { revision: 1 },
    )
    api.listPendingInteractions.mockResolvedValue([paused])
    api.getRunTranscript.mockResolvedValue([
      { node: "team", label: "Team", answer: "CoreDev" },
      { node: "list", label: "List tasks?", answer: "yes" },
      { node: "task", label: "Task" },
    ])
    renderWithApp(<Pending />, { agent: decisions })
    expect(await screen.findByRole("article", { name: "After Meeting" })).toBeInTheDocument()
    expect(await screen.findByText("CoreDev")).toBeInTheDocument()
    // The window closes and opens again (or the agent restarted): the run
    // and its answers are read from the agent, nothing was kept here.
    cleanup()
    renderWithApp(<Pending />, { agent: decisions })
    expect(await screen.findByRole("article", { name: "After Meeting" })).toBeInTheDocument()
    expect(await screen.findByText("CoreDev")).toBeInTheDocument()
    expect(screen.getAllByRole("radio")).toHaveLength(3)
    expect(api.listPendingInteractions).toHaveBeenCalledTimes(2)
    expect(api.getRunTranscript).toHaveBeenCalledWith("e-1")
  })
})

describe("Scenario A, run side", () => {
  it("CoreDev → Yes → mocked command → three tasks → BP-1256 → 30 minutes → open URL → checklist → done", async () => {
    const reload = vi.fn()
    const answered: unknown[] = []
    api.answerInteraction.mockImplementation((_, node, answer) => {
      answered.push([node, answer])
      return Promise.resolve(null)
    })
    api.setChecklistItem.mockResolvedValue(null)
    const steps: Interaction[] = [
      {
        node: "team",
        type: "question",
        prompt: "Which meeting was it?",
        answer: {
          type: "choice",
          branch: true,
          options: [
            { key: "scrum", label: "Scrum" },
            { key: "hr", label: "HR" },
            { key: "coredev", label: "CoreDev" },
          ],
        },
      },
      { node: "list", type: "question", prompt: "List your tasks?", answer: { type: "yesNo" } },
      // The command ran (mocked) and printed the three tasks.
      { node: "task", type: "dynamicChoice", prompt: "Which task?", options: TASKS },
      {
        node: "minutes",
        type: "question",
        prompt: "How many minutes?",
        answer: { type: "number" },
      },
      { node: "open_jira", type: "confirmAction", prompt: "Open the task?", target: JIRA_URL },
      {
        node: "after",
        type: "checklist",
        title: "After the meeting",
        items: [
          { key: "worklog", label: "Log the time", required: true },
          { key: "notes", label: "Write notes", required: true },
        ],
        completion: { type: "allRequired" },
        autoContinue: true,
      },
    ]
    const view = renderWithApp(<PendingTasks runs={[run([at(steps, 0)])]} reload={reload} />, {
      agent: decisions,
    })
    const show = (step: Interaction, change: Partial<PendingRun> = {}) => {
      view.rerender(<PendingTasks runs={[run([step], change)]} reload={reload} />)
    }
    const { user } = view
    await user.click(screen.getByRole("button", { name: "CoreDev" }))
    show(at(steps, 1))
    await user.click(screen.getByRole("button", { name: "Yes" }))
    show(at(steps, 2))
    expect(screen.getAllByRole("radio")).toHaveLength(3)
    expect(screen.getByRole("button", { name: "Choose" })).toBeDisabled()
    await user.click(screen.getByRole("radio", { name: /Export report/ }))
    await user.click(screen.getByRole("button", { name: "Choose" }))
    show(at(steps, 3))
    await user.type(screen.getByLabelText("How many minutes?"), "30")
    await user.click(screen.getByRole("button", { name: "Answer" }))
    show(at(steps, 4))
    expect(screen.getByText(JIRA_URL)).toBeInTheDocument()
    await user.click(screen.getByRole("button", { name: "Continue" }))
    show(at(steps, 5))
    await user.click(screen.getByRole("checkbox", { name: "Log the time" }))
    await user.click(screen.getByRole("checkbox", { name: "Write notes" }))
    expect(answered).toEqual([
      ["team", { type: "choice", selected: ["coredev"] }],
      ["list", { type: "yesNo", value: true }],
      ["task", { type: "choice", selected: ["BP-1256"] }],
      ["minutes", { type: "number", value: 30 }],
      ["open_jira", { type: "yesNo", value: true }],
    ])
    expect(api.setChecklistItem).toHaveBeenCalledWith("e-1", "after", "worklog", true)
    expect(api.setChecklistItem).toHaveBeenCalledWith("e-1", "after", "notes", true)
    // Done: nothing waits; the run view shows its result.
    view.rerender(<PendingTasks runs={[]} reload={reload} />)
    expect(screen.getByText("Nothing waits for you.")).toBeInTheDocument()
    cleanup()
    renderWithApp(
      <RunView
        run={finished({ state: "succeeded", businessState: "Done", revision: 2 })}
        pending={undefined}
        title={(n) => n}
        currentRevision={2}
        reload={vi.fn()}
      />,
    )
    expect(screen.getByText("After Meeting: Succeeded")).toBeInTheDocument()
    expect(screen.getByText("State: Done")).toBeInTheDocument()
    expect(screen.getByText("Revision 2")).toBeInTheDocument()
  })
})

function finished(change: Partial<LiveExecution> = {}): LiveExecution {
  return {
    id: "e-1",
    workflow: "w-1",
    workflowName: "After Meeting",
    profile: "profile-1",
    trigger: "app",
    state: "succeeded",
    startedAt: 1_700_000_000_000,
    finishedAt: 1_700_000_060_000,
    totalNodes: 8,
    completedNodes: 8,
    nodes: [],
    ...change,
  }
}

describe("The run view", () => {
  it("shows what is running now, with a command's status but never its output", () => {
    renderWithApp(
      <RunView
        run={finished({
          state: "running",
          completedNodes: 2,
          totalNodes: 8,
          runningNodes: ["list_tasks"],
          progress: { list_tasks: { message: "running bonprix" } },
          finishedAt: undefined,
        })}
        pending={undefined}
        title={(n) => (n === "list_tasks" ? "List tasks" : n)}
        reload={vi.fn()}
      />,
    )
    expect(screen.getByText("2 of 8 steps done")).toBeInTheDocument()
    expect(screen.getByText(/Running: List tasks/)).toBeInTheDocument()
    expect(screen.getByText(/running bonprix/)).toBeInTheDocument()
  })

  it("answers a paused run in place, with its progress", () => {
    renderWithApp(
      <RunView
        run={finished({ state: "waiting", completedNodes: 3, totalNodes: 8 })}
        pending={run([
          { node: "ready", label: "Ready", type: "waitForUser", prompt: "Build green?" },
        ])}
        title={(n) => n}
        reload={vi.fn()}
      />,
      { agent: decisions },
    )
    expect(screen.getByText(/Current step: Ready · 3 of 8 steps done/)).toBeInTheDocument()
    expect(screen.getByRole("button", { name: "Continue" })).toBeInTheDocument()
  })
})

describe("Test mode", () => {
  const openJira = action("a-open", "Open Jira", ACTION_TYPES.openUrl.id)
  const status = action("a-status", "Git status", ACTION_TYPES.gitStatus.id)
  const types: ActionType[] = [
    { ...ACTION_TYPES.openUrl, node: node("opens", [{ key: "url", label: "URL" }]) },
    { ...ACTION_TYPES.gitStatus, node: node("readOnly", [{ key: "branch", label: "Branch" }]) },
  ]
  const graph = {
    version: 2,
    nodes: [
      { id: "start", type: "trigger", position: { x: 0, y: 0 } },
      {
        id: "list_tasks",
        label: "List tasks",
        type: "command",
        position: { x: 0, y: 0 },
      },
      { id: "status", type: "action", action: status.id, position: { x: 0, y: 0 } },
      { id: "open_jira", type: "action", action: openJira.id, position: { x: 0, y: 0 } },
    ],
    edges: [],
  } as unknown as WorkflowGraph
  const workflow = { id: "w-1", name: "After Meeting", steps: [] } as unknown as Workflow
  const lookup = { actions: [openJira, status], types, workflows: [], projects: [] }

  function node(effect: "opens" | "readOnly", outputs: { key: string; label: string }[]) {
    return {
      version: 1,
      icon: null,
      outputs: outputs.map((o) => ({ ...o, kind: "text" as const, always: true })),
      timeoutMs: 1000,
      retrySafe: true,
      idempotent: true,
      changesContext: false,
      effect,
    }
  }

  function panel(change: Partial<Parameters<typeof TestRunPanel>[0]> = {}) {
    return renderWithApp(
      <TestRunPanel
        profileId="profile-1"
        workflow={workflow}
        graph={graph}
        lookup={lookup}
        revisions={{ head: 4, draft: false }}
        blocked={null}
        title={(n) => n}
        sensitive={() => false}
        onStarted={vi.fn()}
        {...change}
      />,
      { agent: decisions },
    )
  }

  it("never starts a real run, and allows side effects only when switched on", async () => {
    api.startWorkflowTest.mockResolvedValue(finished({ state: "running", trigger: "test" }))
    const { user } = panel()
    await user.click(screen.getByRole("button", { name: "Set up" }))
    // The current revision by default; no draft to offer.
    expect(screen.getByRole("radio", { name: "The current revision (4)" })).toBeChecked()
    expect(screen.queryByRole("radio", { name: "The draft" })).toBeNull()
    expect(screen.getByRole("switch", { name: "Allow real side effects" })).not.toBeChecked()
    await user.click(screen.getByLabelText("Output “stdout”"))
    await user.paste('{"tasks":[]}')
    await user.click(screen.getByRole("button", { name: "Start test run" }))
    expect(api.startWorkflowTest).toHaveBeenCalledTimes(1)
    const [, sent] = at(api.startWorkflowTest.mock.calls, 0)
    expect(sent.source).toEqual({ type: "revision", revision: 4 })
    expect(sent.mode.allowSideEffects).toBeUndefined()
    // The command and the action that opens something are mocked; the
    // read-only action runs for real.
    expect(sent.mode.mocks).toEqual({
      list_tasks: { exitCode: 0, outputs: { stdout: '{"tasks":[]}' } },
      open_jira: {},
    })
    await user.click(screen.getByRole("switch", { name: "Allow real side effects" }))
    expect(screen.getByText(/will open or change things for real/)).toBeInTheDocument()
    await user.click(screen.getByRole("button", { name: "Start test run" }))
    expect(at(api.startWorkflowTest.mock.calls, 1)[1].mode.allowSideEffects).toBe(true)
    expect(at(api.startWorkflowTest.mock.calls, 1)[1].source).toEqual({
      type: "revision",
      revision: 4,
    })
    expect(api.startWorkflow).not.toHaveBeenCalled()
    expect(api.runWorkflow).not.toHaveBeenCalled()
  })

  it("tests the draft when asked, and turns a mock off", async () => {
    const { user } = panel({ revisions: { head: 4, draft: true } })
    await user.click(screen.getByRole("button", { name: "Set up" }))
    await user.click(screen.getByRole("radio", { name: "The draft" }))
    await user.click(screen.getByRole("checkbox", { name: "Use a mock result for Open Jira" }))
    expect(screen.getByText(/Without a mock it is skipped/)).toBeInTheDocument()
    await user.click(screen.getByRole("button", { name: "Start test run" }))
    const [, sent] = at(api.startWorkflowTest.mock.calls, 0)
    expect(sent.source).toEqual({ type: "draft" })
    expect(Object.keys(sent.mode.mocks ?? {})).toEqual(["list_tasks"])
    expect(api.startWorkflow).not.toHaveBeenCalled()
  })

  it("shows the path taken and the values per step, masked where sensitive", () => {
    const report = (node: string, startedMs: number, change: Partial<NodeReport>): NodeReport => ({
      node,
      status: "succeeded",
      attempts: 1,
      startedMs,
      durationMs: 1,
      ...change,
    })
    panel({
      sensitive: (node, key) => node === "status" && key === "token",
      run: finished({
        trigger: "test",
        nodes: [
          report("open_jira", 30, {
            message: "skipped (test)",
            status: "skipped",
            output: {},
          }),
          report("list_tasks", 10, {
            message: "mocked (test)",
            output: { exitCode: "0", stdout: '{"tasks":[]}' },
          }),
          report("status", 20, { output: { branch: "main", token: "abc" } }),
          report("hr_branch", 0, { status: "skipped" }),
        ],
      }),
    })
    const path = screen.getByRole("region", { name: "Path taken" })
    const steps = within(path).getAllByRole("listitem")
    expect(steps.map((s) => s.textContent)).toEqual([
      expect.stringContaining("list_tasksmocked"),
      expect.stringContaining("statusran"),
      expect.stringContaining("open_jiraskipped (test)"),
    ])
    expect(within(path).queryByText('{"tasks":[]}')).toBeNull()
    expect(within(path).queryByText("abc")).toBeNull()
    expect(within(path).getByText("main")).toBeInTheDocument()
    expect(within(path).getAllByText("••••")).toHaveLength(2)
  })

  it("cannot start without knowing which definition to test", async () => {
    const { user } = panel({ revisions: null })
    await user.click(screen.getByRole("button", { name: "Set up" }))
    expect(screen.getByRole("button", { name: "Start test run" })).toBeDisabled()
    expect(screen.getByText(/revisions could not be read/)).toBeInTheDocument()
  })

  it("reads the head from the agent's list of revisions", () => {
    const info = revisionsSummary([
      { revision: 5, state: "draft" },
      { revision: 4, state: "published", head: true },
      { revision: 3, state: "published", head: false },
    ])
    expect(info).toEqual({ head: 4, draft: true })
    expect(defaultSource(info)).toEqual({ type: "revision", revision: 4 })
    expect(defaultSource({ draft: true })).toEqual({ type: "draft" })
    expect(defaultSource({ draft: false })).toBeNull()
  })

  it("builds no mocks and no side effects for a workflow without effects", () => {
    expect(buildTest("w", { type: "draft" }, [], {}, false, {})).toEqual({
      workflow: "w",
      source: { type: "draft" },
      mode: {},
    })
  })
})

/** Every key of a translation file, plural keys by their base. */
function keys(value: object, prefix = ""): string[] {
  return Object.entries(value).flatMap(([key, v]) =>
    typeof v === "string"
      ? [`${prefix}${key.replace(/_(zero|one|two|few|many|other)$/, "")}`]
      : keys(v as object, `${prefix}${key}.`),
  )
}

describe("Run texts", () => {
  it("exist in English and Polish alike", () => {
    expect(new Set(keys(pl))).toEqual(new Set(keys(en)))
  })
})
