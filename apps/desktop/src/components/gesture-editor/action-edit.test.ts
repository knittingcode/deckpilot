import { describe, expect, it } from "vitest"

import type { ControlId, DeviceLayout } from "@/lib/types"

import { applyEdit, isDirty, openEdit, sameValues, staleness } from "./action-edit"
import { convertToGestures, setGesture } from "./model"

const KEY: ControlId = { kind: "key", index: 0 }
const OTHER: ControlId = { kind: "key", index: 1 }
const warn = { type: "choice", value: "warn" } as const

const layout: DeviceLayout = {
  id: "layout",
  name: "Main",
  model: "elgato.streamdeck.mk2",
  homePage: "home",
  pages: [
    {
      id: "home",
      name: "Home",
      bindings: [
        { control: KEY, trigger: { type: "press" }, target: { type: "action", action: "a" } },
        {
          control: OTHER,
          trigger: { type: "click" },
          target: { type: "action", action: "a", overrides: { level: warn } },
          label: "Other",
        },
        {
          control: OTHER,
          trigger: { type: "longPress" },
          target: { type: "action", action: "a" },
        },
      ],
    },
  ],
}

const context = (control: ControlId, gesture: "click" | "doubleClick" | "longPress") => ({
  profileId: "p",
  modelId: "elgato.streamdeck.mk2",
  layoutId: "layout",
  pageId: "home",
  control,
  gesture,
})

describe("the gesture action editor's edit", () => {
  it("opens a gesture's label and overrides, and nothing for an empty gesture", () => {
    const edit = openEdit(layout, context(OTHER, "click"))
    expect(edit?.values).toEqual({ label: "Other", overrides: { level: warn } })
    expect(isDirty(edit ?? null)).toBe(false)
    expect(openEdit(layout, context(OTHER, "doubleClick"))).toBeNull()
  })

  it("puts its values on its own gesture only", () => {
    const edit = openEdit(layout, context(OTHER, "longPress"))
    if (!edit) throw new Error("no edit")
    const changed = { ...edit, values: { label: "Long", overrides: { level: warn } } }
    expect(isDirty(changed)).toBe(true)
    const result = applyEdit(layout, changed)
    if ("error" in result) throw new Error(result.error)
    const bindings = result.layout.pages[0]?.bindings
    expect(bindings?.[2]).toEqual({
      control: OTHER,
      trigger: { type: "longPress" },
      target: { type: "action", action: "a", overrides: { level: warn } },
      label: "Long",
    })
    // The click of the same key, with the same action, is as it was.
    expect(bindings?.[1]).toEqual(layout.pages[0]?.bindings[1])
    expect(bindings?.[0]).toEqual(layout.pages[0]?.bindings[0])
  })

  it("leaves no empty overrides and no empty label", () => {
    const edit = openEdit(layout, context(OTHER, "click"))
    if (!edit) throw new Error("no edit")
    const result = applyEdit(layout, { ...edit, values: { label: "", overrides: {} } })
    if ("error" in result) throw new Error(result.error)
    expect(result.layout.pages[0]?.bindings[1]).toEqual({
      control: OTHER,
      trigger: { type: "click" },
      target: { type: "action", action: "a" },
      label: null,
    })
  })

  it("finds the single press again once the key has gestures", () => {
    const edit = openEdit(layout, context(KEY, "click"))
    if (!edit) throw new Error("no edit")
    const converted = convertToGestures(layout, "home", KEY).layout
    expect(staleness(converted, edit)).toBeNull()
    const result = applyEdit(converted, { ...edit, values: { label: "Now", overrides: {} } })
    if ("error" in result) throw new Error(result.error)
    expect(result.layout.pages[0]?.bindings[0]).toMatchObject({
      trigger: { type: "click" },
      label: "Now",
    })
  })

  it("refuses a gesture that runs something else now, or nothing", () => {
    const edit = openEdit(layout, context(OTHER, "longPress"))
    if (!edit) throw new Error("no edit")
    const replaced = setGesture(layout, "home", OTHER, "longPress", { type: "back" })
    expect(staleness(replaced, edit)).toBe("changed")
    expect(applyEdit(replaced, edit)).toEqual({ error: "changed" })
    const removed = setGesture(layout, "home", OTHER, "longPress", null)
    expect(applyEdit(removed, edit)).toEqual({ error: "missing" })
  })

  it("compares values whatever the order of their overrides", () => {
    const info = { type: "choice", value: "info" } as const
    expect(
      sameValues(
        { label: null, overrides: { a: warn, b: info } },
        { label: "", overrides: { b: info, a: warn } },
      ),
    ).toBe(true)
    expect(
      sameValues({ label: null, overrides: { a: warn } }, { label: null, overrides: { a: info } }),
    ).toBe(false)
  })
})
