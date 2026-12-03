// @vitest-environment jsdom
import "@testing-library/jest-dom/vitest"

import { DndContext, type DragEndEvent, type DragMoveEvent } from "@dnd-kit/core"
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { useState, type ReactNode } from "react"
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest"

import { i18n } from "@/i18n"
import { decodeTarget, encodeTarget } from "@/layout-editor/targets"
import type { ActionType, BindingTarget, ControlId, DeviceLayout } from "@/lib/types"
import { installDomStubs } from "@/test/dom"

import { DRAG_EDGE_DELAY_MS, carouselGeometry } from "./carousel-geometry"
import { type ActionEdit, isDirty, timingProblem } from "./action-edit"
import { GestureActionEditor } from "./gesture-action-editor"
import { GestureEditor, type GestureTargetGroup } from "./gesture-editor"
import { gestureSlotId } from "./model"

vi.mock("sonner", async () => (await import("@/test/toast")).sonnerModule)

/** The drop listeners and drop targets the cards registered, as dnd-kit keeps them. */
const dnd = vi.hoisted(() => ({
  monitors: new Set<{
    onDragEnd?: (event: DragEndEvent) => void
    onDragMove?: (event: DragMoveEvent) => void
  }>(),
  droppables: new Set<string>(),
  /** A drop target a drag is over, and what is dragged. */
  over: null as { id: string; data: unknown } | null,
  /** Something dragged that is over none of the cards. */
  dragging: null as { type: string; target: unknown } | null,
}))

vi.mock("@dnd-kit/core", async (original) => {
  const actual = await original<typeof import("@dnd-kit/core")>()
  const react = await import("react")
  return {
    ...actual,
    useDroppable: (args: Parameters<typeof actual.useDroppable>[0]) => {
      if (args.disabled) dnd.droppables.delete(String(args.id))
      else dnd.droppables.add(String(args.id))
      const result = actual.useDroppable(args)
      if (dnd.dragging !== null && dnd.over === null) {
        return {
          ...result,
          active: { id: "dragged", data: { current: dnd.dragging } },
        } as unknown as typeof result
      }
      if (dnd.over?.id !== String(args.id)) return result
      return {
        ...result,
        isOver: true,
        active: { id: "dragged", data: { current: dnd.over.data } },
      } as unknown as typeof result
    },
    useDndMonitor: (listener: Parameters<typeof actual.useDndMonitor>[0]) => {
      const current = react.useRef(listener)
      current.current = listener
      react.useEffect(() => {
        const entry = {
          onDragEnd: (event: DragEndEvent) => current.current.onDragEnd?.(event),
          onDragMove: (event: DragMoveEvent) => current.current.onDragMove?.(event),
        }
        dnd.monitors.add(entry)
        return () => {
          dnd.monitors.delete(entry)
        }
      }, [])
      actual.useDndMonitor(listener)
    },
  }
})

/** The width the cards' region is measured at (a ResizeObserver stand-in). */
let regionWidth = 1200
class FixedResizeObserver {
  callback: ResizeObserverCallback
  constructor(callback: ResizeObserverCallback) {
    this.callback = callback
  }
  observe() {
    const entry = { contentRect: { width: regionWidth, height: 200 } }
    this.callback([entry as unknown as ResizeObserverEntry], this)
  }
  unobserve() {}
  disconnect() {}
}

const KEY: ControlId = { kind: "key", index: 1 }

const pluginType: ActionType = {
  id: "acme.notify",
  name: "Notify",
  description: "",
  category: "Acme",
  requiresProject: false,
  parameters: [
    {
      key: "level",
      label: "Level",
      kind: { type: "choice", options: ["info", "warn"] },
      required: false,
    },
  ],
}
const profile = {
  actions: [
    { id: "shop", name: "Shop", actionType: pluginType.id, parameters: {}, icon: null },
    { id: "mail", name: "Mail", actionType: "general.log", parameters: {}, icon: null },
  ],
  workflows: [{ id: "deploy", name: "Deploy", steps: [] }],
  projects: [],
} as unknown as Parameters<typeof GestureEditor>[0]["profile"]

const groups: GestureTargetGroup[] = [
  {
    label: "Actions",
    options: [
      { value: "action:shop", label: "Shop", target: { type: "action", action: "shop" } },
      { value: "action:mail", label: "Mail", target: { type: "action", action: "mail" } },
    ],
  },
  {
    label: "Workflows",
    options: [
      {
        value: "workflow:deploy",
        label: "Deploy",
        target: { type: "workflow", workflow: "deploy" },
      },
    ],
  },
]

function layoutWith(bindings: DeviceLayout["pages"][number]["bindings"]): DeviceLayout {
  return {
    id: "layout",
    name: "Main",
    model: "elgato.streamdeck.mk2",
    homePage: "home",
    pages: [{ id: "home", name: "Home", bindings }],
  }
}

/** Key 2 with a single click on Shop and a double click on Deploy. */
const gestureKey = layoutWith([
  { control: KEY, trigger: { type: "click" }, target: { type: "action", action: "shop" } },
  {
    control: KEY,
    trigger: { type: "doubleClick" },
    target: { type: "workflow", workflow: "deploy" },
  },
])

