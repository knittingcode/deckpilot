// @vitest-environment jsdom
// A step's parameter override in the step-workflow editor: an optional
// number the user empties is no override (the action's own value applies),
// never an empty value the agent would refuse.

import "@testing-library/jest-dom/vitest"

import { cleanup, screen } from "@testing-library/react"
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest"

import type { ActionType } from "@/lib/types"
import { WorkflowsPage } from "@/pages/workflows"
import { api, resetApi } from "@/test/api-mock"
import { installDomStubs } from "@/test/dom"
import { ACTION_TYPES, action, builtInModules, profileView, stepWorkflow } from "@/test/fixtures"
import { renderWithApp } from "@/test/render"
import { resetToasts } from "@/test/toast"

vi.mock("@/lib/api", async () => (await import("@/test/api-mock")).apiModule)
vi.mock("sonner", async () => (await import("@/test/toast")).sonnerModule)

const logWithRepeat: ActionType = {
  ...ACTION_TYPES.log,
  parameters: [
    ...ACTION_TYPES.log.parameters,
    {
      key: "repeat",
      label: "Repeat",
      kind: { type: "integer", min: 1, max: 10 },
      required: false,
    },
  ],
}

const log = action("a-log", "Say hello", logWithRepeat.id, {
  parameters: { message: { type: "text", value: "hello" } },
})

beforeAll(() => {
  installDomStubs()
  Element.prototype.hasPointerCapture = () => false
  Element.prototype.releasePointerCapture = () => undefined
  Element.prototype.scrollIntoView = () => undefined
})
beforeEach(() => {
  resetApi()
  resetToasts()
  api.listActionTypes.mockResolvedValue([logWithRepeat])
  api.getProfile.mockResolvedValue(
    profileView({ actions: [log], workflows: [stepWorkflow("w-1", "Morning", [log.id])] }),
  )
})
afterEach(() => {
  cleanup()
})

describe("a step's overrides", () => {
  it("keeps an emptied number while typing, and saves it as no override", async () => {
    api.saveWorkflow.mockImplementation((_, workflow) =>
      Promise.resolve({ ...workflow, agentReload: { state: "applied" as const } }),
    )
    const { user } = renderWithApp(<WorkflowsPage />, {
      modules: builtInModules({ general: { actionTypes: [logWithRepeat] } }),
    })
    await screen.findByRole("combobox", { name: "Action of step 1" })
    await user.click(screen.getByRole("button", { name: "Override parameters for this step" }))
    await user.click(screen.getByRole("checkbox", { name: "Override “Repeat”" }))
    const repeat = screen.getByRole("spinbutton", { name: /Repeat/ })
    expect(repeat).toHaveValue(1)
    // Cleared to type another number: the field and the override stay.
    await user.clear(repeat)
    expect(screen.getByRole("checkbox", { name: "Override “Repeat”" })).toBeChecked()
    await user.type(screen.getByRole("spinbutton", { name: /Repeat/ }), "4")
    await user.click(screen.getByRole("button", { name: /^Save/ }))
    expect(api.saveWorkflow).toHaveBeenLastCalledWith(
      "profile-1",
      expect.objectContaining({
        steps: [expect.objectContaining({ overrides: { repeat: { type: "integer", value: 4 } } })],
      }),
    )
    // Emptied and saved: no override at all.
    await user.clear(screen.getByRole("spinbutton", { name: /Repeat/ }))
    await user.click(screen.getByRole("button", { name: /^Save/ }))
    const saved = api.saveWorkflow.mock.lastCall?.[1] as { steps: { overrides?: unknown }[] }
    expect(saved.steps[0]?.overrides).toEqual({})
  })
})
