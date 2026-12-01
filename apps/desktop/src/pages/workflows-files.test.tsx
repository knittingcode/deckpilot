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
  WorkflowRun: (props: Pick<BuilderProps, "initial" | "toolbar">) => (
    <section aria-label="Graph editor">
      {props.toolbar}
      <p>Editing {props.initial.name}</p>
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
  // Workflow files are built in only where the agent provides them.
  vi.stubEnv("VITE_DECKPILOT_WORKFLOW_FILES", "1")
  resetApi()
  resetToasts()
  dialog.open.mockReset()
})
afterEach(() => {
  cleanup()
  vi.unstubAllEnvs()
})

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
  it("imports a workflow file as a draft and opens it", async () => {
    dialog.open.mockResolvedValue("/home/me/after-meeting.deckpilot-workflow.json")
    api.importWorkflowFile.mockResolvedValue({
      workflow: "w-imported",
      revision: 1,
      notes: ["Bind the program bonprix on this computer."],
    })
    const { titlebarAction } = renderPage(["interactiveWorkflows", "decisionWorkflows"])
    await screen.findByRole("combobox", { name: "Workflow" })
    await titlebarAction("workflows.import")
    await waitFor(() => {
      expect(api.importWorkflowFile).toHaveBeenCalledWith(
        "profile-1",
        "/home/me/after-meeting.deckpilot-workflow.json",
        false,
      )
    })
    await waitFor(() => {
      expect(toast.success).toHaveBeenCalledWith(
        "after-meeting.deckpilot-workflow.json imported as a draft",
        {
          description:
            "Publish it from its Revisions when it is ready.\nBind the program bonprix on this computer.",
        },
      )
    })
  })

  it("offers no import in a build without workflow files", async () => {
    vi.stubEnv("VITE_DECKPILOT_WORKFLOW_FILES", "")
    const { titlebarAction } = renderPage(["interactiveWorkflows", "decisionWorkflows"])
    await screen.findByRole("combobox", { name: "Workflow" })
    await expect(titlebarAction("workflows.import")).rejects.toThrow(
      "No titlebar action workflows.import",
    )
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