let latest: DeviceLayout | null = null

function Harness({
  initial,
  resolveDrop,
  issues = [],
  incompatible,
  groups: offered = groups,
  onEdit,
  editing,
}: {
  initial: DeviceLayout
  resolveDrop?: (dragged: unknown) => BindingTarget | null
  issues?: string[]
  incompatible?: (target: BindingTarget) => string | null
  groups?: GestureTargetGroup[]
  onEdit?: (gesture: "click" | "doubleClick" | "longPress") => void
  editing?: "click" | "doubleClick" | "longPress" | null
}): ReactNode {
  const [draft, setDraft] = useState(initial)
  return (
    <DndContext>
      <GestureEditor
        draft={draft}
        pageId="home"
        control={KEY}
        profile={profile}
        groups={offered}
        encode={encodeTarget}
        decode={decodeTarget}
        types={[pluginType]}
        defaults={{ doubleClickMs: 300, longPressMs: 700 }}
        issues={issues}
        resolveDrop={resolveDrop}
        incompatible={incompatible}
        onEdit={onEdit}
        editing={editing}
        onChange={(next) => {
          latest = next
          setDraft(next)
        }}
      />
    </DndContext>
  )
}

function renderCards(initial: DeviceLayout, extra: Partial<Parameters<typeof Harness>[0]> = {}) {
  const user = userEvent.setup()
  render(<Harness initial={initial} {...extra} />)
  return user
}

const region = () => screen.getByRole("group", { name: "Gestures" })
const cards = () => [...document.querySelectorAll<HTMLElement>('[data-slot="gesture-card"]')]
const shown = () =>
  [...document.querySelectorAll<HTMLElement>("[data-carousel-item][data-visible]")].map(
    (item) => within(item).getAllByRole("group")[0]?.getAttribute("aria-labelledby") ?? "",
  )
/** What an assigned gesture's card shows it does. */
const assigned = (name: string) => {
  const header = screen
    .getByRole("group", { name })
    .querySelector<HTMLElement>("[data-slot=gesture-card-action]")
  if (!header) throw new Error(`nothing assigned to ${name}`)
  return header
}
const bindingsOf = (layout: DeviceLayout | null) =>
  layout?.pages[0]?.bindings.map((b) => [b.trigger.type, b.target]) ?? []

beforeAll(() => {
  installDomStubs()
})
beforeEach(() => {
  latest = null
  regionWidth = 1200
  dnd.monitors.clear()
  dnd.droppables.clear()
  dnd.over = null
  dnd.dragging = null
  vi.stubGlobal("ResizeObserver", FixedResizeObserver)
})
afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
  vi.useRealTimers()
})

