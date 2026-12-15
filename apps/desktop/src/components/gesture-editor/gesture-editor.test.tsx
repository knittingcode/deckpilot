// @vitest-environment jsdom
import "@testing-library/jest-dom/vitest"

import { act, cleanup, render, screen, waitFor, within } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest"

import { DialogProvider } from "@/components/dialogs/dialog-service"
import { LayoutEditor } from "@/layout-editor/editor"
import { NEW_MULTI_ACTION_DRAG_ID } from "@/layout-editor/library-panel"
import type { ActionType, DeviceLayout, DeviceModel, ProfileView } from "@/lib/types"
import { api, resetApi } from "@/test/api-mock"
import { drop, dnd, resetDnd } from "@/test/dnd"
import { savedByAgent } from "@/test/fixtures"

vi.mock("@/lib/api", async () => (await import("@/test/api-mock")).apiModule)
// Actions are chosen by dragging them from the Action Library.
vi.mock("@dnd-kit/core", async (original) =>
  (await import("@/test/dnd")).dndModule(await original()),
)
vi.mock("sonner", async () => (await import("@/test/toast")).sonnerModule)
// The real module (with `AppContext`, which the variable picker reads), but a
// fixed `useAppContext` for the editor.
// The Work Session module is enabled unless a test turns it off.
// `noPlugins`: a build with plugins where none is installed (no Workflows plugin).
const enabledModules = vi.hoisted(() => ({ workSession: true, noPlugins: false }))
vi.mock("@/lib/app-context", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/app-context")>()),
  // The library lists types: Log message (whose action "Mail" is exactly a
  // new one, complete with the declared default, so placing the type uses
  // it; an incomplete one would be a draft of its own on every drop).
  useActionModules: () => [
    {
      id: "general",
      name: "General",
      enabled: true,
      supported: true,
      actionTypes: [
        {
          id: "general.log",
          name: "Log message",
          description: "",
          category: "general",
          requiresProject: false,
          parameters: [
            {
              key: "message",
              label: "Message",
              kind: { type: "text", multiline: false },
              required: true,
              default: { type: "text", value: "mail" },
            },
          ],
        },
      ],
    },
    ...(enabledModules.workSession ? [{ id: "work-session", enabled: true, actionTypes: [] }] : []),
  ],
  useAppContext: () => ({
    profiles: { activeProfileId: null, profiles: [] },
    refresh: vi.fn(),
    ...(enabledModules.noPlugins ? { modules: [], pluginModules: [] } : {}),
  }),
}))

const mk2: DeviceModel = {
  id: "elgato.streamdeck.mk2",
  vendor: "Elgato",
  name: "Stream Deck MK.2",
  usb: null,
  capabilities: { keys: { rows: 3, columns: 5, image: null }, encoders: null, touch: null },
  support: "verified",
  verification: [],
}

const logType: ActionType = {
  id: "general.log",
  name: "Log message",
  description: "",
  category: "general",
  requiresProject: false,
  parameters: [
    { key: "message", label: "Message", kind: { type: "text", multiline: false }, required: true },
    {
      key: "level",
      label: "Level",
      kind: { type: "choice", options: ["info", "warn"] },
      required: false,
    },
    {
      key: "args",
      label: "Arguments",
      kind: { type: "lines", itemLabel: "Argument" },
      required: false,
    },
    {
      key: "repeat",
      label: "Repeat",
      kind: { type: "integer", min: 1, max: 10 },
      required: false,
    },
  ],
}

const teamName = { type: "reference", value: "shared.team.name" } as const

/**
 * Key 1: a raw press (0.6.0 style). Key 2: three gestures, one with a
 * shared-variable override, and its own long-press time. The Tools page has
 * gestures too, so a save must carry every page as it was.
 */
const layout: DeviceLayout = {
  id: "layout",
  name: "Main",
  model: mk2.id,
  homePage: "home",
  explicitTree: true,
  pages: [
    {
      id: "home",
      name: "Home",
      bindings: [
        {
          control: { kind: "key", index: 0 },
          trigger: { type: "press" },
          target: { type: "action", action: "shop" },
          label: "Shop",
        },
        {
          control: { kind: "key", index: 1 },
          trigger: { type: "click" },
          target: { type: "action", action: "shop", overrides: { message: teamName } },
          label: null,
          appearance: { background: "#204060" },
        },
        {
          control: { kind: "key", index: 1 },
          trigger: { type: "doubleClick" },
          target: { type: "workflow", workflow: "deploy" },
        },
        {
          control: { kind: "key", index: 1 },
          trigger: { type: "longPress" },
          target: { type: "openPage", page: "tools" },
        },
      ],
      gestures: [{ control: { kind: "key", index: 1 }, longPressMs: 1500 }],
    },
    {
      // A top-level page: Key 2 opens it with a long press next to its
      // other gestures, an ordinary page key. A key that opened a folder of
      // its page would be a folder key, which takes no gestures
      // (lib/folder-control.ts, layout-editor/folder-control.test.tsx).
      id: "tools",
      name: "Tools",
      bindings: [
        {
          control: { kind: "key", index: 0 },
          trigger: { type: "press" },
          target: { type: "back" },
        },
        {
          control: { kind: "key", index: 4 },
          trigger: { type: "longPress" },
          target: { type: "action", action: "mail", overrides: { level: teamName } },
        },
      ],
      gestures: [{ control: { kind: "key", index: 4 }, doubleClickMs: 500 }],
    },
  ],
}

const view = {
  activeProjectId: null,
  issues: [],
  actionUsages: {},
  workflowUsages: {},
  profile: {
    id: "p",
    name: "Work",
    description: "",
    actions: [
      {
        id: "shop",
        name: "Shop",
        actionType: logType.id,
        parameters: { message: { type: "text", value: "shop" } },
      },
      {
        id: "mail",
        name: "Mail",
        actionType: logType.id,
        parameters: { message: { type: "text", value: "mail" } },
      },
    ],
    workflows: [{ id: "deploy", name: "Deploy", steps: [] }],
    projects: [],
    layouts: [layout],
  },
} as unknown as ProfileView

function renderEditor(
  saved: DeviceLayout = layout,
  { onDirtyChange = vi.fn() }: { onDirtyChange?: (dirty: boolean) => void } = {},
) {
  const user = userEvent.setup()
  render(
    // The app's dialogs, for the questions about unsaved changes.
    <DialogProvider>
      <LayoutEditor
        profileId="p"
        view={view}
        model={mk2}
        saved={saved}
        onDirtyChange={onDirtyChange}
        // As the layout designer does: a save clears the shell's flag.
        onSaved={() => {
          onDirtyChange(false)
        }}
      />
    </DialogProvider>,
  )
  return user
}

const key = (name: string) => screen.getByRole("button", { name })
const describes = (name: string) => key(name).getAttribute("title")
/** What a gesture's card shows it does: its action's name, never a chooser. */
const row = (name: string) => {
  const card = screen.getByRole("group", { name })
  const shown = card.querySelector<HTMLElement>(
    "[data-slot=gesture-card-action], [data-slot=gesture-card-empty]",
  )
  if (!shown) throw new Error(`no card for ${name}`)
  return shown
}

const SLOTS: Record<string, string> = {
  "Single press": "click",
  "Double click": "doubleClick",
  "Long press": "longPress",
  Release: "release",
}

/** The library's drag id of what is named `option`. */
const LIBRARY: Record<string, string> = {
  // A type: its action that is exactly a new one ("Mail") is used.
  Mail: "library:type:general.log",
  Back: "library:back",
  Deploy: "library:workflow:deploy",
  Multi: "library:workflow:multi",
  "Work Session controller": "library:stateful:workSession",
}

/**
 * Assigns `option` to `gesture` of the selected control as the user does:
 * dragged from the Action Library onto the gesture's card ("Nothing": the
 * card's X).
 */
async function choose(user: ReturnType<typeof userEvent.setup>, gesture: string, option: string) {
  if (option === "Nothing") {
    await user.click(screen.getByRole("button", { name: `Remove ${gesture}` }))
    return
  }
  const slot = [...dnd.droppables].find(
    (id) => id.startsWith("gesture-slot:") && id.endsWith(`:${SLOTS[gesture] ?? gesture}`),
  )
  drop(LIBRARY[option] ?? option, slot ?? `no slot for ${gesture}`)
  // The drop resolves what was dragged before it assigns it.
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 0))
  })
}

