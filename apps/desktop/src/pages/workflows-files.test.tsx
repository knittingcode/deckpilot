// @vitest-environment jsdom
// Workflow files on the Workflows page (protocol 26): Import reads a
// `deckpilot.workflow` file into a draft (never published), and the list
// shows each workflow's icon and whether it is turned off.
import "@testing-library/jest-dom/vitest"

import { cleanup, screen, waitFor } from "@testing-library/react"
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest"

import { WorkflowsPage } from "@/pages/workflows"
import { api, resetApi } from "@/test/api-mock"
import { installDomStubs } from "@/test/dom"
import { agentConnection, profileView } from "@/test/fixtures"
import { renderWithApp } from "@/test/render"
import { resetToasts, toast } from "@/test/toast"
import type { BuilderProps } from "@/workflow-builder/builder"

const dialog = vi.hoisted(() => ({ open: vi.fn(), save: vi.fn() }))
vi.mock("@/lib/api", async () => (await import("@/test/api-mock")).apiModule)
vi.mock("sonner", async () => (await import("@/test/toast")).sonnerModule)
vi.mock("@tauri-apps/plugin-dialog", () => ({ open: dialog.open, save: dialog.save }))
vi.mock("@tauri-apps/api/event", async () => (await import("@/test/tauri")).eventModule)
vi.mock("@/workflow-builder/workflow-run", () => ({
  WorkflowRun: (props: Pick<BuilderProps, "initial" | "toolbar" | "imported">) => (
    <section aria-label="Graph editor">
      {props.toolbar}
      <p>Editing {props.initial.name}</p>
      {props.imported && <p>Draft of {props.imported.workflow.name}</p>}
    </section>
  ),
}))

const graph = {
  version: 1,
  nodes: [{ id: "start", type: "trigger" as const, position: { x: 0, y: 0 } }],
  edges: [],
}

beforeAll(installDomStubs)
beforeEach(() => {
  resetApi()
  resetToasts()
  dialog.open.mockReset()
})
afterEach(cleanup)

function renderPage(capabilities: string[]) {
  api.getProfile.mockResolvedValue(
    profileView({
      workflows: [
        { id: "w-a", name: "After Meeting", steps: [], graph, icon: "clipboard-check" },
        { id: "w-b", name: "Old routine", steps: [], graph, enabled: false },
      ],
    }),
  )
  api.listActionTypes.mockResolvedValue([])
  api.listPendingInteractions.mockResolvedValue([])
  return renderWithApp(<WorkflowsPage />, {
    agent: agentConnection({ capabilities: capabilities as never }),
  })
}

describe("workflow files and the list", () => {
  it("imports a workflow file as a new workflow's draft and opens that draft", async () => {
    dialog.open.mockResolvedValue("/home/me/after-meeting.deckpilot-workflow.json")
    // The agent's answer (`workflowImported`): a draft, revision 0.
    api.importWorkflowFile.mockResolvedValue({
      workflow: "w-imported",
      revision: 0,
      existing: false,
      commandsToSet: ["w-imported/list_tasks"],
    })
    api.getWorkflowRevision.mockResolvedValue({
      info: { revision: 0, state: "draft", definitionVersion: "d", createdAt: 1 },
      workflow: { id: "w-imported", name: "After Meeting (imported)", steps: [], graph },
    })
    const { titlebarAction } = renderPage(["interactiveWorkflows", "decisionWorkflows"])
    await screen.findByRole("combobox", { name: "Workflow" })
    await titlebarAction("workflows.import")
    await waitFor(() => {
      expect(api.importWorkflowFile).toHaveBeenCalledWith(
        "profile-1",
        "/home/me/after-meeting.deckpilot-workflow.json",
        undefined,
      )
    })
    expect(await screen.findByText("Draft of After Meeting (imported)")).toBeInTheDocument()
    expect(api.getWorkflowRevision).toHaveBeenCalledWith("profile-1", "w-imported", 0)
    expect(toast.success).toHaveBeenCalledWith(
      "after-meeting.deckpilot-workflow.json imported as a draft",
      { description: "Publish it from its Revisions when it is ready." },
    )
  })

  it("asks for an update for a file of a newer format", async () => {
    dialog.open.mockResolvedValue("/home/me/new.deckpilot-workflow.json")
    // As the agent's refusal reaches the window (`agent.invalidRequest`).
    api.importWorkflowFile.mockRejectedValue({
      code: "agent.invalidRequest",
      message: "workflow file format 2 is newer than this build reads",
      params: { reason: "workflowFileFormat" },
    })
    const { titlebarAction } = renderPage(["interactiveWorkflows", "decisionWorkflows"])
    await screen.findByRole("combobox", { name: "Workflow" })
    await titlebarAction("workflows.import")
    await waitFor(() => {
      expect(toast.error).toHaveBeenCalledWith("The workflow was not imported", {
        description: "This workflow file is from a newer DeckPilot. Update DeckPilot to import it.",
      })
    })
    expect(api.getWorkflowRevision).not.toHaveBeenCalled()
  })

  it("offers no import with an agent that cannot read workflow files", async () => {
    const { titlebarAction } = renderPage(["interactiveWorkflows"])
    await screen.findByRole("combobox", { name: "Workflow" })
    await expect(titlebarAction("workflows.import")).rejects.toThrow(
      "No titlebar action workflows.import",
    )
  })

  it("shows which workflows are turned off", async () => {
    const { user } = renderPage(["interactiveWorkflows", "decisionWorkflows"])
    await user.click(await screen.findByRole("combobox", { name: "Workflow" }))
    await screen.findAllByRole("option")
    expect(screen.getAllByRole("option").map((o) => o.textContent)).toEqual(
      expect.arrayContaining(["After Meeting", "Old routine (off)"]),
    )
  })
})