describe("gesture cards", () => {
  it("draws every gesture with one shared card, labelled by its name", () => {
    renderCards(gestureKey)
    expect(region()).toBeInTheDocument()
    expect(cards()).toHaveLength(3)
    for (const name of ["Single press", "Double click", "Long press"]) {
      expect(within(region()).getByRole("group", { name })).toHaveAttribute(
        "data-slot",
        "gesture-card",
      )
    }
    // Independent assignments, each in its own card, by name only: no
    // chooser, nothing that opens a menu.
    expect(assigned("Single press")).toHaveTextContent("Shop")
    expect(assigned("Double click")).toHaveTextContent("Deploy")
    expect(screen.queryByRole("combobox")).toBeNull()
    expect(screen.queryByRole("listbox")).toBeNull()
    expect(assigned("Single press").querySelector("button, [tabindex], select")).toBeNull()
    expect(assigned("Single press").querySelector("svg")).not.toBeNull()
  })

  it("keeps the raw release as a card of the same kind while the key has no gestures", () => {
    renderCards(layoutWith([]))
    expect(cards()).toHaveLength(4)
    expect(screen.getByRole("group", { name: "Release" })).toHaveAttribute(
      "data-slot",
      "gesture-card",
    )
  })

  it("names the release plainly and explains it in a help tooltip", async () => {
    const user = renderCards(layoutWith([]), { resolveDrop: () => null })
    const release = screen.getByRole("group", { name: "Release" })
    // Empty: dashed, the same drop presentation as the gestures.
    expect(release).toHaveClass("border-dashed")
    expect(release).toHaveTextContent(/^ReleaseDrag an action here Add action$/)
    expect(release).toHaveAttribute("data-gesture-slot", "empty")
    const explanation = /Runs without delay when the key is released/
    expect(within(release).queryByText(explanation)).toBeNull()
    // The help button sits right after the name.
    const help = within(release).getByRole("button", { name: "Help: Release" })
    expect(within(release).getByText("Release").nextElementSibling).toBe(help)

    const tip = () => screen.queryByRole("tooltip")
    await user.hover(help)
    expect(await screen.findByRole("tooltip")).toHaveTextContent(explanation)
    await user.unhover(help)
    await user.keyboard("{Escape}")
    await waitFor(() => {
      expect(tip()).toBeNull()
    })
    // Keyboard focus opens it.
    act(() => {
      help.focus()
    })
    expect(await screen.findByRole("tooltip")).toHaveTextContent(explanation)
    // In a portal, outside the cards' clipping.
    const content = document.querySelector('[data-slot="tooltip-content"]')
    expect(region().contains(content)).toBe(false)
    act(() => {
      help.blur()
    })
    await waitFor(() => {
      expect(tip()).toBeNull()
    })
    // A click (a tap) toggles it.
    fireEvent.click(help)
    expect(await screen.findByRole("tooltip")).toHaveTextContent(explanation)
    fireEvent.click(help)
    await waitFor(() => {
      expect(tip()).toBeNull()
    })
  })

  it("shows an empty gesture as a dashed drop card with a way to add an action", async () => {
    // The Action Library beside the cards, as in the layout editor.
    const dock = document.createElement("aside")
    dock.dataset.slot = "library-dock"
    const search = document.createElement("input")
    search.type = "search"
    dock.append(search)
    document.body.append(dock)
    try {
      const onEdit = vi.fn()
      const user = renderCards(gestureKey, { resolveDrop: () => null, onEdit })
      const long = screen.getByRole("group", { name: "Long press" })
      // Its name, an icon, one line and "Add action", nothing else.
      expect(long).toHaveTextContent(/^Long pressDrag an action here Add action$/)
      expect(long).toHaveClass("border", "border-dashed")
      const body = long.querySelector<HTMLElement>("[data-slot=gesture-card-empty]")
      expect(body).toHaveAccessibleName("Nothing assigned to Long press")
      expect(body).toHaveClass("flex-1", "justify-center")
      expect(body).toHaveAttribute("aria-description", expect.stringMatching(/Action Library/))
      expect(body?.querySelector("svg")).toHaveClass("size-5")
      // Still the drop target.
      expect(dnd.droppables.has(gestureSlotId(KEY, "longPress"))).toBe(true)
      // Nothing to edit: no pencil, not focusable, a double-click opens nothing.
      expect(within(long).queryByRole("button", { name: "Edit Long press" })).toBeNull()
      expect(long).not.toHaveAttribute("tabindex")
      expect(within(long).queryByRole("combobox")).toBeNull()
      await user.dblClick(body as HTMLElement)
      expect(onEdit).not.toHaveBeenCalled()
      expect(screen.queryByRole("listbox")).toBeNull()
      // "Add action" takes the focus to the library's search, to pick one to drag here.
      await user.click(within(long).getByRole("button", { name: "Add an action to Long press" }))
      expect(search).toHaveFocus()
      expect(latest).toBeNull()
      // An assigned card has a solid border.
      expect(screen.getByRole("group", { name: "Single press" })).not.toHaveClass("border-dashed")
    } finally {
      dock.remove()
    }
  })

  it("removes one gesture's assignment and leaves the others", async () => {
    const user = renderCards(gestureKey)
    await user.click(screen.getByRole("button", { name: "Remove Double click" }))
    expect(bindingsOf(latest)).toEqual([["click", { type: "action", action: "shop" }]])
    expect(screen.getByRole("group", { name: "Double click" })).toHaveTextContent(
      "Drag an action here",
    )
    expect(assigned("Single press")).toHaveTextContent("Shop")
  })

  it("highlights a compatible drag and not an incompatible one", () => {
    const slot = gestureSlotId(KEY, "longPress")
    const card = () => screen.getByRole("group", { name: "Long press" })
    const incompatible = (target: BindingTarget) =>
      target.type === "workflow" ? "Workflows cannot run from a long press" : null
    dnd.over = { id: slot, data: { type: "target", target: { type: "action", action: "mail" } } }
    const view = render(
      <Harness initial={gestureKey} resolveDrop={() => null} incompatible={incompatible} />,
    )
    expect(card()).toHaveAttribute("data-drop", "accepted")
    expect(card()).toHaveClass("border-dashed", "border-workspace-selection")
    view.unmount()

    dnd.over = {
      id: slot,
      data: { type: "target", target: { type: "workflow", workflow: "deploy" } },
    }
    render(<Harness initial={gestureKey} resolveDrop={() => null} incompatible={incompatible} />)
    expect(card()).toHaveAttribute("data-drop", "rejected")
    expect(card()).not.toHaveClass("border-workspace-selection")
    expect(card()).toHaveClass("border-destructive")
    dnd.over = null
  })

  it("assigns a drop to the gesture of the card it lands on", async () => {
    renderCards(gestureKey, { resolveDrop: () => ({ type: "action", action: "mail" }) })
    const slot = gestureSlotId(KEY, "longPress")
    expect(dnd.droppables.has(slot)).toBe(true)
    const event = {
      active: { id: "library:action:mail", data: { current: {} } },
      over: { id: slot },
    } as unknown as DragEndEvent
    await act(async () => {
      for (const monitor of dnd.monitors) monitor.onDragEnd?.(event)
      await Promise.resolve()
    })
    expect(bindingsOf(latest)).toEqual([
      ["click", { type: "action", action: "shop" }],
      ["doubleClick", { type: "workflow", workflow: "deploy" }],
      ["longPress", { type: "action", action: "mail" }],
    ])
  })

  /** Drops what `resolveDrop` makes of it on the card of `gesture`. */
  async function dropOn(gesture: "click" | "doubleClick" | "longPress") {
    const event = {
      active: { id: "library:dragged", data: { current: {} } },
      over: { id: gestureSlotId(KEY, gesture) },
    } as unknown as DragEndEvent
    await act(async () => {
      for (const monitor of dnd.monitors) monitor.onDragEnd?.(event)
      await Promise.resolve()
    })
  }

  it("replaces an assigned gesture's action by a drop on its card, and only that one", async () => {
    const titled = layoutWith([
      {
        control: KEY,
        trigger: { type: "click" },
        target: {
          type: "action",
          action: "shop",
          overrides: { level: { type: "choice", value: "warn" } },
        },
        label: "Buy",
        appearance: { background: "#204060" },
      },
      {
        control: KEY,
        trigger: { type: "doubleClick" },
        target: { type: "workflow", workflow: "deploy" },
      },
    ])
    renderCards(titled, { resolveDrop: () => ({ type: "action", action: "mail" }) })
    // An assigned card takes drops like an empty one.
    expect(dnd.droppables.has(gestureSlotId(KEY, "click"))).toBe(true)
    await dropOn("click")
    // The new action, without the old one's parameter overrides; the key's
    // title and look stay; the double click is untouched.
    expect(latest?.pages[0]?.bindings).toEqual([
      {
        control: KEY,
        trigger: { type: "click" },
        target: { type: "action", action: "mail" },
        label: "Buy",
        appearance: { background: "#204060" },
      },
      {
        control: KEY,
        trigger: { type: "doubleClick" },
        target: { type: "workflow", workflow: "deploy" },
      },
    ])
    expect(assigned("Single press")).toHaveTextContent("Mail")
    expect(assigned("Double click")).toHaveTextContent("Deploy")
  })

  it("refuses a replacement that cannot run from the gesture or cannot be placed", async () => {
    const incompatible = (target: BindingTarget) =>
      target.type === "workflow" ? "Workflows cannot run from a single press" : null
    renderCards(gestureKey, {
      resolveDrop: () => ({ type: "workflow", workflow: "deploy" }),
      incompatible,
    })
    await dropOn("click")
    expect(latest).toBeNull()
    expect(assigned("Single press")).toHaveTextContent("Shop")
    cleanup()

    // A plugin action whose plugin is missing is not newly placed.
    const unavailable: GestureTargetGroup[] = [
      {
        label: "Actions",
        options: [
          { value: "action:shop", label: "Shop", target: { type: "action", action: "shop" } },
          {
            value: "action:mail",
            label: "Mail",
            target: { type: "action", action: "mail" },
            unavailable: "Plugin turned off",
          },
        ],
      },
    ]
    render(
      <Harness
        initial={gestureKey}
        groups={unavailable}
        resolveDrop={() => ({ type: "action", action: "mail" })}
      />,
    )
    await dropOn("click")
    expect(latest).toBeNull()
    expect(assigned("Single press")).toHaveTextContent("Shop")
  })

  it("keeps the carousel where it was after a replacement", async () => {
    regionWidth = 400
    const user = renderCards(gestureKey, {
      resolveDrop: () => ({ type: "action", action: "mail" }),
    })
    await user.click(screen.getByRole("button", { name: "Next gesture" }))
    expect(shown()).toEqual(["gesture-key:1-doubleClick-label"])
    await dropOn("doubleClick")
    expect(assigned("Double click")).toHaveTextContent("Mail")
    expect(shown()).toEqual(["gesture-key:1-doubleClick-label"])
  })

  it("shows every card that takes a drag while one is dragged, assigned ones too", () => {
    dnd.dragging = { type: "target", target: { type: "action", action: "mail" } }
    render(<Harness initial={gestureKey} resolveDrop={() => null} />)
    expect(screen.getByRole("group", { name: "Single press" })).toHaveAttribute(
      "data-drop",
      "available",
    )
    expect(screen.getByRole("group", { name: "Long press" })).toHaveAttribute(
      "data-drop",
      "available",
    )
    dnd.dragging = null
  })

  it("shows only the gesture, the action, its type and compact status marks", () => {
    const timed: DeviceLayout = {
      ...layoutWith([
        {
          control: KEY,
          trigger: { type: "click" },
          target: {
            type: "action",
            action: "shop",
            overrides: { level: { type: "choice", value: "warn" } },
          },
          label: "Ship",
        },
        {
          control: KEY,
          trigger: { type: "doubleClick" },
          target: { type: "workflow", workflow: "deploy" },
        },
        {
          control: KEY,
          trigger: { type: "longPress" },
          target: { type: "action", action: "mail" },
        },
      ]),
    }
    const page = timed.pages[0]
    if (page) page.gestures = [{ control: KEY, longPressMs: 1200 }]
    renderCards(timed, { onEdit: vi.fn() })
    const click = screen.getByRole("group", { name: "Single press" })
    // Its name, what it runs and its type, in a line each.
    expect(within(click).getByText("Shop")).toBeInTheDocument()
    expect(click.querySelector("[data-slot=gesture-card-type]")).toHaveTextContent("Notify")
    // How it is set up, as small marks that say it in full.
    const marks = (card: HTMLElement) =>
      [...card.querySelectorAll<HTMLElement>("[data-status]")].map((m) => m.dataset.status)
    expect(marks(click)).toEqual(["overrides", "label"])
    expect(within(click).getByText("1 parameter overridden")).toBeInTheDocument()
    expect(within(click).getByText("Label “Ship”")).toBeInTheDocument()
    expect(click.querySelector("[data-status=overrides]")).toHaveAttribute(
      "title",
      "1 parameter overridden",
    )
    // A Multi Action and a workflow say what they are; nothing to mark.
    const double = screen.getByRole("group", { name: "Double click" })
    expect(double.querySelector("[data-slot=gesture-card-type]")).toHaveTextContent("Multi Action")
    expect(marks(double)).toEqual([])
    expect(within(double).queryByText(/parameter/)).toBeNull()
    // The key's own long-press time is marked on the long press.
    const long = screen.getByRole("group", { name: "Long press" })
    expect(marks(long)).toEqual(["timing"])
    expect(
      within(long).getByText("Long-press time: 1200 ms (this computer's default: 700 ms)"),
    ).toBeInTheDocument()
    // No label field, override toggle, parameter or timing field, no helper
    // text, no nested scrolling: the status row is one line of one height.
    for (const card of cards()) {
      expect(within(card).queryByRole("checkbox")).toBeNull()
      expect(within(card).queryByRole("combobox")).toBeNull()
      expect(within(card).queryByRole("textbox")).toBeNull()
      expect(within(card).queryByRole("spinbutton")).toBeNull()
      expect(within(card).queryByLabelText(/Long-press time|Double-click window/)).toBeNull()
      expect(within(card).queryByText(/\{|\}/)).toBeNull()
      expect(card.querySelector("[data-slot=gesture-card-status]")).toHaveClass(
        "h-5",
        "overflow-hidden",
      )
      for (const element of card.querySelectorAll("*")) {
        expect(element.getAttribute("class") ?? "").not.toMatch(
          /overflow-(y-)?auto|overflow-scroll/,
        )
      }
    }
  })

  it("keeps the card's size whatever the number of parameters it overrides", () => {
    const many = {
      level: { type: "choice", value: "warn" },
      a: { type: "text", value: "1" },
      b: { type: "text", value: "2" },
      c: { type: "text", value: "3" },
      d: { type: "text", value: "4" },
    } as const
    renderCards(
      layoutWith([
        {
          control: KEY,
          trigger: { type: "click" },
          target: { type: "action", action: "shop", overrides: many },
        },
        {
          control: KEY,
          trigger: { type: "doubleClick" },
          target: { type: "action", action: "shop" },
        },
      ]),
      { onEdit: vi.fn() },
    )
    const structure = (name: string) =>
      [...screen.getByRole("group", { name }).children].map((child) => child.className)
    // The same parts with the same classes: five overrides are one mark.
    expect(structure("Single press")).toEqual(structure("Double click"))
    expect(
      within(screen.getByRole("group", { name: "Single press" })).getByText(
        "5 parameters overridden",
      ),
    ).toBeInTheDocument()
  })

  it("opens the editor by a double-click, Enter, Space or the pencil, never by a click", async () => {
    const onEdit = vi.fn()
    const user = renderCards(gestureKey, { onEdit, resolveDrop: () => null })
    const click = screen.getByRole("group", { name: "Single press" })
    const double = screen.getByRole("group", { name: "Double click" })
    // A click only focuses (selects) the card: nothing opens, nothing changes.
    await user.click(within(click).getByText("Shop"))
    expect(click).toHaveFocus()
    expect(onEdit).not.toHaveBeenCalled()
    expect(latest).toBeNull()
    // A double-click opens that gesture's editor, and only that one.
    await user.dblClick(within(double).getByText("Deploy"))
    expect(onEdit.mock.calls).toEqual([["doubleClick"]])
    // A double-click on the card's own buttons does only what they do.
    onEdit.mockClear()
    await user.dblClick(within(click).getByRole("button", { name: "Edit Single press" }))
    expect(onEdit.mock.calls.every(([gesture]) => gesture === "click")).toBe(true)
    onEdit.mockClear()
    // Keyboard: focus the card, Enter or Space opens it.
    expect(click).toHaveAttribute("tabindex", "0")
    expect(click).toHaveAccessibleDescription(/Double-click, or press Enter or Space/)
    act(() => {
      click.focus()
    })
    await user.keyboard("{Enter}")
    expect(onEdit.mock.calls).toEqual([["click"]])
    act(() => {
      double.focus()
    })
    await user.keyboard(" ")
    expect(onEdit.mock.calls).toEqual([["click"], ["doubleClick"]])
    // Enter on a button inside does what the button does, no second opening.
    onEdit.mockClear()
    act(() => {
      within(double).getByRole("button", { name: "Remove Double click" }).focus()
    })
    await user.keyboard("{Enter}")
    expect(onEdit).not.toHaveBeenCalled()
    // Touch: a visible pencil, no double tap needed.
    await user.click(within(click).getByRole("button", { name: "Edit Single press" }))
    expect(onEdit).toHaveBeenLastCalledWith("click")
  })

  it("never opens the editor while something is dragged", async () => {
    const onEdit = vi.fn()
    dnd.dragging = { type: "target", target: { type: "action", action: "mail" } }
    const user = userEvent.setup()
    render(<Harness initial={gestureKey} resolveDrop={() => null} onEdit={onEdit} />)
    const click = screen.getByRole("group", { name: "Single press" })
    await user.dblClick(within(click).getByText("Shop"))
    act(() => {
      click.focus()
    })
    await user.keyboard("{Enter}")
    expect(onEdit).not.toHaveBeenCalled()
    dnd.dragging = null
  })

  it("marks the gesture open in the editor, and only that one", () => {
    renderCards(gestureKey, { onEdit: vi.fn(), editing: "doubleClick" })
    const double = screen.getByRole("group", { name: "Double click" })
    expect(double).toHaveAttribute("aria-current", "true")
    expect(double).toHaveClass("border-workspace-selection")
    // Not a toggle: the card says which one is open.
    expect(within(double).getByRole("button", { name: "Edit Double click" })).not.toHaveAttribute(
      "aria-pressed",
    )
    const click = screen.getByRole("group", { name: "Single press" })
    expect(click).not.toHaveAttribute("aria-current")
    expect(within(click).getByRole("button", { name: "Edit Single press" })).toBeInTheDocument()
  })

  it("draws a plugin action's parameters with the shared parameter fields in its editor", async () => {
    const user = userEvent.setup()
    const binding = gestureKey.pages[0]?.bindings[0]
    if (!binding) throw new Error("no binding")
    const edit: ActionEdit = {
      context: {
        profileId: "p",
        modelId: "elgato.streamdeck.mk2",
        layoutId: "layout",
        pageId: "home",
        control: KEY,
        gesture: "click",
      },
      target: binding.target,
      initial: { label: null, overrides: {} },
      values: { label: null, overrides: {} },
    }
    const onChange = vi.fn()
    render(
      <GestureActionEditor
        edit={edit}
        binding={binding}
        stale={null}
        dirty={false}
        saving={false}
        error={null}
        draft={gestureKey}
        profile={profile}
        types={[pluginType]}
        titleInHeader={false}
        onChange={onChange}
        onSave={vi.fn()}
        onCancel={vi.fn()}
        onBack={vi.fn()}
      />,
    )
    await user.click(screen.getByRole("checkbox", { name: "Override “Level”" }))
    // Overriding starts from the action's own value (the type's first option here).
    expect(onChange).toHaveBeenLastCalledWith({
      label: null,
      overrides: { level: { type: "choice", value: "info" } },
    })
  })

  it("shows the backend's messages below the cards", () => {
    renderCards(gestureKey, { issues: ["Key 2: something is wrong"] })
    expect(screen.getAllByRole("alert").map((a) => a.textContent)).toEqual([
      "Key 2: something is wrong",
    ])
  })

  it("edits the key's long-press time in the long press's editor and explains invalid ones", async () => {
    const user = userEvent.setup()
    const timed: DeviceLayout = {
      ...gestureKey,
      pages: gestureKey.pages.map((page) => ({
        ...page,
        bindings: [
          ...page.bindings,
          {
            control: KEY,
            trigger: { type: "longPress" },
            target: { type: "action", action: "mail" },
          },
        ],
        gestures: [{ control: KEY, longPressMs: 1200 }],
      })),
    }
    const binding = timed.pages[0]?.bindings[2]
    if (!binding) throw new Error("no binding")
    const edit: ActionEdit = {
      context: {
        profileId: "p",
        modelId: "elgato.streamdeck.mk2",
        layoutId: "layout",
        pageId: "home",
        control: KEY,
        gesture: "longPress",
      },
      target: binding.target,
      initial: { label: null, overrides: {}, timing: 1200 },
      values: { label: null, overrides: {}, timing: 1200 },
    }
    const changes: { timing: number | null | undefined; text: string | undefined }[] = []
    /** The editor with its edit kept as the layout editor keeps it (use-action-edit.ts). */
    function Stateful() {
      const [current, setCurrent] = useState(edit)
      return (
        <GestureActionEditor
          edit={current}
          binding={binding}
          stale={null}
          dirty={isDirty(current)}
          saving={false}
          error={null}
          draft={timed}
          profile={profile}
          types={[pluginType]}
          titleInHeader={false}
          timingDefaults={{ doubleClickMs: 300, longPressMs: 700 }}
          onChange={(values, timingText) => {
            changes.push({ timing: values.timing, text: timingText })
            setCurrent((c) => ({
              ...c,
              values,
              ...(timingText === undefined ? {} : { timingText }),
            }))
          }}
          onSave={vi.fn()}
          onCancel={vi.fn()}
          onBack={vi.fn()}
        />
      )
    }
    render(<Stateful />)
    const long = screen.getByLabelText("Long-press time (ms)")
    const saveButton = () => screen.getByRole("button", { name: /Save/ })
    expect(long).toHaveValue("1200")
    expect(long).toHaveAttribute("placeholder", "Default (700)")
    expect(long).toHaveAccessibleDescription(/300–5000 ms/)
    expect(saveButton()).toBeDisabled()

    await user.clear(long)
    await user.type(long, "90")
    // What is typed stays as typed, explained, and Save stays off.
    expect(long).toHaveValue("90")
    expect(long).toHaveAttribute("aria-invalid", "true")
    expect(screen.getByRole("alert")).toHaveTextContent(
      "Long-press time must be between 300 and 5000 ms.",
    )
    expect(saveButton()).toBeDisabled()
    // Only valid values reach the timing: empty (the default) on the way, not 9 or 90.
    expect(changes.map((c) => c.timing)).toEqual([null, null, null])
    expect(changes.map((c) => c.text)).toEqual(["", "9", "90"])
    // A partial entry is not read as empty.
    await user.clear(long)
    await user.type(long, "1e")
    expect(long).toHaveAttribute("aria-invalid", "true")
    expect(saveButton()).toBeDisabled()

    await user.clear(long)
    await user.type(long, "0900")
    // Valid: taken as 900, the text left as typed.
    expect(long).toHaveValue("0900")
    expect(long).not.toHaveAttribute("aria-invalid")
    expect(changes.at(-1)).toEqual({ timing: 900, text: "0900" })
    expect(saveButton()).toBeEnabled()

    // "Use default" clears it.
    await user.click(screen.getByRole("button", { name: "Use the default long-press time" }))
    expect(changes.at(-1)).toEqual({ timing: null, text: "" })
    expect(long).toHaveValue("")
  })

  it("counts an invalid timing typed as unsaved, and never as a value to save", () => {
    const edit = (timingText?: string): ActionEdit => ({
      context: {
        profileId: "p",
        modelId: "elgato.streamdeck.mk2",
        layoutId: "layout",
        pageId: "home",
        control: KEY,
        gesture: "longPress",
      },
      target: { type: "action", action: "mail" },
      initial: { label: null, overrides: {}, timing: null },
      values: { label: null, overrides: {}, timing: null },
      ...(timingText === undefined ? {} : { timingText }),
    })
    expect(isDirty(edit())).toBe(false)
    expect(timingProblem(edit())).toBeNull()
    expect(isDirty(edit("5"))).toBe(true)
    expect(timingProblem(edit("5"))).toBe("Long-press time must be between 300 and 5000 ms.")
    expect(timingProblem(edit("1e3"))).toBe(
      "Long-press time must be a whole number of milliseconds.",
    )
    // Valid text is the value itself: nothing more to save.
    expect(isDirty(edit(""))).toBe(false)
  })

  it("offers no timing in a single press's editor", () => {
    const binding = gestureKey.pages[0]?.bindings[0]
    if (!binding) throw new Error("no binding")
    const edit: ActionEdit = {
      context: {
        profileId: "p",
        modelId: "elgato.streamdeck.mk2",
        layoutId: "layout",
        pageId: "home",
        control: KEY,
        gesture: "click",
      },
      target: binding.target,
      initial: { label: null, overrides: {}, timing: null },
      values: { label: null, overrides: {}, timing: null },
    }
    render(
      <GestureActionEditor
        edit={edit}
        binding={binding}
        stale={null}
        dirty={false}
        saving={false}
        error={null}
        draft={gestureKey}
        profile={profile}
        types={[pluginType]}
        titleInHeader={false}
        onChange={vi.fn()}
        onSave={vi.fn()}
        onCancel={vi.fn()}
        onBack={vi.fn()}
      />,
    )
    expect(screen.queryByLabelText(/Long-press time|Double-click window/)).toBeNull()
  })
})