/** The editing bar's Save. */
const barSave = () =>
  within(screen.getByRole("toolbar", { name: "Layout editing" })).getByRole("button", {
    name: /Save/,
  })

async function save(user: ReturnType<typeof userEvent.setup>): Promise<DeviceLayout> {
  await user.click(barSave())
  await waitFor(() => {
    expect(api.saveLayout).toHaveBeenCalled()
  })
  return api.saveLayout.mock.calls.at(-1)?.[1] as DeviceLayout
}

/** The gesture action editor, open in place of the device preview. */
function actionEditor(): HTMLElement {
  const found = document.querySelector<HTMLElement>("[data-slot=gesture-action-editor]")
  if (!found) throw new Error("the gesture action editor is not open")
  return found
}
const editorOpen = () => document.querySelector("[data-slot=gesture-action-editor]") !== null
const previewShown = () => document.querySelector("[data-slot=device-workspace]") !== null

/** Save in the gesture action editor: what is saved, once it is. */
async function editorSave(user: ReturnType<typeof userEvent.setup>): Promise<DeviceLayout> {
  const calls = api.saveLayout.mock.calls.length
  await user.click(within(actionEditor()).getByRole("button", { name: /Save/ }))
  await waitFor(() => {
    expect(api.saveLayout.mock.calls.length).toBeGreaterThan(calls)
  })
  await waitFor(() => {
    expect(editorOpen()).toBe(false)
  })
  return api.saveLayout.mock.calls.at(-1)?.[1] as DeviceLayout
}

beforeAll(() => {
  // Radix selects rely on browser APIs that jsdom does not implement.
  Element.prototype.hasPointerCapture = () => false
  Element.prototype.releasePointerCapture = () => undefined
  Element.prototype.scrollIntoView = () => undefined
})
beforeEach(() => {
  resetDnd()
  resetApi()
  api.previewLayout.mockResolvedValue([])
  api.listIcons.mockResolvedValue([])
  api.listActionTypes.mockResolvedValue([logType])
  api.getGestureDefaults.mockResolvedValue({ doubleClickMs: 350, longPressMs: 800 })
  api.saveLayout.mockImplementation((_, saved) => Promise.resolve(savedByAgent(saved)))
})
afterEach(() => {
  cleanup()
  enabledModules.noPlugins = false
  vi.unstubAllEnvs()
})

describe("gesture editor without the Workflows plugin", () => {
  it("keeps a graph workflow on its gesture, read-only, and offers it nowhere else", async () => {
    vi.stubEnv("VITE_DECKPILOT_PLUGINS", "1")
    enabledModules.noPlugins = true
    const graph = { version: 1, nodes: [], edges: [] }
    const withGraph = {
      ...view,
      profile: {
        ...view.profile,
        workflows: [
          { id: "deploy", name: "Deploy", steps: [], graph },
          // A step workflow is a Multi Action, the key editor's own.
          { id: "multi", name: "Multi", steps: [] },
        ],
      },
    } as unknown as ProfileView
    const user = userEvent.setup()
    render(
      <LayoutEditor
        profileId="p"
        view={withGraph}
        model={mk2}
        saved={layout}
        onDirtyChange={vi.fn()}
        onSaved={vi.fn()}
      />,
    )
    await user.click(key("Key 2"))
    // Still assigned, not run while the plugin is off, and not editable here.
    expect(describes("Key 2")).toContain("Double click: Deploy")
    expect(
      screen.getByText(
        /^Read-only: the Workflows plugin is off\. Keys keep this workflow but do not run it/,
      ),
    ).toBeInTheDocument()
    // Not offered for another gesture (the library does not let it be
    // dragged, and a drop is refused); the Multi Action is.
    await user.click(key("Key 3"))
    expect(screen.getByRole("button", { name: "Drag Multi onto a control" })).toBeInTheDocument()
    expect(screen.queryByRole("button", { name: "Drag Deploy onto a control" })).toBeNull()
    await choose(user, "Double click", "Deploy")
    expect(describes("Key 3")).toBe("Key 3")
    await choose(user, "Double click", "Multi")
    await waitFor(() => {
      expect(describes("Key 3")).toBe("Key 3: Double click: Multi")
    })
  })
})

