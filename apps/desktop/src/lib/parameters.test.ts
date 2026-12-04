import { describe, expect, it } from "vitest"

import { buildParameters, describeValue, initialValue, isUnset } from "./parameters"
import type { ParameterSpec } from "./types"

const text: ParameterSpec = {
  key: "message",
  label: "Message",
  kind: { type: "text", multiline: false },
  required: true,
}
const optionalText: ParameterSpec = { ...text, key: "note", required: false }
const choice: ParameterSpec = {
  key: "direction",
  label: "Direction",
  kind: { type: "choice", options: ["next", "previous"] },
  required: true,
}
const integer: ParameterSpec = {
  key: "count",
  label: "Count",
  kind: { type: "integer", min: 1 },
  required: false,
}

describe("initialValue", () => {
  it("prefers declared defaults", () => {
    const spec = { ...choice, default: { type: "choice", value: "previous" } } as const
    expect(initialValue(spec)).toEqual({ type: "choice", value: "previous" })
  })

  it("derives empty values from the kind", () => {
    expect(initialValue(text)).toEqual({ type: "text", value: "" })
    expect(initialValue(choice)).toEqual({ type: "choice", value: "next" })
    expect(initialValue(integer)).toEqual({ type: "integer", value: 1 })
  })
})

describe("buildParameters", () => {
  it("leaves empty values out, required ones too: absent is missing, never blank", () => {
    const values = {
      message: { type: "text", value: "" },
      note: { type: "text", value: "  " },
      count: { type: "integer", value: 3 },
      direction: { type: "choice", value: "" },
    } as const
    expect(buildParameters([text, optionalText, integer, choice], values)).toEqual({
      count: { type: "integer", value: 3 },
    })
  })
})

describe("buildParameters with an action type", () => {
  const completion: ParameterSpec = {
    key: "completion",
    label: "Completion",
    kind: { type: "choice", options: ["launch", "wait"] },
    required: false,
  }

  it("never writes Run in terminal's Completion when it means the same as absent", () => {
    // An action saved here stays readable by 0.21.0 and older.
    expect(
      buildParameters([completion], { completion: initialValue(completion) }, "terminal.run"),
    ).toEqual({})
    expect(
      buildParameters(
        [completion],
        { completion: { type: "choice", value: "wait" } },
        "terminal.run",
      ),
    ).toEqual({ completion: { type: "choice", value: "wait" } })
  })

  it("keeps the same value for other action types", () => {
    expect(buildParameters([completion], { completion: initialValue(completion) })).toEqual({
      completion: { type: "choice", value: "launch" },
    })
  })
})

describe("describeValue", () => {
  it("formats resource references", () => {
    expect(describeValue({ type: "resource", value: { type: "fixed", key: "shop.repo" } })).toBe(
      "shop.repo",
    )
    expect(
      describeValue({ type: "resource", value: { type: "projectRole", role: "repository" } }),
    ).toBe("active project › repository")
  })
})

describe("references", () => {
  it("are described without being resolved", () => {
    expect(describeValue({ type: "reference", value: "shared.projects.favorite" })).toBe(
      "{{ shared.projects.favorite }}",
    )
    expect(describeValue({ type: "template", value: "cd {{ shared.paths.root }}" })).toBe(
      "cd {{ shared.paths.root }}",
    )
  })

  it("count as values of required parameters", () => {
    const values = {
      message: { type: "template", value: "{{ system.project.current.key }}" },
      note: { type: "reference", value: "" },
    } as const
    expect(buildParameters([text, optionalText], values)).toEqual({
      message: { type: "template", value: "{{ system.project.current.key }}" },
    })
  })
})

describe("isUnset", () => {
  const number: ParameterSpec = {
    key: "repeat",
    label: "Repeat",
    kind: { type: "integer", min: 1 },
    required: false,
  }
  const choice: ParameterSpec = {
    key: "layer",
    label: "Layer",
    kind: { type: "choice", options: ["status", "activity"] },
    required: false,
  }

  it("is an emptied optional number or an optional choice on Default", () => {
    expect(isUnset(number, { type: "text", value: "" })).toBe(true)
    expect(isUnset(number, { type: "integer", value: 1 })).toBe(false)
    expect(isUnset(choice, { type: "choice", value: "" })).toBe(true)
    expect(isUnset(choice, { type: "choice", value: "status" })).toBe(false)
    expect(isUnset({ ...number, required: true }, { type: "text", value: "" })).toBe(false)
  })
})
