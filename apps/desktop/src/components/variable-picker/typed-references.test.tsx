// @vitest-environment jsdom
import "@testing-library/jest-dom/vitest"

import { cleanup, screen, waitFor } from "@testing-library/react"
import { useState } from "react"
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest"

import { ParameterField } from "@/components/parameter-field"
import type { ParameterSpec, ParameterValue } from "@/lib/types"
import { api, resetApi } from "@/test/api-mock"
import { installDomStubs } from "@/test/dom"
import { agentConnection } from "@/test/fixtures"
import { renderWithApp } from "@/test/render"
import { resetBackend } from "@/test/tauri"
import { fakeVariableAgent } from "@/test/variables"

vi.mock("@/lib/api", async () => (await import("@/test/api-mock")).apiModule)
vi.mock("@tauri-apps/api/event", async () => (await import("@/test/tauri")).eventModule)

beforeAll(installDomStubs)
beforeEach(() => {
  fakeVariableAgent().install(api)
})
afterEach(() => {
  cleanup()
  resetApi()
  resetBackend()
})

/** Run in terminal's Arguments: one argument per line. */
const argumentsSpec: ParameterSpec = {
  key: "arguments",
  label: "Arguments",
  kind: { type: "lines", itemLabel: "Argument", maxItems: 64, maxLength: 4096 },
  required: false,
}
const message: ParameterSpec = {
  key: "message",
  label: "Message",
  kind: { type: "text", multiline: false },
  required: true,
}
const live = { agent: agentConnection({ capabilities: ["variables"] }) }

function Field({
  spec,
  initial,
  onChange,
}: {
  spec: ParameterSpec
  initial: ParameterValue
  onChange: (value: ParameterValue) => void
}) {
  const [value, setValue] = useState(initial)
  return (
    <ParameterField
      spec={spec}
      value={value}
      onChange={(next) => {
        setValue(next)
        onChange(next)
      }}
    />
  )
}

function renderField(spec: ParameterSpec, initial: ParameterValue, overrides = live) {
  const onChange = vi.fn<(value: ParameterValue) => void>()
  const rendered = renderWithApp(
    <Field spec={spec} initial={initial} onChange={onChange} />,
    overrides,
  )
  return { ...rendered, onChange }
}

describe("references typed or pasted (the 0.19.0 regression)", () => {
  it("saves a reference pasted into an argument as a variable, one argument", async () => {
    const { user, onChange } = renderField(argumentsSpec, {
      type: "text",
      value: "-lc\nplaceholder",
    })
    const second = screen.getByRole("combobox", { name: "Argument 2" })
    await user.clear(second)
    await user.click(second)
    await user.paste("{{ shared.paths.root }}")
    expect(onChange).toHaveBeenLastCalledWith({
      type: "template",
      value: "-lc\n{{ shared.paths.root }}",
    })
    // The template next to the value it runs with, for the active project.
    expect(await screen.findByText(/is now/)).toHaveTextContent("/src")
    await waitFor(() => {
      expect(screen.getByText(/^Runs with/)).toHaveTextContent("Runs with -lc /src")
    })
  })

  it("saves a reference typed into text as a variable; other braces stay text", async () => {
    const { user, onChange } = renderField(message, { type: "text", value: "" })
    const input = screen.getByRole("combobox", { name: /^Message/ })
    await user.click(input)
    await user.paste("{{ not a reference }}")
    expect(onChange).toHaveBeenLastCalledWith({ type: "text", value: "{{ not a reference }}" })
    await user.clear(input)
    await user.paste("cd {{ shared.paths.root }}")
    expect(onChange).toHaveBeenLastCalledWith({
      type: "template",
      value: "cd {{ shared.paths.root }}",
    })
  })

  it("converts plain text with a reference in one click, and back", async () => {
    // As the 0.19.0 editor saved it.
    const { user, onChange } = renderField(argumentsSpec, {
      type: "text",
      value: "-lc\n{{ shared.paths.root }}",
    })
    expect(screen.getByText(/Saved as plain text/)).toBeInTheDocument()
    await user.click(screen.getByRole("button", { name: "Use as variables" }))
    expect(onChange).toHaveBeenLastCalledWith({
      type: "template",
      value: "-lc\n{{ shared.paths.root }}",
    })
    expect(await screen.findByText(/is now/)).toHaveTextContent("/src")

    // Kept as typed on request; editing it then keeps it text.
    await user.click(screen.getByRole("button", { name: "Use as literal text" }))
    expect(onChange).toHaveBeenLastCalledWith({
      type: "text",
      value: "-lc\n{{ shared.paths.root }}",
    })
    await user.type(screen.getByRole("combobox", { name: "Argument 1" }), "x")
    expect(onChange).toHaveBeenLastCalledWith({
      type: "text",
      value: "-lcx\n{{ shared.paths.root }}",
    })
  })

  it("keeps text as text without an agent that resolves variables", async () => {
    const { user, onChange } = renderField(
      argumentsSpec,
      { type: "text", value: "-lc" },
      { agent: agentConnection() },
    )
    const first = screen.getByRole("textbox", { name: "Argument 1" })
    await user.clear(first)
    await user.click(first)
    await user.paste("{{ shared.paths.root }}")
    expect(onChange).toHaveBeenLastCalledWith({ type: "text", value: "{{ shared.paths.root }}" })
  })
})
