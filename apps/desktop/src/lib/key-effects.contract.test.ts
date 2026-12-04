// What the action editor saves for new Set and Clear Key Effect actions:
// the form's first values (`initialValue`), what the user changes, and
// `buildParameters`, from the agent's own schemas. The agent side of the
// contract (modules/key-effects/src/tests.rs) checks the schemas against
// the definitions and that every saved action is accepted and runs.

import { describe, expect, it } from "vitest"

import { buildParameters, initialValue } from "./parameters"
import type { ParameterSpec, ParameterValue } from "./types"
import contract from "./key-effects.contract.json"

const types = contract.types as unknown as Record<string, ParameterSpec[]>

describe("Key Effects actions: what the editor saves", () => {
  for (const testCase of contract.cases) {
    it(testCase.name, () => {
      const specs = types[testCase.actionType] ?? []
      expect(specs.length).toBeGreaterThan(0)
      const values: Record<string, ParameterValue> = Object.fromEntries(
        specs.map((spec) => [spec.key, initialValue(spec, testCase.actionType)]),
      )
      Object.assign(values, testCase.edits as Record<string, ParameterValue>)
      expect(buildParameters(specs, values, testCase.actionType)).toEqual(testCase.saved)
    })
  }

  it("leaves every other action type's first values as they were", () => {
    const duration = (types["key-effects.set"] ?? []).find((s) => s.key === "durationMs")
    const layer = (types["key-effects.set"] ?? []).find((s) => s.key === "layer")
    expect(duration && initialValue(duration, "general.delay")).toEqual({
      type: "integer",
      value: 200,
    })
    expect(layer && initialValue(layer)).toEqual({ type: "choice", value: "status" })
  })
})
