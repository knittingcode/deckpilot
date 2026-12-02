import { describe, expect, it } from "vitest"

import contract from "./references.contract.json"
import { isWellFormedReference } from "./variables"

// The editor saves typed text as variables when it holds a reference the
// agent reads as one: the same cases are checked against the agent's
// grammar in crates/deckpilot-core/src/variables/expression.rs.

describe("the reference grammar contract", () => {
  it.each(contract.wellFormed)("reads %j as a reference", (reference) => {
    expect(isWellFormedReference(reference)).toBe(true)
  })

  it.each(contract.notWellFormed)("does not read %j as a reference", (reference) => {
    expect(isWellFormedReference(reference)).toBe(false)
  })
})
