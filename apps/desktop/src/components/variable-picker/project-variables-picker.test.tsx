// @vitest-environment jsdom
// The picker and the `{{` autocomplete offer the project variables
// (Projects › Variables) as `projects.current.<key>`, by what fits a field:
// text where text goes, a command (argv) only whole, into a
// one-argument-per-line field such as Run in terminal's command.
import "@testing-library/jest-dom/vitest"

import { cleanup, screen, waitFor } from "@testing-library/react"
import { useState } from "react"
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest"

import { ParameterField } from "@/components/parameter-field"
import { pluginModules } from "@/lib/plugin-actions"
import type {
  CatalogEntry,
  ParameterSpec,
  ParameterValue,
  ProjectVariableDefinition,
} from "@/lib/types"
import { api, resetApi } from "@/test/api-mock"
import { installDomStubs } from "@/test/dom"
import { agentConnection } from "@/test/fixtures"
import { projectsPlugin } from "@/test/first-party"
import { renderWithApp } from "@/test/render"
import { resetBackend } from "@/test/tauri"

vi.mock("@/lib/api", async () => (await import("@/test/api-mock")).apiModule)
vi.mock("@tauri-apps/api/event", async () => (await import("@/test/tauri")).eventModule)

const DEFINITIONS: ProjectVariableDefinition[] = [
  {
    key: "command",
    label: "Start command",
    valueType: { type: "argv" },
    default: { type: "argv", value: ["bonprix", "status"] },
  },
  { key: "suffix", label: "Suffix", valueType: { type: "string" } },
  { key: "token", label: "Token", valueType: { type: "secretRef" } },
]

/** Run in terminal's `command` (decision OD-3): a program and its arguments, one per line. */
const command: ParameterSpec = {
  key: "command",
  label: "Command",
  kind: { type: "lines", itemLabel: "Program or argument" },
  required: false,
}
const message: ParameterSpec = {
  key: "message",
  label: "Message",
  kind: { type: "text", multiline: false },
  required: true,
}

beforeAll(installDomStubs)
beforeEach(() => {
  vi.stubEnv("VITE_DECKPILOT_PLUGINS", "1")
  api.listVariables.mockResolvedValue([])
  api.previewReferences.mockResolvedValue([])
  api.listProjectVariables.mockResolvedValue(DEFINITIONS)
})
afterEach(() => {
  cleanup()
  resetApi()
  resetBackend()
  vi.unstubAllEnvs()
})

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

function renderField(spec: ParameterSpec, initial: ParameterValue, projects = true) {
  const onChange = vi.fn<(value: ParameterValue) => void>()
  const rendered = renderWithApp(<Field spec={spec} initial={initial} onChange={onChange} />, {
    agent: agentConnection({ capabilities: ["variables"] }),
    pluginModules: pluginModules(projects ? [projectsPlugin()] : []),
  })
  return { ...rendered, onChange }
}

const optionLabels = () => screen.getAllByRole("option").map((o) => o.textContent)

describe("project variables in the picker", () => {
  it("offers a text variable in the {{ autocomplete and inserts projects.current.<key>", async () => {
    const { user, onChange } = renderField(message, { type: "text", value: "" })
    const input = screen.getByRole("combobox", { name: /^Message/ })
    await user.type(input, "deploy{{{{suf")
    await waitFor(() => {
      expect(optionLabels()).toEqual([expect.stringContaining("Suffix")])
    })
    await user.keyboard("{Enter}")
    expect(input).toHaveValue("deploy{{ projects.current.suffix }}")
    expect(onChange).toHaveBeenLastCalledWith({
      type: "template",
      value: "deploy{{ projects.current.suffix }}",
    })
  })

  it("never offers a command or a secret inside text", async () => {
    const { user } = renderField(message, { type: "text", value: "" })
    await user.type(screen.getByRole("combobox", { name: /^Message/ }), "{{{{")
    await screen.findByRole("listbox")
    await waitFor(() => {
      expect(optionLabels().some((label) => label.includes("Suffix"))).toBe(true)
    })
    expect(optionLabels().some((label) => label.includes("Start command"))).toBe(false)
    expect(optionLabels().some((label) => label.includes("Token"))).toBe(false)
  })

  it("fills Run in terminal's command whole with the project's command", async () => {
    const { user, onChange } = renderField(command, { type: "text", value: "" })
    await user.click(screen.getByRole("button", { name: "Use a variable for Command" }))
    await screen.findByRole("combobox", { name: "Search variables" })
    // A command fits whole; text fits too (one line); a secret never does.
    await waitFor(() => {
      expect(optionLabels()).toEqual([
        expect.stringContaining("Start command"),
        expect.stringContaining("Suffix"),
      ])
    })
    await user.click(screen.getByRole("option", { name: /Start command/ }))
    expect(onChange).toHaveBeenLastCalledWith({
      type: "reference",
      value: "projects.current.command",
    })
  })

  it("lists the agent's own entry once when the agent lists project variables too", async () => {
    const fromAgent: CatalogEntry = {
      reference: "projects.current.suffix",
      label: "Suffix (agent)",
      group: "project",
      valueType: { type: "string" },
      availability: "available",
    }
    api.listVariables.mockResolvedValue([fromAgent])
    const { user } = renderField(message, { type: "text", value: "" })
    await user.type(screen.getByRole("combobox", { name: /^Message/ }), "{{{{suf")
    await waitFor(() => {
      expect(optionLabels()).toEqual([expect.stringContaining("Suffix (agent)")])
    })
  })

  it("offers none while the Projects plugin is off", async () => {
    const { user } = renderField(command, { type: "text", value: "" }, false)
    await user.click(screen.getByRole("button", { name: "Use a variable for Command" }))
    await screen.findByRole("combobox", { name: "Search variables" })
    await waitFor(() => {
      expect(api.listVariables).toHaveBeenCalled()
    })
    expect(screen.queryByRole("option", { name: /Start command/ })).toBeNull()
    expect(api.listProjectVariables).not.toHaveBeenCalled()
  })
})
