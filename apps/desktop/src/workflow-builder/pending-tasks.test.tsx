// @vitest-environment jsdom
import "@testing-library/jest-dom/vitest"

import { act, cleanup, screen, waitFor } from "@testing-library/react"
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest"

import { notificationText } from "@/components/status-sources"
import type { PendingRun } from "@/lib/types"
import { api, resetApi } from "@/test/api-mock"
import { installDomStubs } from "@/test/dom"
import { agentConnection } from "@/test/fixtures"
import { renderWithApp } from "@/test/render"
import { emitBackend, resetBackend } from "@/test/tauri"

import { PENDING_EVENT, PendingTasks, PendingTasksEntry, checklistComplete } from "./pending-tasks"

vi.mock("@/lib/api", async () => (await import("@/test/api-mock")).apiModule)
vi.mock("@tauri-apps/api/event", async () => (await import("@/test/tauri")).eventModule)

function run(
  interactions: PendingRun["interactions"],
  change: Partial<PendingRun> = {},
): PendingRun {
  return {
    execution: "e-1",
    workflow: "w-1",
    workflowName: "Daily Scrum",
    trigger: "app",
    startedAt: 1_700_000_000_000,
    updatedAt: 1_700_000_000_000,
    interactions,
    ...change,
  }
}

const attended: PendingRun["interactions"][number] = {
  node: "attended",
  type: "question",
  prompt: "Did you attend the Scrum meeting?",
  answer: { type: "yesNo" },
}

const checklist: PendingRun["interactions"][number] = {
  node: "after_meeting",
  type: "checklist",
  title: "After the Scrum",
  items: [
    { key: "report_jira", label: "Report the meeting in JIRA", required: true, checked: true },
    { key: "update_worklog", label: "Update worklog", required: true },
    { key: "send_summary", label: "Send summary", required: true },
  ],
  completion: { type: "allRequired" },
  autoContinue: true,
}

const supported = agentConnection({
  capabilities: ["workflows", "backgroundExecutions", "interactiveWorkflows"],
})

beforeAll(() => {
  installDomStubs()
})

beforeEach(() => {
  resetApi()
  resetBackend()
})

afterEach(() => {
  cleanup()
})

describe("Pending tasks", () => {
  it("answers a yes/no question", async () => {
    const reload = vi.fn()
    api.answerInteraction.mockResolvedValue(null)
    const { user } = renderWithApp(<PendingTasks runs={[run([attended])]} reload={reload} />)
    expect(screen.getByText("Did you attend the Scrum meeting?")).toBeInTheDocument()
    await user.click(screen.getByRole("button", { name: "Yes" }))
    expect(api.answerInteraction).toHaveBeenCalledWith("e-1", "attended", {
      type: "yesNo",
      value: true,
    })
    await waitFor(() => {
      expect(reload).toHaveBeenCalled()
    })
  })

  it("ticks a checklist item at once and shows the progress", async () => {
    api.setChecklistItem.mockResolvedValue(null)
    const { user } = renderWithApp(<PendingTasks runs={[run([checklist])]} reload={vi.fn()} />)
    expect(screen.getByText("1 of 3 done")).toBeInTheDocument()
    // Not complete: no Continue yet.
    expect(screen.queryByRole("button", { name: "Continue" })).toBeNull()
    await user.click(screen.getByRole("checkbox", { name: "Update worklog" }))
    expect(api.setChecklistItem).toHaveBeenCalledWith(
      "e-1",
      "after_meeting",
      "update_worklog",
      true,
    )
  })

  it("shows the agent's refusal on the run", async () => {
    api.answerInteraction.mockRejectedValue(new Error("this answer does not fit the question"))
    const { user } = renderWithApp(<PendingTasks runs={[run([attended])]} reload={vi.fn()} />)
    await user.click(screen.getByRole("button", { name: "No" }))
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "this answer does not fit the question",
    )
  })

  it("says when the workflow was edited since the run started", () => {
    renderWithApp(
      <PendingTasks runs={[run([attended], { definitionChanged: true })]} reload={vi.fn()} />,
    )
    expect(screen.getByText(/continues with the version it started with/)).toBeInTheDocument()
  })

  it("offers Continue once a checklist is complete", () => {
    const done = { ...checklist, items: checklist.items.map((i) => ({ ...i, checked: true })) }
    renderWithApp(<PendingTasks runs={[run([done])]} reload={vi.fn()} />)
    expect(screen.getByRole("button", { name: "Continue" })).toBeInTheDocument()
    expect(checklistComplete(done.items, { type: "atLeast", count: 4 })).toBe(false)
  })

  it("labels items optional only when the required ones complete the checklist", () => {
    const items = [
      { key: "a", label: "A", required: true },
      { key: "b", label: "B", required: false },
    ]
    const optional = { ...checklist, items }
    renderWithApp(<PendingTasks runs={[run([optional])]} reload={vi.fn()} />)
    expect(screen.getByText("optional")).toBeInTheDocument()
    cleanup()
    const atLeast = { ...optional, completion: { type: "atLeast" as const, count: 1 } }
    renderWithApp(<PendingTasks runs={[run([atLeast])]} reload={vi.fn()} />)
    expect(screen.queryByText("optional")).not.toBeInTheDocument()
  })

  it("is offered on the Workflows page with the number of paused runs", async () => {
    api.listPendingInteractions.mockResolvedValue([run([attended])])
    const { titlebar } = renderWithApp(<PendingTasksEntry />, { agent: supported })
    await waitFor(() => {
      expect(titlebar.getSnapshot().actions?.find((a) => a.id === "workflows.pending")?.label).toBe(
        "Pending tasks (1)",
      )
    })
    // A change in the agent reads the list again.
    api.listPendingInteractions.mockResolvedValue([])
    act(() => {
      emitBackend(PENDING_EVENT, "e-1")
    })
    await waitFor(() => {
      expect(titlebar.getSnapshot().actions?.find((a) => a.id === "workflows.pending")?.label).toBe(
        "Pending tasks",
      )
    })
  })

  it("is hidden without an agent that has interactive workflows", () => {
    const { titlebar } = renderWithApp(<PendingTasksEntry />, {
      agent: agentConnection({ capabilities: ["workflows"] }),
    })
    expect(titlebar.getSnapshot().actions?.some((a) => a.id === "workflows.pending") ?? false).toBe(
      false,
    )
    expect(api.listPendingInteractions).not.toHaveBeenCalled()
  })

  it("says that a run waits in the window's language", () => {
    expect(
      notificationText({
        title: "Daily Scrum waits for you",
        body: "Answer it in Workflows, Pending tasks.",
        severity: "info",
        desktop: true,
        statusBar: true,
        code: "workflowWaiting",
      }),
    ).toEqual({
      title: "Daily Scrum waits for you",
      message: "Answer it in Workflows, Pending tasks.",
    })
  })
})
