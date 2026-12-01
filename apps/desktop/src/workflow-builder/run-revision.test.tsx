// @vitest-environment jsdom
import { renderHook, waitFor } from "@testing-library/react"
import { beforeEach, describe, expect, it, vi } from "vitest"

import { useWorkflowRevisions } from "./run-revision"

const invoke = vi.hoisted(() => vi.fn())
vi.mock("@tauri-apps/api/core", () => ({ invoke }))

beforeEach(() => {
  invoke.mockReset()
})

describe("useWorkflowRevisions", () => {
  it("takes the revision the agent flags as head from its list, and sees a draft", async () => {
    // The shape of `listWorkflowRevisions` (`WorkflowRevisionInfo[]`).
    invoke.mockResolvedValue([
      { revision: 5, state: "draft", definitionVersion: "c", createdAt: 3 },
      { revision: 4, state: "published", definitionVersion: "b", createdAt: 2, head: true },
      { revision: 3, state: "published", definitionVersion: "a", createdAt: 1, pausedRuns: 1 },
    ])
    const { result } = renderHook(() => useWorkflowRevisions("p-1", "w-1", true, 1))
    await waitFor(() => {
      expect(result.current).toEqual({ head: 4, draft: true })
    })
    expect(invoke).toHaveBeenCalledWith("list_workflow_revisions", {
      profileId: "p-1",
      workflowId: "w-1",
    })
  })

  it("reads again when the workflow changes, and nothing without decision workflows", async () => {
    invoke.mockResolvedValue([{ revision: 1, state: "published", head: true }])
    const { result, rerender } = renderHook(
      ({ version, enabled }) => useWorkflowRevisions("p-1", "w-1", enabled, version),
      { initialProps: { version: 1, enabled: true } },
    )
    await waitFor(() => {
      expect(result.current).toEqual({ head: 1, draft: false })
    })
    invoke.mockResolvedValue([
      { revision: 2, state: "published", head: true },
      { revision: 1, state: "published" },
    ])
    rerender({ version: 2, enabled: true })
    await waitFor(() => {
      expect(result.current).toEqual({ head: 2, draft: false })
    })
    invoke.mockClear()
    rerender({ version: 3, enabled: false })
    expect(result.current).toBeNull()
    expect(invoke).not.toHaveBeenCalled()
  })

  it("is null when the agent cannot say", async () => {
    invoke.mockRejectedValue(new Error("unsupported"))
    const { result } = renderHook(() => useWorkflowRevisions("p-1", "w-1", true, 1))
    await waitFor(() => {
      expect(invoke).toHaveBeenCalled()
    })
    expect(result.current).toBeNull()
  })
})