describe("gesture editor", () => {
  // Adding and removing are separate tests: each select round trip
  // re-renders the whole editor, and eight of them plus a save in one test
  // made it the slowest of the suite, close to the 5 s limit under load.
  it("adds single click, double click and long press", async () => {
    const user = renderEditor()
    await user.click(key("Key 3"))
    expect(screen.getByRole("heading", { name: "Gestures" })).toBeInTheDocument()

    await choose(user, "Double click", "Deploy")
    expect(describes("Key 3")).toBe("Key 3: Double click: Deploy")
    await choose(user, "Long press", "Mail")
    await choose(user, "Single press", "Back")
    expect(describes("Key 3")).toBe("Key 3: Double click: Deploy · Long press: Mail · Click: Back")
    expect(screen.getByRole("note")).toHaveTextContent("after the double-click window (350 ms)")
    // The key's double-click window is edited in the double click's editor.
    await user.click(screen.getByRole("button", { name: "Edit Double click" }))
    expect(within(actionEditor()).getByLabelText("Double-click window (ms)")).toHaveAttribute(
      "placeholder",
      "Default (350)",
    )
  })

  it("removes gestures until a single click is the immediate press again", async () => {
    const keyThree = { kind: "key", index: 2 } as const
    const withGestures: DeviceLayout = {
      ...layout,
      pages: layout.pages.map((page) => {
        if (page.id !== "home") return page
        return {
          ...page,
          bindings: [
            ...page.bindings,
            {
              control: keyThree,
              trigger: { type: "click" },
              target: { type: "action", action: "shop" },
            },
            {
              control: keyThree,
              trigger: { type: "doubleClick" },
              target: { type: "workflow", workflow: "deploy" },
            },
            {
              control: keyThree,
              trigger: { type: "longPress" },
              target: { type: "action", action: "mail" },
            },
          ],
        }
      }),
    }
    const user = renderEditor(withGestures)
    await user.click(key("Key 3"))
    expect(describes("Key 3")).toBe("Key 3: Click: Shop · Double click: Deploy · Long press: Mail")

    await choose(user, "Double click", "Nothing")
    expect(screen.getByRole("note")).toHaveTextContent("when the key is released")
    await choose(user, "Long press", "Nothing")
    expect(screen.getByRole("note")).toHaveTextContent("as soon as the key is pressed")
    await choose(user, "Single press", "Nothing")
    expect(describes("Key 3")).toBe("Key 3")

    // An empty key's single click alone is the immediate press (D2).
    await choose(user, "Single press", "Mail")
    expect(describes("Key 3")).toBe("Key 3: Press: Mail")
    const saved = await save(user)
    expect(saved.pages[0]?.bindings.filter((b) => b.control.index === 2)).toEqual([
      {
        control: keyThree,
        trigger: { type: "press" },
        target: { type: "action", action: "mail" },
        label: null,
      },
    ])
  })

  it("removes one gesture with its X, keeping the others, the title and the look", async () => {
    const keyThree = { kind: "key", index: 2 } as const
    const look = { background: "#112233", iconId: "icon-1", showTitle: true }
    const withGestures: DeviceLayout = {
      ...layout,
      pages: layout.pages.map((page) =>
        page.id !== "home"
          ? page
          : {
              ...page,
              bindings: [
                ...page.bindings,
                {
                  control: keyThree,
                  trigger: { type: "click" },
                  target: { type: "action", action: "shop" },
                  label: "Shop now",
                  appearance: look,
                },
                {
                  control: keyThree,
                  trigger: { type: "doubleClick" },
                  target: { type: "workflow", workflow: "deploy" },
                },
                {
                  control: keyThree,
                  trigger: { type: "longPress" },
                  target: { type: "action", action: "mail" },
                },
              ],
            },
      ),
    }
    const user = renderEditor(withGestures)
    await user.click(key("Key 3"))
    // No "Clear control" in the Inspector: each gesture's X removes its action.
    expect(screen.queryByRole("button", { name: /Clear control/ })).toBeNull()

    await user.click(screen.getByRole("button", { name: "Remove Single press" }))
    // The key keeps its title: the double click, now the shown binding, carries it.
    expect(describes("Key 3")).toBe("Key 3: Double click: Shop now · Long press: Mail")
    // The emptied card is a drop target again.
    expect(row("Single press")).toHaveAccessibleName("Nothing assigned to Single press")
    expect(row("Single press")).toHaveTextContent("Drag an action here")

    await user.click(screen.getByRole("button", { name: "Remove Long press" }))
    // Undo brings the long press back; redo removes it again.
    await user.click(screen.getByRole("button", { name: "Undo" }))
    expect(describes("Key 3")).toBe("Key 3: Double click: Shop now · Long press: Mail")
    await user.click(screen.getByRole("button", { name: "Redo" }))
    expect(describes("Key 3")).toBe("Key 3: Double click: Shop now")

    const saved = await save(user)
    // The double click now carries the key's title and look.
    expect(saved.pages[0]?.bindings.filter((b) => b.control.index === 2)).toEqual([
      {
        control: keyThree,
        trigger: { type: "doubleClick" },
        target: { type: "workflow", workflow: "deploy" },
        label: "Shop now",
        appearance: look,
      },
    ])
  })

  it("replaces one gesture's action by a drop, previews it, and saves or reverts it", async () => {
    const user = renderEditor()
    await user.click(key("Key 2"))
    expect(row("Single press")).toHaveTextContent("Shop")
    await choose(user, "Single press", "Mail")
    expect(describes("Key 2")).toBe(
      "Key 2: Click: Mail · Double click: Deploy · Long press: Open “Tools”",
    )
    expect(row("Single press")).toHaveTextContent("Mail")
    expect(row("Double click")).toHaveTextContent("Deploy")
    // The preview is asked for the replaced action.
    await waitFor(() => {
      const draft = api.previewLayout.mock.calls.at(-1)?.[1]
      expect(draft?.pages[0]?.bindings.find((b) => b.control.index === 1)?.target).toEqual({
        type: "action",
        action: "mail",
      })
    })
    // Revert brings the saved one back; nothing is saved.
    await user.click(screen.getByRole("button", { name: /Revert/ }))
    await waitFor(() => {
      expect(row("Single press")).toHaveTextContent("Shop")
    })
    expect(api.saveLayout).not.toHaveBeenCalled()

    await choose(user, "Single press", "Mail")
    const saved = await save(user)
    // Only the single press changed: its old overrides go with its old
    // action, the key's look stays, the other gestures are as they were.
    expect(saved.pages[0]?.bindings.filter((b) => b.control.index === 1)).toEqual([
      {
        control: { kind: "key", index: 1 },
        trigger: { type: "click" },
        target: { type: "action", action: "mail" },
        label: null,
        appearance: { background: "#204060" },
      },
      {
        control: { kind: "key", index: 1 },
        trigger: { type: "doubleClick" },
        target: { type: "workflow", workflow: "deploy" },
      },
      {
        control: { kind: "key", index: 1 },
        trigger: { type: "longPress" },
        target: { type: "openPage", page: "tools" },
      },
    ])
  })

  it("asks before turning a press into a click and changes nothing on cancel", async () => {
    const user = renderEditor()
    await user.click(key("Key 1"))
    expect(row("Single press")).toHaveTextContent("Shop")

    await choose(user, "Long press", "Mail")
    const dialog = await screen.findByRole("alertdialog", { name: "Switch Key 1 to gestures?" })
    expect(dialog).toHaveTextContent("acts as soon as it is pressed")
    expect(dialog).toHaveTextContent("before the long-press time (800 ms)")
    await user.click(within(dialog).getByRole("button", { name: "Cancel" }))
    expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument()
    expect(describes("Key 1")).toBe("Key 1: Press: Shop")
    expect(screen.queryByText("Unsaved")).not.toBeInTheDocument()

    await choose(user, "Double click", "Deploy")
    const confirm = await screen.findByRole("alertdialog")
    expect(confirm).toHaveTextContent("after the double-click window (350 ms)")
    await user.click(within(confirm).getByRole("button", { name: "Switch to gestures" }))
    expect(describes("Key 1")).toBe("Key 1: Click: Shop · Double click: Deploy")
    expect(row("Single press")).toHaveTextContent("Shop")

    const saved = await save(user)
    const keyOne = saved.pages[0]?.bindings.filter((b) => b.control.index === 0)
    expect(keyOne).toEqual([
      {
        control: { kind: "key", index: 0 },
        trigger: { type: "click" },
        target: { type: "action", action: "shop" },
        label: "Shop",
      },
      {
        control: { kind: "key", index: 0 },
        trigger: { type: "doubleClick" },
        target: { type: "workflow", workflow: "deploy" },
        label: null,
      },
    ])
  })

  it("offers the Work Session controller on gestures and saves a stateful target", async () => {
    const workSession = { type: "stateful", machine: "workSession" } as const
    const user = renderEditor()
    await user.click(key("Key 3"))

    // Not on the raw release: a stateful key needs gestures.
    await choose(user, "Release", "Work Session controller")
    expect(describes("Key 3")).toBe("Key 3")

    await choose(user, "Single press", "Work Session controller")
    expect(describes("Key 3")).toBe("Key 3: Click: Work Session")
    await choose(user, "Long press", "Work Session controller")
    expect(row("Long press")).toHaveTextContent("Work Session controller")

    const saved = await save(user)
    expect(saved.pages[0]?.bindings.filter((b) => b.control.index === 2)).toEqual([
      {
        control: { kind: "key", index: 2 },
        trigger: { type: "click" },
        target: workSession,
        label: null,
      },
      {
        control: { kind: "key", index: 2 },
        trigger: { type: "longPress" },
        target: workSession,
        label: null,
      },
    ])
    // No action instance stands in for the session.
    expect(api.createAction).not.toHaveBeenCalled()
    expect(api.updateAction).not.toHaveBeenCalled()
  })

  it("offers no Work Session controller without the Work Session module", async () => {
    enabledModules.workSession = false
    try {
      const user = renderEditor()
      await user.click(key("Key 3"))
      expect(
        screen.getByRole("button", { name: "Drag Log message onto a control" }),
      ).toBeInTheDocument()
      expect(
        screen.queryByRole("button", { name: "Drag Work Session controller onto a control" }),
      ).toBeNull()
    } finally {
      enabledModules.workSession = true
    }
  })

  it("asks before a pressed key becomes a Work Session controller", async () => {
    const user = renderEditor()
    await user.click(key("Key 1"))
    await choose(user, "Single press", "Work Session controller")
    const dialog = await screen.findByRole("alertdialog", { name: "Switch Key 1 to gestures?" })
    expect(dialog).toHaveTextContent("still fires on the press")
    await user.click(within(dialog).getByRole("button", { name: "Switch to gestures" }))

    const saved = await save(user)
    expect(saved.pages[0]?.bindings.filter((b) => b.control.index === 0)).toEqual([
      {
        control: { kind: "key", index: 0 },
        trigger: { type: "click" },
        target: { type: "stateful", machine: "workSession" },
        label: "Shop",
      },
    ])
  })

  it("keeps raw release bindings and says the conversion removes them", async () => {
    const user = renderEditor()
    await user.click(key("Key 1"))
    await choose(user, "Release", "Mail")
    expect(describes("Key 1")).toBe("Key 1: Press: Shop · Release: Mail")

    await choose(user, "Long press", "Deploy")
    const dialog = await screen.findByRole("alertdialog")
    expect(dialog).toHaveTextContent("Its release binding (“Mail”) is removed")
    await user.click(within(dialog).getByRole("button", { name: "Switch to gestures" }))
    expect(describes("Key 1")).toBe("Key 1: Click: Shop · Long press: Deploy")
    // A gesture key offers no raw release.
    expect(screen.queryByRole("combobox", { name: "Release" })).not.toBeInTheDocument()
  })

  it("overrides parameters per gesture and saves a variable reference as a reference", async () => {
    const user = renderEditor()
    await user.click(key("Key 2"))
    // Overrides are this gesture's only, apart from the action's definition:
    // summed up on its card, edited in its action editor.
    expect(
      within(screen.getByRole("group", { name: "Single press" })).getByText(
        "1 parameter overridden",
      ),
    ).toBeInTheDocument()
    await user.click(screen.getByRole("button", { name: "Edit Single press" }))
    expect(screen.getByRole("checkbox", { name: "Override “Message”" })).toBeChecked()

    // A second override next to the reference, from the shared editors.
    await user.click(screen.getByRole("checkbox", { name: "Override “Level”" }))
    await user.click(screen.getByRole("combobox", { name: "Level" }))
    await user.click(await screen.findByRole("option", { name: "warn" }))

    const saved = await editorSave(user)
    const click = saved.pages[0]?.bindings.find(
      (b) => b.control.index === 1 && b.trigger.type === "click",
    )
    expect(click?.target).toEqual({
      type: "action",
      action: "shop",
      overrides: { message: teamName, level: { type: "choice", value: "warn" } },
    })
    // The saved action itself is not touched.
    expect(api.updateAction).not.toHaveBeenCalled()
    expect(api.createAction).not.toHaveBeenCalled()

    // Removing every override leaves no empty `overrides`.
    await user.click(screen.getByRole("button", { name: "Edit Single press" }))
    await user.click(screen.getByRole("checkbox", { name: "Override “Message”" }))
    await user.click(screen.getByRole("checkbox", { name: "Override “Level”" }))
    const cleared = await editorSave(user)
    expect(
      cleared.pages[0]?.bindings.find((b) => b.control.index === 1 && b.trigger.type === "click")
        ?.target,
    ).toEqual({ type: "action", action: "shop" })
  })

  it("edits per-key timings in the gestures' editors, validates them and stores only overrides", async () => {
    const user = renderEditor()
    await user.click(key("Key 2"))
    // The cards only mark the key's own long-press time; no field in a card.
    const long = screen.getByRole("group", { name: "Long press" })
    expect(within(long).queryByLabelText("Long-press time (ms)")).toBeNull()
    expect(long.querySelector("[data-status=timing]")).toHaveTextContent("1500 ms")
    expect(
      screen.getByRole("group", { name: "Double click" }).querySelector("[data-status=timing]"),
    ).toBeNull()

    await user.click(screen.getByRole("button", { name: "Edit Double click" }))
    const double = within(actionEditor()).getByLabelText("Double-click window (ms)")
    expect(double).toHaveValue("")
    expect(double).toHaveAttribute("placeholder", "Default (350)")
    await user.type(double, "90")
    expect(double).toHaveAttribute("aria-invalid", "true")
    expect(within(actionEditor()).getByRole("alert")).toHaveTextContent(
      "Double-click window must be between 150 and 1000 ms.",
    )
    expect(double).toHaveAccessibleDescription(/between 150 and 1000 ms/)
    expect(within(actionEditor()).getByRole("button", { name: /Save/ })).toBeDisabled()
    await user.clear(double)
    await user.type(double, "450")
    expect(double).not.toHaveAttribute("aria-invalid")
    // Unsaved until saved, as every value of the editor.
    expect(screen.getByRole("toolbar", { name: "Layout editing" })).toHaveTextContent("Unsaved")
    const first = await editorSave(user)
    expect(first.pages[0]?.gestures).toEqual([
      { control: { kind: "key", index: 1 }, doubleClickMs: 450, longPressMs: 1500 },
    ])
    expect(
      screen.getByRole("group", { name: "Double click" }).querySelector("[data-status=timing]"),
    ).toHaveTextContent("450 ms")

    // The long press's editor: its time loaded as saved, back to the default.
    await user.click(screen.getByRole("button", { name: "Edit Long press" }))
    const press = within(actionEditor()).getByLabelText("Long-press time (ms)")
    expect(press).toHaveValue("1500")
    await user.click(screen.getByRole("button", { name: "Use the default long-press time" }))
    expect(press).toHaveValue("")
    const saved = await editorSave(user)
    expect(saved.pages[0]?.gestures).toEqual([
      { control: { kind: "key", index: 1 }, doubleClickMs: 450 },
    ])
    // The other page's timings are as they were.
    expect(saved.pages[1]?.gestures).toEqual(layout.pages[1]?.gestures)
    expect(long.querySelector("[data-status=timing]")).toBeNull()
  })

  it("saves every gesture, override, timing and page it did not edit", async () => {
    const user = renderEditor()
    await user.click(key("Key 2"))
    await user.click(screen.getByRole("button", { name: "Edit Double click" }))
    await user.type(screen.getByRole("textbox", { name: "Label for Double click" }), "Ship")
    const saved = await editorSave(user)
    const expected = structuredClone(layout)
    const double = expected.pages[0]?.bindings[2]
    if (double) double.label = "Ship"
    expect(saved).toEqual(expected)
  })

  it("shows the backend's validation messages at the control", async () => {
    api.saveLayout.mockRejectedValue(
      new Error(
        "page `Home`: key 1: the long-press time must be between 300 and 5000 ms, not 9000 ms\npage `Home`: key 12 shows an icon that is not in the profile",
      ),
    )
    const user = renderEditor()
    await user.click(key("Key 2"))
    await user.click(screen.getByRole("button", { name: "Edit Long press" }))
    await user.type(screen.getByRole("textbox", { name: "Label for Long press" }), "x")
    await user.click(within(actionEditor()).getByRole("button", { name: /Save/ }))
    // Inline at the control, named as in the editor (the backend counts from 0).
    const inline = await screen.findByText(
      "Key 2: the long-press time must be between 300 and 5000 ms, not 9000 ms",
      { selector: "li" },
    )
    const list = inline.closest("ul")
    expect(list).toHaveAttribute("role", "alert")
    expect(list).not.toHaveTextContent("icon")
    // The editor stays open with what was typed and says why.
    expect(within(actionEditor()).getByRole("alert")).toHaveTextContent(/^Not saved: /)
    expect(screen.getByRole("textbox", { name: "Label for Long press" })).toHaveValue("x")
  })
})

