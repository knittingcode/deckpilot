import { describe, expect, it } from "vitest"

import type { ParameterSpec } from "@/lib/types"

import { isProse } from "./literal-text"

const text = (key: string): ParameterSpec => ({
  key,
  label: key,
  kind: { type: "text", multiline: false },
  required: false,
})

describe("literal text", () => {
  it("spell checks prose for people (titles, messages) and nothing passed on as typed", () => {
    for (const key of ["title", "body", "details", "message"]) expect(isProse(text(key))).toBe(true)
    for (const key of ["program", "url", "path", "workingDirectory", "privateHosts"]) {
      expect(isProse(text(key))).toBe(false)
    }
    expect(isProse({ ...text("body"), kind: { type: "code", language: "json" } })).toBe(false)
  })
})
