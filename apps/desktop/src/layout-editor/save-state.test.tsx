// @vitest-environment jsdom
// The Device Editor's "Unsaved" mark after a save (QA 2026-12, E5): the
// agent stores a binding's overrides by key (a sorted map) and the reloaded
// profile brings them back in that order, while the editor added them in
// the order they were overridden. The same layout: all saved.
import "@testing-library/jest-dom/vitest"

import { cleanup, render, screen, waitFor, within } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { afterEach, describe, expect, it, vi } from "vitest"

import { moduleInfo } from "@/lib/test-fixtures"
import type {
  ActionInstance,
  ActionType,
  DeviceLayout,
  DeviceModel,
  ParameterSpec,
  ProfileView,
} from "@/lib/types"

import { LayoutEditor } from "./editor"

Element.prototype.hasPointerCapture = () => false
Element.prototype.releasePointerCapture = () => undefined
Element.prototype.scrollIntoView = () => undefined

const text = (key: string, label: string): ParameterSpec => ({
  key,
  label,
  kind: { type: "text", multiline: false },
  required: false,
})
// Two text parameters whose keys sort the other way round than they are
// overridden here.
const run: ActionType = {
  id: "test.run",
  name: "Run",
  description: "",
  category: "System",
  requiresProject: false,
  parameters: [text("program", "Program"), text("arguments", "Arguments")],
  contexts: ["key", "gesture", "sequence", "workflow"],
}
const modules = [moduleInfo({ id: "test", name: "Test", actionTypes: [run] })]

const saveLayout = vi.fn()
vi.mock("@/lib/api", () => ({
  api: {
    previewLayout: () => Promise.resolve([]),
    listIcons: () => Promise.resolve([]),
    pageTree: () => Promise.resolve({ pages: [], warnings: [] }),
    listActionTypes: () => Promise.resolve(modules.flatMap((m) => m.actionTypes)),
    getGestureDefaults: () => Promise.resolve({ doubleClickMs: 300, longPressMs: 700 }),
    saveLayout: (...args: unknown[]) => saveLayout(...args) as unknown,
    getMachineConfig: () => Promise.resolve({ os: "macOs", bindings: [] }),
  },
  errorMessage: (error: unknown) => (error instanceof Error ? error.message : String(error)),
}))
vi.mock("@/lib/app-context", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/app-context")>()),
  useActionModules: () => modules,
  useAppContext: () => ({
    profiles: { activeProfileId: null, profiles: [] },
    refresh: vi.fn(),
    navigate: vi.fn(),
  }),
}))
vi.mock("sonner", () => ({
  toast: { success: vi.fn(), error: vi.fn(), warning: vi.fn() },
}))

const mk2: DeviceModel = {
  id: "elgato.streamdeck.mk2",
  vendor: "Elgato",
  name: "Stream Deck MK.2",
  usb: null,
  capabilities: { keys: { rows: 3, columns: 5, image: null }, encoders: null, touch: null },
  support: "unverified",
  verification: [],
}
const action: ActionInstance = {
  id: "run",
  name: "Run",
  actionType: run.id,
  parameters: {},
  description: "",
  icon: null,
  label: null,
}
const layout: DeviceLayout = {
  id: "layout",
  name: "Main",
  model: mk2.id,
  homePage: "home",
  pages: [
    {
      id: "home",
      name: "Home",
      bindings: [
        {
          control: { kind: "key", index: 0 },
          trigger: { type: "press" },
          target: { type: "action", action: "run" },
        },
      ],
    },
  ],
}
const view = {
  activeProjectId: null,
  actionUsages: {},
  incompleteActions: {},
  profile: {
    id: "p",
    name: "Work",
    actions: [action],
    workflows: [],
    projects: [],
    layouts: [layout],
  },
} as unknown as ProfileView

/**
 * `layout` as the reloaded profile has it: each binding's overrides in key
 * order (a `BTreeMap` in the agent); nothing else changes.
 */
function asStored(saved: DeviceLayout): DeviceLayout {
  const sorted = (values: Record<string, unknown>) =>
    Object.fromEntries(
      Object.keys(values)
        .sort()
        .map((key) => [key, values[key]]),
    )
  return {
    ...saved,
    pages: saved.pages.map((page) => ({
      ...page,
      bindings: page.bindings.map((binding) =>
        binding.target.type === "action" && binding.target.overrides
          ? {
              ...binding,
              target: { ...binding.target, overrides: sorted(binding.target.overrides) },
            }
          : binding,
      ),
    })),
  } as DeviceLayout
}

afterEach(cleanup)

describe("saving a gesture's overrides", { timeout: 20_000 }, () => {
  it("is all saved once the agent's copy comes back with its overrides in key order", async () => {
    saveLayout.mockImplementation((_profile: string, saved: DeviceLayout) =>
      Promise.resolve({ ...saved, agentReload: { state: "applied" } }),
    )
    const onDirtyChange = vi.fn()
    const ui = (saved: DeviceLayout) => (
      <LayoutEditor
        profileId="p"
        view={view}
        model={mk2}
        saved={saved}
        onDirtyChange={onDirtyChange}
        onSaved={vi.fn()}
      />
    )
    const { rerender } = render(ui(layout))
    const user = userEvent.setup()
    await user.click(screen.getByRole("button", { name: "Key 1" }))
    await user.click(screen.getByRole("button", { name: "Edit Single press" }))
    const parameters = screen.getByRole("group", { name: "Parameters for this single press only" })
    // Program first, then Arguments: added to the overrides in that order.
    await user.click(within(parameters).getByRole("checkbox", { name: "Override “Program”" }))
    await user.type(within(parameters).getByRole("textbox", { name: "Program" }), "/bin/echo")
    await user.click(within(parameters).getByRole("checkbox", { name: "Override “Arguments”" }))
    await user.type(within(parameters).getByRole("textbox", { name: "Arguments" }), "hi")
    expect(screen.getByText("Unsaved")).toBeInTheDocument()
    const editor = document.querySelector<HTMLElement>("[data-slot=gesture-action-editor]")
    if (!editor) throw new Error("the gesture action editor is not open")
    await user.click(within(editor).getByRole("button", { name: "Save" }))
    await waitFor(() => {
      expect(saveLayout).toHaveBeenCalledTimes(1)
    })
    const sent = saveLayout.mock.calls[0]?.[1] as DeviceLayout
    const target = sent.pages[0]?.bindings[0]?.target
    expect(target?.type === "action" && Object.keys(target.overrides ?? {})).toEqual([
      "program",
      "arguments",
    ])
    expect(target).toMatchObject({
      overrides: {
        program: { type: "text", value: "/bin/echo" },
        arguments: { type: "text", value: "hi" },
      },
    })
    // The reloaded profile: the same layout, its maps in key order.
    rerender(ui(asStored(sent)))
    await waitFor(() => {
      expect(screen.getByText("All changes saved")).toBeInTheDocument()
    })
    expect(screen.queryByText("Unsaved")).not.toBeInTheDocument()
    expect(onDirtyChange).toHaveBeenLastCalledWith(false)
  })
})