describe("gesture action editor", () => {
  /** Opens the action editor of `gesture` of `control` from its card. */
  async function openEditor(
    user: ReturnType<typeof userEvent.setup>,
    control: string,
    gesture: string,
  ) {
    await user.click(key(control))
    await user.click(screen.getByRole("button", { name: `Edit ${gesture}` }))
  }
  const card = (name: string) => screen.getByRole("group", { name })
  const discardDialog = () => screen.findByRole("alertdialog")

  it("opens from the gesture's own card in place of the device preview, the cards still shown", async () => {
    const user = renderEditor()
    expect(previewShown()).toBe(true)
    await openEditor(user, "Key 2", "Double click")
    const editor = actionEditor()
    // That key's double click, named in its header with what it runs.
    expect(editor).toHaveAttribute("data-control", "key:1")
    expect(editor).toHaveAttribute("data-gesture", "doubleClick")
    expect(within(editor).getByRole("heading", { level: 2 })).toHaveTextContent("Deploy")
    expect(editor).toHaveTextContent("Key 2 · Double click")
    expect(within(editor).getByRole("button", { name: "Edit steps (0)" })).toBeInTheDocument()
    // The preview is replaced, not covered; nothing opens as a dialog.
    expect(previewShown()).toBe(false)
    expect(screen.queryByRole("dialog")).toBeNull()
    // The cards stay, in their order, the open one marked.
    expect(screen.getByRole("group", { name: "Gestures" })).toBeInTheDocument()
    expect(
      [...document.querySelectorAll("[data-slot=gesture-card]")].map((c) =>
        c.getAttribute("aria-labelledby"),
      ),
    ).toEqual([
      "gesture-key:1-click-label",
      "gesture-key:1-doubleClick-label",
      "gesture-key:1-longPress-label",
    ])
    expect(card("Double click")).toHaveAttribute("aria-current", "true")
    expect(card("Single press")).not.toHaveAttribute("aria-current")
    // Nothing typed yet: Save is off.
    expect(within(editor).getByRole("button", { name: /Save/ })).toBeDisabled()
  })

  it("loads the gesture's label and overrides, the action's value for a new override", async () => {
    const user = renderEditor()
    await openEditor(user, "Key 2", "Single press")
    // Its label is the key's title, edited in the key header: not again here.
    expect(screen.queryByRole("textbox", { name: "Label for Single press" })).toBeNull()
    // The shared-variable override is loaded as a reference.
    expect(screen.getByRole("checkbox", { name: "Override “Message”" })).toBeChecked()
    expect(actionEditor()).toHaveTextContent("shared.team.name")
    expect(screen.getByRole("checkbox", { name: "Override “Level”" })).not.toBeChecked()
    expect(screen.queryByRole("combobox", { name: "Level" })).toBeNull()
    // Overriding starts from the action's own value; unchecked, it inherits again.
    await user.click(screen.getByRole("checkbox", { name: "Override “Message”" }))
    await user.click(screen.getByRole("checkbox", { name: "Override “Message”" }))
    expect(screen.getByRole("textbox", { name: /^Message/ })).toHaveValue("shop")
  })

  it("saves its values on its gesture only and goes back to the preview", async () => {
    const user = renderEditor()
    await openEditor(user, "Key 2", "Long press")
    await user.type(screen.getByRole("textbox", { name: "Label for Long press" }), "Tools")
    // Unsaved: the editing bar says so too.
    expect(screen.getByRole("toolbar", { name: "Layout editing" })).toHaveTextContent("Unsaved")
    const saved = await editorSave(user)
    const expected = structuredClone(layout)
    const long = expected.pages[0]?.bindings[3]
    if (long) long.label = "Tools"
    expect(saved).toEqual(expected)
    expect(previewShown()).toBe(true)
    expect(api.updateAction).not.toHaveBeenCalled()
  })

  it("keeps the gesture's other overrides when one is added", async () => {
    const user = renderEditor()
    await openEditor(user, "Key 2", "Single press")
    await user.click(screen.getByRole("checkbox", { name: "Override “Level”" }))
    const saved = await editorSave(user)
    const click = saved.pages[0]?.bindings.find(
      (b) => b.control.index === 1 && b.trigger.type === "click",
    )
    expect(click?.target).toEqual({
      type: "action",
      action: "shop",
      overrides: { message: teamName, level: { type: "choice", value: "info" } },
    })
    // The other page's overrides are untouched.
    expect(saved.pages[1]).toEqual(layout.pages[1])
  })

  it("keeps an emptied number while typing, and saves it as no override", async () => {
    const user = renderEditor()
    await openEditor(user, "Key 2", "Single press")
    await user.click(screen.getByRole("checkbox", { name: "Override “Repeat”" }))
    const repeat = screen.getByRole("spinbutton", { name: /^Repeat/ })
    // Cleared to type another number: the field and the override stay.
    await user.clear(repeat)
    expect(screen.getByRole("checkbox", { name: "Override “Repeat”" })).toBeChecked()
    expect(screen.getByRole("spinbutton", { name: /^Repeat/ })).toHaveValue(null)
    await user.type(screen.getByRole("spinbutton", { name: /^Repeat/ }), "4")
    const saved = await editorSave(user)
    const clickOf = (layout: typeof saved) =>
      layout.pages[0]?.bindings.find((b) => b.control.index === 1 && b.trigger.type === "click")
    expect(clickOf(saved)?.target).toEqual({
      type: "action",
      action: "shop",
      overrides: { message: teamName, repeat: { type: "integer", value: 4 } },
    })
  })

  it("saves an emptied number as no override, never as an empty value", async () => {
    const user = renderEditor()
    await openEditor(user, "Key 2", "Single press")
    await user.click(screen.getByRole("checkbox", { name: "Override “Repeat”" }))
    await user.clear(screen.getByRole("spinbutton", { name: /^Repeat/ }))
    // Saved with another override: Repeat is not among them.
    await user.click(screen.getByRole("checkbox", { name: "Override “Level”" }))
    const saved = await editorSave(user)
    const click = saved.pages[0]?.bindings.find(
      (b) => b.control.index === 1 && b.trigger.type === "click",
    )
    expect(click?.target).toEqual({
      type: "action",
      action: "shop",
      overrides: { message: teamName, level: { type: "choice", value: "info" } },
    })
  })

  it("edits a list parameter: adds, reorders and removes items", async () => {
    const user = renderEditor()
    await openEditor(user, "Key 2", "Single press")
    await user.click(screen.getByRole("checkbox", { name: "Override “Arguments”" }))
    for (const text of ["one", "two", "three"]) {
      await user.click(screen.getByRole("button", { name: "Add argument" }))
      const items = screen.getAllByRole("textbox", { name: /^Argument \d$/ })
      await user.type(items.at(-1) as HTMLElement, text)
    }
    await user.click(screen.getByRole("button", { name: "Move argument 3 up" }))
    await user.click(screen.getByRole("button", { name: "Remove argument 1" }))
    const saved = await editorSave(user)
    const click = saved.pages[0]?.bindings.find(
      (b) => b.control.index === 1 && b.trigger.type === "click",
    )
    expect(click?.target).toEqual({
      type: "action",
      action: "shop",
      overrides: { message: teamName, args: { type: "text", value: "three\ntwo" } },
    })
  })

  it("cancels: drops what was typed without asking and saves nothing", async () => {
    const onDirtyChange = vi.fn()
    const user = renderEditor(layout, { onDirtyChange })
    await openEditor(user, "Key 2", "Double click")
    await user.type(screen.getByRole("textbox", { name: "Label for Double click" }), "Ship")
    // The shell counts it as unsaved (switching profile, device or layout asks).
    expect(onDirtyChange).toHaveBeenLastCalledWith(true)
    await user.click(within(actionEditor()).getByRole("button", { name: "Cancel" }))
    expect(screen.queryByRole("alertdialog")).toBeNull()
    expect(editorOpen()).toBe(false)
    expect(previewShown()).toBe(true)
    expect(onDirtyChange).toHaveBeenLastCalledWith(false)
    expect(barSave()).toBeDisabled()
    expect(api.saveLayout).not.toHaveBeenCalled()
    await user.click(screen.getByRole("button", { name: "Edit Double click" }))
    expect(screen.getByRole("textbox", { name: "Label for Double click" })).toHaveValue("")
  })

  it("goes back to the preview at once when nothing is typed, else asks first", async () => {
    const user = renderEditor()
    await openEditor(user, "Key 2", "Double click")
    await user.click(screen.getByRole("button", { name: "Back to the device preview" }))
    expect(screen.queryByRole("alertdialog")).toBeNull()
    expect(previewShown()).toBe(true)

    await user.click(screen.getByRole("button", { name: "Edit Double click" }))
    await user.type(screen.getByRole("textbox", { name: "Label for Double click" }), "Ship")
    await user.click(screen.getByRole("button", { name: "Back to the device preview" }))
    let dialog = await discardDialog()
    expect(dialog).toHaveTextContent("Discard changes to the double click?")
    // Kept: still open with what was typed.
    await user.click(within(dialog).getByRole("button", { name: "Cancel" }))
    expect(screen.getByRole("textbox", { name: "Label for Double click" })).toHaveValue("Ship")
    // Escape asks the same (once the field has let go of it).
    await user.click(screen.getByRole("textbox", { name: "Label for Double click" }))
    await user.keyboard("{Escape}")
    expect(screen.queryByRole("alertdialog")).toBeNull()
    await user.keyboard("{Escape}")
    dialog = await discardDialog()
    await user.click(within(dialog).getByRole("button", { name: "Discard changes" }))
    await waitFor(() => {
      expect(previewShown()).toBe(true)
    })
    // The key stays selected.
    expect(key("Key 2")).toHaveAttribute("aria-pressed", "true")
    expect(api.saveLayout).not.toHaveBeenCalled()
  })

  it("switches gestures with the editor open, never saving one gesture's values to another", async () => {
    const user = renderEditor()
    await openEditor(user, "Key 2", "Single press")
    // Nothing typed: the other gesture opens at once.
    await user.click(screen.getByRole("button", { name: "Edit Long press" }))
    expect(actionEditor()).toHaveAttribute("data-gesture", "longPress")
    expect(within(actionEditor()).getByRole("heading", { level: 2 })).toHaveTextContent("Tools")
    expect(card("Long press")).toHaveAttribute("aria-current", "true")

    await user.type(screen.getByRole("textbox", { name: "Label for Long press" }), "Mine")
    await user.click(screen.getByRole("button", { name: "Edit Double click" }))
    let dialog = await discardDialog()
    await user.click(within(dialog).getByRole("button", { name: "Cancel" }))
    expect(actionEditor()).toHaveAttribute("data-gesture", "longPress")
    expect(screen.getByRole("textbox", { name: "Label for Long press" })).toHaveValue("Mine")

    await user.click(screen.getByRole("button", { name: "Edit Double click" }))
    dialog = await discardDialog()
    await user.click(within(dialog).getByRole("button", { name: "Discard changes" }))
    await waitFor(() => {
      expect(actionEditor()).toHaveAttribute("data-gesture", "doubleClick")
    })
    expect(screen.getByRole("textbox", { name: "Label for Double click" })).toHaveValue("")
    await user.type(screen.getByRole("textbox", { name: "Label for Double click" }), "Ship")
    const saved = await editorSave(user)
    const of = (type: string) =>
      saved.pages[0]?.bindings.find((b) => b.control.index === 1 && b.trigger.type === type)
    expect(of("doubleClick")?.label).toBe("Ship")
    expect(of("longPress")?.label).toBeUndefined()
    expect(of("click")?.label).toBeNull()
  })

  it("asks before the open gesture's action is removed or replaced", async () => {
    const user = renderEditor()
    await openEditor(user, "Key 2", "Double click")
    await user.type(screen.getByRole("textbox", { name: "Label for Double click" }), "Ship")
    await user.click(screen.getByRole("button", { name: "Remove Double click" }))
    let dialog = await discardDialog()
    await user.click(within(dialog).getByRole("button", { name: "Cancel" }))
    // Still assigned, still open with what was typed.
    expect(row("Double click")).toHaveTextContent("Deploy")
    expect(screen.getByRole("textbox", { name: "Label for Double click" })).toHaveValue("Ship")

    // A drop of another action on it asks the same.
    await choose(user, "Double click", "Mail")
    dialog = await discardDialog()
    await user.click(within(dialog).getByRole("button", { name: "Cancel" }))
    expect(row("Double click")).toHaveTextContent("Deploy")

    await user.click(screen.getByRole("button", { name: "Remove Double click" }))
    dialog = await discardDialog()
    await user.click(within(dialog).getByRole("button", { name: "Discard changes" }))
    await waitFor(() => {
      expect(editorOpen()).toBe(false)
    })
    expect(row("Double click")).toHaveTextContent("Drag an action here")
    expect(previewShown()).toBe(true)
  })

  it("follows the draft while nothing is typed: another action, an undo, a removal", async () => {
    const user = renderEditor()
    await openEditor(user, "Key 2", "Double click")
    // Another action dropped on the open gesture: its editor shows that one.
    await choose(user, "Double click", "Mail")
    expect(screen.queryByRole("alertdialog")).toBeNull()
    expect(within(actionEditor()).getByRole("heading", { level: 2 })).toHaveTextContent("Mail")
    expect(screen.getByRole("checkbox", { name: "Override “Message”" })).not.toBeChecked()
    // Undone: back to the workflow.
    await user.click(screen.getByRole("button", { name: "Undo" }))
    expect(within(actionEditor()).getByRole("heading", { level: 2 })).toHaveTextContent("Deploy")
    // Removed: nothing to edit, the preview is back.
    await user.click(screen.getByRole("button", { name: "Remove Double click" }))
    expect(screen.queryByRole("alertdialog")).toBeNull()
    expect(editorOpen()).toBe(false)
    expect(previewShown()).toBe(true)
  })

  it("belongs to its layout, profile and key: another editor starts without it", async () => {
    const user = userEvent.setup()
    const editorFor = (profileId: string, saved: DeviceLayout) => (
      <DialogProvider>
        <LayoutEditor
          // As the layout designer keys it (pages/layout-designer.tsx).
          key={`${profileId}:${saved.id}`}
          profileId={profileId}
          view={view}
          model={mk2}
          saved={saved}
          onDirtyChange={vi.fn()}
          onSaved={vi.fn()}
        />
      </DialogProvider>
    )
    const { rerender } = render(editorFor("p", layout))
    await openEditor(user, "Key 2", "Double click")
    expect(editorOpen()).toBe(true)
    // Another profile (the shell asked over unsaved changes first).
    rerender(editorFor("other", layout))
    expect(editorOpen()).toBe(false)
    expect(previewShown()).toBe(true)
    // Another layout of the device.
    await openEditor(user, "Key 2", "Double click")
    rerender(editorFor("other", { ...layout, id: "second" }))
    expect(editorOpen()).toBe(false)
    // Another key: none can be chosen while the editor has the preview's place.
    await openEditor(user, "Key 2", "Single press")
    expect(screen.queryByRole("button", { name: "Key 1" })).toBeNull()
    // Once back, another key shows its own cards, none of them open.
    await user.click(screen.getByRole("button", { name: "Back to the device preview" }))
    await user.click(key("Key 1"))
    expect(editorOpen()).toBe(false)
    expect(card("Single press")).not.toHaveAttribute("aria-current")
    expect(row("Single press")).toHaveTextContent("Shop")
  })

  it("keeps what was typed when saving fails, and saves it on the next try", async () => {
    api.saveLayout.mockRejectedValueOnce(new Error("the agent is not reachable"))
    const user = renderEditor()
    await openEditor(user, "Key 2", "Double click")
    await user.type(screen.getByRole("textbox", { name: "Label for Double click" }), "Ship")
    await user.click(within(actionEditor()).getByRole("button", { name: /Save/ }))
    expect(await within(actionEditor()).findByRole("alert")).toHaveTextContent(
      "Not saved: the agent is not reachable",
    )
    // Still open, nothing lost.
    expect(screen.getByRole("textbox", { name: "Label for Double click" })).toHaveValue("Ship")
    const saved = await editorSave(user)
    expect(saved.pages[0]?.bindings[2]?.label).toBe("Ship")
  })

  it("is saved by the editing bar's Save as well", async () => {
    const user = renderEditor()
    await openEditor(user, "Key 2", "Double click")
    await user.type(screen.getByRole("textbox", { name: "Label for Double click" }), "Ship")
    expect(barSave()).toBeEnabled()
    const saved = await save(user)
    expect(saved.pages[0]?.bindings[2]?.label).toBe("Ship")
    await waitFor(() => {
      expect(editorOpen()).toBe(false)
    })
  })

  it("refuses to save to a gesture that runs something else now", async () => {
    const onDirtyChange = vi.fn()
    const user = renderEditor(layout, { onDirtyChange })
    await user.click(key("Key 2"))
    await choose(user, "Double click", "Mail")
    await user.click(screen.getByRole("button", { name: "Edit Double click" }))
    await user.type(screen.getByRole("textbox", { name: "Label for Double click" }), "Ship")
    // An undo puts the workflow back: the values typed for Mail stay, but
    // cannot go to the workflow.
    await user.click(screen.getByRole("button", { name: "Undo" }))
    expect(row("Double click")).toHaveTextContent("Deploy")
    const editor = actionEditor()
    expect(within(editor).getByRole("alert")).toHaveTextContent(
      "This gesture runs another action now",
    )
    expect(screen.getByRole("textbox", { name: "Label for Double click" })).toHaveValue("Ship")
    expect(within(editor).getByRole("button", { name: /Save/ })).toBeDisabled()
    // The form shows what was typed, read-only.
    expect(screen.getByRole("textbox", { name: "Label for Double click" })).toBeDisabled()
    // The editing bar's Save saves the layout without them; they stay here.
    const saved = await save(user)
    expect(saved.pages[0]?.bindings[2]).toEqual(layout.pages[0]?.bindings[2])
    expect(editorOpen()).toBe(true)
    // Still unsaved for the shell: switching away asks.
    await waitFor(() => {
      expect(onDirtyChange).toHaveBeenLastCalledWith(true)
    })
    await user.click(within(editor).getByRole("button", { name: "Cancel" }))
    expect(editorOpen()).toBe(false)
  })

  it("saves only what it changed: a title edited in the key header meanwhile stays", async () => {
    const user = renderEditor()
    await openEditor(user, "Key 2", "Single press")
    await user.click(screen.getByRole("checkbox", { name: "Override “Level”" }))
    // The key's title is the single press's label, edited in the key header.
    await user.type(screen.getByRole("textbox", { name: "Key title" }), "Hi")
    const saved = await editorSave(user)
    const click = saved.pages[0]?.bindings.find(
      (b) => b.control.index === 1 && b.trigger.type === "click",
    )
    expect(click?.label).toBe("Hi")
    expect(click?.target).toEqual({
      type: "action",
      action: "shop",
      overrides: { message: teamName, level: { type: "choice", value: "info" } },
    })
  })

  it("asks before a drop on the open gesture creates anything", async () => {
    const user = renderEditor()
    await openEditor(user, "Key 2", "Double click")
    await user.type(screen.getByRole("textbox", { name: "Label for Double click" }), "Ship")
    const slot = [...dnd.droppables].find((id) => id.endsWith(":doubleClick")) ?? "none"
    drop(NEW_MULTI_ACTION_DRAG_ID, slot)
    const dialog = await discardDialog()
    await user.click(within(dialog).getByRole("button", { name: "Cancel" }))
    // No Multi Action saved, none opened; the gesture and the values as they were.
    expect(api.saveWorkflow).not.toHaveBeenCalled()
    expect(screen.queryByRole("dialog", { name: "Multi Action" })).toBeNull()
    expect(row("Double click")).toHaveTextContent("Deploy")
    expect(screen.getByRole("textbox", { name: "Label for Double click" })).toHaveValue("Ship")
  })

  it("takes no typing while it saves", async () => {
    let finish: (() => void) | undefined
    api.saveLayout.mockImplementationOnce(
      (_, saved) =>
        new Promise((resolve) => {
          finish = () => {
            resolve(savedByAgent(saved))
          }
        }),
    )
    const user = renderEditor()
    await openEditor(user, "Key 2", "Double click")
    await user.type(screen.getByRole("textbox", { name: "Label for Double click" }), "Ship")
    await user.click(within(actionEditor()).getByRole("button", { name: /Save/ }))
    expect(screen.getByRole("textbox", { name: "Label for Double click" })).toBeDisabled()
    expect(within(actionEditor()).getByRole("button", { name: "Cancel" })).toBeDisabled()
    await act(async () => {
      finish?.()
      await Promise.resolve()
    })
    await waitFor(() => {
      expect(editorOpen()).toBe(false)
    })
    expect(
      (api.saveLayout.mock.calls.at(-1)?.[1] as DeviceLayout).pages[0]?.bindings[2]?.label,
    ).toBe("Ship")
  })
})

