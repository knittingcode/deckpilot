import { describe, expect, it } from "vitest"

import { stableJson } from "./stable-json"

describe("stableJson", () => {
  it("does not depend on the order of keys, at any depth", () => {
    const added = { target: { overrides: { program: 1, arguments: [2, { b: 1, a: 2 }] } } }
    const stored = { target: { overrides: { arguments: [2, { a: 2, b: 1 }], program: 1 } } }
    expect(stableJson(added)).toBe(stableJson(stored))
  })

  it("still sees any other difference, and keeps the order of arrays", () => {
    expect(stableJson({ a: 1 })).not.toBe(stableJson({ a: 2 }))
    expect(stableJson({ a: 1 })).not.toBe(stableJson({ a: 1, b: null }))
    expect(stableJson([1, 2])).not.toBe(stableJson([2, 1]))
    // Undefined is left out, as JSON does.
    expect(stableJson({ a: 1, b: undefined })).toBe(stableJson({ a: 1 }))
  })
})
