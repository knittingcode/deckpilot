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
  it("treats an emptied number as no override", async () => {
    const { user } = renderWithApp(<WorkflowsPage />, {
      modules: builtInModules({ general: { actionTypes: [logWithRepeat] } }),
    })
    await screen.findByRole("combobox", { name: "Action of step 1" })
    await user.click(screen.getByRole("button", { name: "Override parameters for this step" }))
    const override = screen.getByRole("checkbox", { name: "Override “Repeat”" })
    await user.click(override)
    const repeat = screen.getByRole("spinbutton", { name: /Repeat/ })
    expect(repeat).toHaveValue(1)
    await user.clear(repeat)
    expect(screen.getByRole("checkbox", { name: "Override “Repeat”" })).not.toBeChecked()
    expect(screen.queryByRole("spinbutton", { name: /Repeat/ })).toBeNull()
  })
})