describe("gesture cards open the action editor", () => {
  const card = (name: string) => screen.getByRole("group", { name })
  const ran = () =>
    api.runAction.mock.calls.length +
    api.runWorkflow.mock.calls.length +
    api.simulatePress.mock.calls.length

  it("opens the double-clicked card's editor, never running anything", async () => {
    const user = renderEditor()
    await user.click(key("Key 2"))
    // A click only selects the card: no editor, nothing run.
    await user.click(within(card("Double click")).getByText("Deploy"))
    expect(card("Double click")).toHaveFocus()
    expect(editorOpen()).toBe(false)
    expect(previewShown()).toBe(true)
    // A double-click opens that gesture's editor, in the preview's place.
    await user.dblClick(row("Long press"))
    expect(actionEditor()).toHaveAttribute("data-gesture", "longPress")
    expect(actionEditor()).toHaveTextContent("Key 2 · Long press")
    expect(card("Long press")).toHaveAttribute("aria-current", "true")
    // Another card's double-click switches (nothing typed: without asking).
    await user.dblClick(within(card("Double click")).getByText("Deploy"))
    expect(actionEditor()).toHaveAttribute("data-gesture", "doubleClick")
    expect(screen.queryByRole("dialog")).toBeNull()
    expect(ran()).toBe(0)
    expect(api.saveLayout).not.toHaveBeenCalled()
  })

  it("opens from the keyboard with Enter or Space on a focused card", async () => {
    const user = renderEditor()
    await user.click(key("Key 2"))
    act(() => {
      card("Single press").focus()
    })
    await user.keyboard("{Enter}")
    expect(actionEditor()).toHaveAttribute("data-gesture", "click")
    await user.click(
      within(actionEditor()).getByRole("button", { name: "Back to the device preview" }),
    )
    expect(editorOpen()).toBe(false)
    act(() => {
      card("Long press").focus()
    })
    await user.keyboard(" ")
    expect(actionEditor()).toHaveAttribute("data-gesture", "longPress")
    expect(ran()).toBe(0)
  })

  it("edits and saves parameters through the editor a double-click opened", async () => {
    const user = renderEditor()
    await user.click(key("Key 2"))
    await user.dblClick(within(card("Single press")).getByText("Shop"))
    await user.click(screen.getByRole("checkbox", { name: "Override “Level”" }))
    await user.click(screen.getByRole("combobox", { name: "Level" }))
    await user.click(await screen.findByRole("option", { name: "warn" }))
    const saved = await editorSave(user)
    expect(
      saved.pages[0]?.bindings.find((b) => b.control.index === 1 && b.trigger.type === "click")
        ?.target,
    ).toEqual({
      type: "action",
      action: "shop",
      overrides: { message: teamName, level: { type: "choice", value: "warn" } },
    })
    // The card marks the two overrides.
    expect(within(card("Single press")).getByText("2 parameters overridden")).toBeInTheDocument()
    expect(ran()).toBe(0)
  })

  it("asks before a double-click on another card drops a typed timing", async () => {
    const user = renderEditor()
    await user.click(key("Key 2"))
    await user.dblClick(row("Long press"))
    const press = within(actionEditor()).getByLabelText("Long-press time (ms)")
    await user.clear(press)
    await user.type(press, "900")
    await user.dblClick(within(card("Single press")).getByText("Shop"))
    const dialog = await screen.findByRole("alertdialog")
    await user.click(within(dialog).getByRole("button", { name: "Cancel" }))
    // Kept, the long press still open.
    expect(actionEditor()).toHaveAttribute("data-gesture", "longPress")
    expect(press).toHaveValue("900")
    // Saved by the editing bar's Save too, where it always was.
    const saved = await save(user)
    expect(saved.pages[0]?.gestures).toEqual([
      { control: { kind: "key", index: 1 }, longPressMs: 900 },
    ])
  })

  it("lets an empty gesture take a dropped action, then opens it on a double-click", async () => {
    const user = renderEditor()
    await user.click(key("Key 3"))
    expect(
      within(card("Long press")).getByRole("button", { name: "Add an action to Long press" }),
    ).toBeInTheDocument()
    await choose(user, "Long press", "Mail")
    expect(row("Long press")).toHaveTextContent("Mail")
    expect(within(card("Long press")).getByText("Log message")).toBeInTheDocument()
    await user.dblClick(within(card("Long press")).getByText("Mail"))
    expect(actionEditor()).toHaveAttribute("data-gesture", "longPress")
    expect(ran()).toBe(0)
  })

  it("loads a layout saved before the timing moved and saves it back unchanged", async () => {
    const user = renderEditor()
    await user.click(key("Key 2"))
    await user.dblClick(row("Long press"))
    expect(within(actionEditor()).getByLabelText("Long-press time (ms)")).toHaveValue("1500")
    await user.click(
      within(actionEditor()).getByRole("button", { name: "Back to the device preview" }),
    )
    // Nothing edited: the layout as it was saved, every timing and override kept.
    await user.click(key("Key 1"))
    await choose(user, "Release", "Mail")
    const saved = await save(user)
    expect(saved.pages[0]?.gestures).toEqual(layout.pages[0]?.gestures)
    expect(saved.pages[1]).toEqual(layout.pages[1])
    const keyTwo = (page: DeviceLayout["pages"][number] | undefined) =>
      page?.bindings.filter((b) => b.control.index === 1)
    expect(keyTwo(saved.pages[0])).toEqual(keyTwo(layout.pages[0]))
  })

  it("never saves an invalid timing as another value, from the editing bar or ⌘S either", async () => {
    const user = renderEditor()
    await user.click(key("Key 2"))
    await user.dblClick(row("Long press"))
    const press = within(actionEditor()).getByLabelText("Long-press time (ms)")
    // Cleared (the default, valid) on the way to an invalid value.
    await user.clear(press)
    await user.type(press, "90")
    expect(within(actionEditor()).getByRole("button", { name: /Save/ })).toBeDisabled()
    // Unsaved: the editing bar's Save is on, but saves nothing and says why.
    await user.click(barSave())
    expect(api.saveLayout).not.toHaveBeenCalled()
    expect(
      within(actionEditor())
        .getAllByRole("alert")
        .map((a) => a.textContent),
    ).toContain("Not saved: Long-press time must be between 300 and 5000 ms.")
    await user.keyboard("{Meta>}s{/Meta}")
    await user.keyboard("{Control>}s{/Control}")
    expect(api.saveLayout).not.toHaveBeenCalled()
    expect(press).toHaveValue("90")
    // Fixed, it saves what is shown.
    await user.clear(press)
    await user.type(press, "2000")
    const saved = await save(user)
    expect(saved.pages[0]?.gestures).toEqual([
      { control: { kind: "key", index: 1 }, longPressMs: 2000 },
    ])
  })

  it("asks before dropping an invalid timing typed over the value it had", async () => {
    const user = renderEditor()
    await user.click(key("Key 2"))
    await user.dblClick(row("Double click"))
    // The default before and after: only the invalid text is unsaved.
    await user.type(within(actionEditor()).getByLabelText("Double-click window (ms)"), "5")
    expect(screen.getByRole("toolbar", { name: "Layout editing" })).toHaveTextContent("Unsaved")
    await user.click(
      within(actionEditor()).getByRole("button", { name: "Back to the device preview" }),
    )
    const dialog = await screen.findByRole("alertdialog")
    await user.click(within(dialog).getByRole("button", { name: "Discard changes" }))
    await waitFor(() => {
      expect(editorOpen()).toBe(false)
    })
    expect(api.saveLayout).not.toHaveBeenCalled()
  })

  it("follows an undo that changes only the timing while nothing is typed", async () => {
    const user = renderEditor()
    await user.click(key("Key 2"))
    await user.dblClick(row("Long press"))
    const press = () => within(actionEditor()).getByLabelText("Long-press time (ms)")
    await user.clear(press())
    await user.type(press(), "900")
    await editorSave(user)
    await user.dblClick(row("Long press"))
    expect(press()).toHaveValue("900")
    await user.click(screen.getByRole("button", { name: "Undo" }))
    await waitFor(() => {
      expect(press()).toHaveValue("1500")
    })
  })
})

