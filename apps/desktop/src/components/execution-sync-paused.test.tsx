// @vitest-environment jsdom
// A paused run (`waiting`) leaves the status bar's operations: it is not in
// progress, and it is not over (never shown as failed or interrupted). It
// comes back when the run continues.
import "@testing-library/jest-dom/vitest"

import { act, cleanup } from "@testing-library/react"
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest"

import { ExecutionSync } from "@/components/execution-sync"
import { ExecutionsContext } from "@/hooks/use-executions"
import { StatusContext, createStatusStores } from "@/hooks/use-status"
import { EXECUTION_EVENT } from "@/lib/api"
import { ExecutionStore } from "@/lib/executions"
import type { ExecutionSummary } from "@/lib/types"
import { api, resetApi } from "@/test/api-mock"
import { installDomStubs } from "@/test/dom"
import { agentConnection } from "@/test/fixtures"
import { renderWithApp } from "@/test/render"
import { emitBackend, eventModule, resetBackend } from "@/test/tauri"

vi.mock("@/lib/api", async (original) => ({
  ...(await original<typeof import("@/lib/api")>()),
  ...(await import("@/test/api-mock")).apiModule,
}))
vi.mock("@tauri-apps/api/event", async () => (await import("@/test/tauri")).eventModule)

const run = (change: Partial<ExecutionSummary> = {}): ExecutionSummary => ({
  id: "e1",
  workflow: "w1",
  workflowName: "Daily",
  profile: "profile-1",
  trigger: "app",
  state: "running",
  startedAt: 1000,
  totalNodes: 4,
  completedNodes: 1,
  ...change,
})

beforeAll(installDomStubs)
beforeEach(() => {
  resetApi()
  resetBackend()
  api.listExecutions.mockResolvedValue([])
  api.getExecution.mockImplementation(() => new Promise(() => undefined))
})
afterEach(cleanup)

describe("a paused run in the status bar", () => {
  it("is not an operation while it waits, and is again when it continues", async () => {
    const stores = createStatusStores()
    const store = new ExecutionStore()
    renderWithApp(
      <StatusContext value={stores}>
        <ExecutionsContext value={store}>
          <ExecutionSync />
        </ExecutionsContext>
      </StatusContext>,
      { agent: agentConnection() },
    )
    await vi.waitFor(() => {
      expect(eventModule.listen).toHaveBeenCalledWith(EXECUTION_EVENT, expect.any(Function))
    })
    const operation = () => stores.operations.get("execution:e1")

    act(() => {
      emitBackend(EXECUTION_EVENT, { type: "executionStarted", execution: run() })
    })
    expect(operation()?.status).toBe("running")

    act(() => {
      emitBackend(EXECUTION_EVENT, {
        type: "executionFinished",
        execution: run({ state: "waiting" }),
      })
    })
    expect(operation()).toBeUndefined()

    act(() => {
      emitBackend(EXECUTION_EVENT, { type: "executionStarted", execution: run() })
    })
    expect(operation()?.status).toBe("running")
  })
})