describe("gesture carousel", () => {
  it("fits cards of at least 17rem, else whole cards between the rails", () => {
    expect(carouselGeometry(900, 3)).toEqual({ visible: 3, cardWidth: 292, overflowing: false })
    expect(carouselGeometry(700, 3)).toMatchObject({ visible: 2, overflowing: true })
    expect(carouselGeometry(300, 3)).toMatchObject({ visible: 1, overflowing: true })
    expect(carouselGeometry(300, 3).cardWidth).toBeCloseTo(220)
  })

  it("draws no arrows when every card fits", () => {
    regionWidth = 900
    renderCards(gestureKey)
    expect(shown()).toHaveLength(3)
    expect(screen.queryByRole("button", { name: "Previous gesture" })).toBeNull()
    expect(screen.queryByRole("button", { name: "Next gesture" })).toBeNull()
  })

  it("moves one card per arrow click, disabled at the ends", async () => {
    regionWidth = 700
    const user = renderCards(gestureKey)
    const previous = screen.getByRole("button", { name: "Previous gesture" })
    const next = screen.getByRole("button", { name: "Next gesture" })
    expect(shown()).toEqual(["gesture-key:1-click-label", "gesture-key:1-doubleClick-label"])
    expect(previous).toBeDisabled()
    expect(next).toBeEnabled()
    // Out of view a card takes no drops.
    expect(dnd.droppables.has(gestureSlotId(KEY, "longPress"))).toBe(false)

    await user.click(next)
    expect(shown()).toEqual(["gesture-key:1-doubleClick-label", "gesture-key:1-longPress-label"])
    expect(next).toBeDisabled()
    expect(previous).toBeEnabled()
    await user.click(previous)
    expect(shown()[0]).toBe("gesture-key:1-click-label")
  })

  it("follows Shift+wheel and a horizontal swipe, not the plain wheel", () => {
    regionWidth = 400
    renderCards(gestureKey)
    const now = vi.spyOn(performance, "now")
    now.mockReturnValue(1000)
    fireEvent.wheel(region(), { deltaY: 80 })
    expect(shown()[0]).toBe("gesture-key:1-click-label")
    fireEvent.wheel(region(), { deltaY: 80, shiftKey: true })
    expect(shown()[0]).toBe("gesture-key:1-doubleClick-label")
    // The rest of the same swipe does not move it further.
    fireEvent.wheel(region(), { deltaX: 80 })
    expect(shown()[0]).toBe("gesture-key:1-doubleClick-label")
    now.mockReturnValue(2000)
    fireEvent.wheel(region(), { deltaX: 80 })
    expect(shown()[0]).toBe("gesture-key:1-longPress-label")
    now.mockReturnValue(3000)
    fireEvent.wheel(region(), { deltaX: -80 })
    expect(shown()[0]).toBe("gesture-key:1-doubleClick-label")
    now.mockRestore()
  })

  it("keeps every card mounted and as tall as the row, with full-height rails", async () => {
    regionWidth = 400
    const user = renderCards(gestureKey)
    const items = () => [...document.querySelectorAll<HTMLElement>("[data-carousel-item]")]
    // One card in view, all three mounted; none collapsed or hidden, so the
    // row keeps the tallest card's height whichever is shown.
    expect(shown()).toHaveLength(1)
    expect(items()).toHaveLength(3)
    const track = document.querySelector('[data-slot="gesture-cards-track"]')
    expect(track).toHaveClass("items-stretch")
    for (const item of items()) {
      expect(item.className).not.toMatch(/\bh-0\b|hidden|invisible/)
    }
    const rails = ["Previous gesture", "Next gesture"].map((name) =>
      screen.getByRole("button", { name }),
    )
    for (const rail of rails) expect(rail).toHaveClass("self-stretch", "w-9", "h-auto")
    // A card out of view stays the same element while the cards move.
    const double = screen.getByRole("group", { name: "Double click" })
    await user.click(rails[1] as HTMLElement)
    await user.click(rails[0] as HTMLElement)
    expect(screen.getByRole("group", { name: "Double click" })).toBe(double)
  })

  it("brings a card into view when focus enters it", () => {
    regionWidth = 400
    renderCards(gestureKey)
    expect(shown()).toEqual(["gesture-key:1-click-label"])
    act(() => {
      screen.getByRole("button", { name: "Remove Double click" }).focus()
    })
    expect(shown()).toEqual(["gesture-key:1-doubleClick-label"])
  })

  it("advances while a drag rests at an edge", () => {
    regionWidth = 400
    vi.useFakeTimers()
    renderCards(gestureKey, { resolveDrop: () => null })
    const box = { left: 0, right: 400, top: 0, bottom: 200, width: 400, height: 200 }
    region().getBoundingClientRect = () => box as DOMRect
    const viewport = region().querySelector<HTMLElement>('[data-slot="gesture-cards-viewport"]')
    if (viewport)
      viewport.getBoundingClientRect = () => ({ ...box, left: 36, right: 364 }) as DOMRect
    const move = (x: number) => {
      const event = {
        activatorEvent: new MouseEvent("pointerdown", { clientX: 200, clientY: 100 }),
        delta: { x: x - 200, y: 0 },
      } as unknown as DragMoveEvent
      for (const monitor of dnd.monitors) monitor.onDragMove?.(event)
    }
    act(() => {
      move(200)
      vi.advanceTimersByTime(DRAG_EDGE_DELAY_MS * 2)
    })
    expect(shown()).toEqual(["gesture-key:1-click-label"])
    act(() => {
      move(380)
      vi.advanceTimersByTime(DRAG_EDGE_DELAY_MS)
    })
    expect(shown()).toEqual(["gesture-key:1-doubleClick-label"])
    act(() => {
      vi.advanceTimersByTime(DRAG_EDGE_DELAY_MS)
    })
    expect(shown()).toEqual(["gesture-key:1-longPress-label"])
  })

  it("speaks Polish and keeps long names within the card", async () => {
    regionWidth = 700
    await i18n.changeLanguage("pl")
    try {
      renderCards(layoutWith([]))
      expect(screen.getByRole("group", { name: "Gesty" })).toBeInTheDocument()
      expect(screen.getByRole("group", { name: "Zwolnienie" })).toBeInTheDocument()
      expect(screen.getByRole("button", { name: "Pomoc: Zwolnienie" })).toBeInTheDocument()
      expect(screen.queryByText(/natychmiastowe/)).toBeNull()
      expect(screen.getByRole("button", { name: "Poprzedni gest" })).toBeDisabled()
      expect(screen.getByRole("button", { name: "Następny gest" })).toBeEnabled()
      const title = screen.getByText("Pojedyncze kliknięcie")
      expect(title).toHaveClass("break-words", "min-w-0")
      // Empty gestures and the raw release invite a drop from the library.
      expect(screen.getAllByText("Przeciągnij akcję tutaj")).toHaveLength(4)
      expect(
        document.querySelector('[aria-label="Nic nie przypisano do: Dwukrotne kliknięcie"]'),
      ).not.toBeNull()
    } finally {
      await i18n.changeLanguage("en")
    }
  })
})