describe("assigning from the Action Library without dragging", () => {
  const card = (name: string) => screen.getByRole("group", { name })
  const entry = (name: string) =>
    screen.getByRole("button", { name: `Drag ${name} onto a control` })
  const announcement = () =>
    document.querySelector<HTMLElement>("[data-slot=drop-announcement]")?.textContent ?? ""
  const settle = () =>
    act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0))
    })

  it("assigns the entry Enter is pressed on to the gesture whose Add action opened the library", async () => {
    const user = renderEditor()
    await user.click(key("Key 3"))
    await user.click(
      within(card("Long press")).getByRole("button", { name: "Add an action to Long press" }),
    )
    expect(screen.getByRole("searchbox", { name: "Search the library" })).toHaveFocus()
    const log = entry("Log message")
    expect(log).toHaveAccessibleDescription(
      "Enter assigns it to Long press of Key 3. Space starts a drag.",
    )
    log.focus()
    await user.keyboard("{Enter}")
    await settle()
    expect(row("Long press")).toHaveTextContent("Mail")
    expect(announcement()).toBe("Log message assigned to Long press of Key 3.")
    // The chosen gesture was used once: Enter now assigns to the key itself.
    expect(entry("Log message")).toHaveAccessibleDescription(
      "Enter assigns it to Key 3. Space starts a drag.",
    )
  })

  it("assigns it to the selected key when no gesture was chosen", async () => {
    const user = renderEditor()
    await user.click(key("Key 3"))
    entry("Log message").focus()
    await user.keyboard("{Enter}")
    await settle()
    expect(row("Single press")).toHaveTextContent("Mail")
    expect(announcement()).toBe("Log message assigned to Key 3.")
  })

  it("says what to do first while no control is selected, and assigns nothing", async () => {
    const user = renderEditor()
    const log = entry("Log message")
    expect(log).toHaveAccessibleDescription(
      "Select a control, then press Enter to assign it. Space starts a drag.",
    )
    log.focus()
    await user.keyboard("{Enter}")
    await settle()
    expect(announcement()).toBe(
      "Select a control first, then press Enter on an action to assign it.",
    )
    expect(api.createAction).not.toHaveBeenCalled()
  })
  it("never places an entry when Enter ends a keyboard drag started with Space", async () => {
    const user = renderEditor()
    await user.click(key("Key 3"))
    entry("Log message").focus()
    // Space starts dnd-kit's keyboard drag; Enter ends it where it is (nowhere here).
    await user.keyboard(" ")
    await user.keyboard("{Enter}")
    await settle()
    expect(row("Single press")).not.toHaveTextContent("Mail")
    expect(announcement()).not.toMatch(/assigned/)
  })

  it("announces nothing as assigned when the control refuses it", async () => {
    const user = renderEditor()
    // The Work Session controller goes on a gesture, never on the key itself.
    await user.click(key("Key 3"))
    entry("Work Session controller").focus()
    await user.keyboard("{Enter}")
    await settle()
    expect(announcement()).not.toMatch(/assigned/)
    expect(announcement()).not.toBe("")
    // Once the refusal is gone, nothing stale is said instead.
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 2600))
    })
    expect(announcement()).toBe("")
  })

  it("announces nothing as assigned when what Enter places cannot be made", async () => {
    api.saveWorkflow.mockRejectedValueOnce(new Error("disk full"))
    const user = renderEditor()
    await user.click(key("Key 3"))
    await user.click(
      within(card("Long press")).getByRole("button", { name: "Add an action to Long press" }),
    )
    screen.getByRole("button", { name: "Drag Multi Action onto a control" }).focus()
    await user.keyboard("{Enter}")
    await settle()
    expect(row("Long press")).not.toHaveTextContent("Multi")
    expect(announcement()).toBe("")
  })

  it("asks for one control while several are selected", async () => {
    const user = renderEditor()
    await user.click(key("Key 3"))
    await user.keyboard("{Shift>}")
    await user.click(key("Key 4"))
    await user.keyboard("{/Shift}")
    const log = entry("Log message")
    expect(log).toHaveAccessibleDescription(
      "Select only one control, then press Enter to assign it. Space starts a drag.",
    )
    log.focus()
    await user.keyboard("{Enter}")
    await settle()
    expect(announcement()).toBe(
      "Select only one control, then press Enter on an action to assign it.",
    )
  })

  it("assigns only to a chosen gesture while the gesture's action editor is open", async () => {
    const user = renderEditor()
    await user.click(key("Key 2"))
    await user.dblClick(row("Long press"))
    expect(entry("Log message")).toHaveAccessibleDescription(
      "Choose Add action on a gesture card, then press Enter to assign it there. Space starts a drag.",
    )
    entry("Log message").focus()
    await user.keyboard("{Enter}")
    await settle()
    expect(announcement()).toBe(
      "Choose Add action on a gesture card first, then press Enter on an action to assign it there.",
    )
    expect(api.createAction).not.toHaveBeenCalled()
  })
})
