// @vitest-environment jsdom
// Projects › Variables: the definitions every project has (docs/variables.md,
// "Project variables").
import "@testing-library/jest-dom/vitest"

import { cleanup, screen, waitFor, within } from "@testing-library/react"
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest"

import { i18n } from "@/i18n"
import { describeStatus } from "@/lib/variables"
import type { Project, ProjectVariableDefinition } from "@/lib/types"
import { ProjectsPage } from "@/modules/projects/projects-page"
import { definitionOf, EMPTY_DRAFT, valueIssue } from "@/modules/projects/project-variables"
import { api, resetApi } from "@/test/api-mock"
import { installDomStubs } from "@/test/dom"
import { profileView, project } from "@/test/fixtures"
import { type AppRender, renderWithApp } from "@/test/render"
import { resetToasts, toast } from "@/test/toast"

vi.mock("@/lib/api", async () => (await import("@/test/api-mock")).apiModule)
vi.mock("sonner", async () => (await import("@/test/toast")).sonnerModule)

const ENVIRONMENT: ProjectVariableDefinition = {
  key: "environment",
  label: "Environment",
  valueType: { type: "string" },
  default: { type: "string", value: "" },
  builtin: true,
}
const COMMAND: ProjectVariableDefinition = {
  key: "command",
  label: "Command",
  valueType: { type: "argv" },
  default: { type: "argv", value: ["bonprix", "status"] },
}

beforeAll(installDomStubs)
beforeEach(() => {
  resetApi()
  resetToasts()
})
afterEach(cleanup)

async function renderVariables(definitions = [ENVIRONMENT, COMMAND], projects: Project[] = []) {
  let stored = [...definitions]
  api.getProfile.mockResolvedValue(profileView({ projects }))
  api.checkResources.mockResolvedValue([])
  api.listCredentials.mockResolvedValue([{ id: "bonprix-token", updatedAt: 0 }])
  api.listProjectVariables.mockImplementation(() => Promise.resolve([...stored]))
  api.saveProjectVariables.mockImplementation((next) => {
    stored = [...next]
    return Promise.resolve(next)
  })
  const rendered = renderWithApp(<ProjectsPage />)
  const section = await screen.findByRole("region", { name: "Variables" })
  await waitFor(() => {
    expect(within(section).getByRole("button", { name: "Add variable" })).toBeEnabled()
  })
  return { ...rendered, section }
}

async function newVariable(
  user: AppRender["user"],
  section: HTMLElement,
  key: string,
  label: string,
  type?: string,
) {
  await user.click(within(section).getByRole("button", { name: "Add variable" }))
  const form = await screen.findByRole("dialog", { name: "New project variable" })
  await user.type(within(form).getByRole("textbox", { name: "Key" }), key)
  await user.type(within(form).getByRole("textbox", { name: "Name" }), label)
  if (type) {
    await user.click(within(form).getByRole("combobox", { name: "Type" }))
    await user.click(await screen.findByRole("option", { name: type }))
  }
  return form
}

async function saved(user: AppRender["user"], form: HTMLElement) {
  await user.click(within(form).getByRole("button", { name: "Save" }))
  await waitFor(() => {
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument()
  })
  return api.saveProjectVariables.mock.calls.at(-1)?.[0] ?? []
}

describe("Projects › Variables", { timeout: 30_000 }, () => {
  it("creates a variable of each type, with rules, defaults and a credential", async () => {
    const { user, section } = await renderVariables([ENVIRONMENT])

    let form = await newVariable(user, section, "suffix", "Suffix")
    expect(within(form).getByText("Used as {{ projects.current.suffix }}")).toBeInTheDocument()
    await user.type(within(form).getByRole("textbox", { name: "Most characters" }), "8")
    await user.type(
      within(form).getByRole("textbox", { name: "Pattern (regular expression)" }),
      // user-event reads `[` as a key name: `[[` types one.
      "^-[[a-z]+$",
    )
    await user.click(within(form).getByRole("checkbox", { name: "Default value" }))
    await user.type(within(form).getByRole("textbox", { name: "Default" }), "-dev")
    await user.click(within(form).getByRole("checkbox", { name: /^Required/ }))
    let definitions = await saved(user, form)
    expect(definitions.at(-1)).toEqual({
      key: "suffix",
      label: "Suffix",
      valueType: { type: "string" },
      default: { type: "string", value: "-dev" },
      required: true,
      validation: { maxLength: 8, pattern: "^-[a-z]+$" },
    })

    form = await newVariable(user, section, "port", "Port", "Number")
    await user.type(within(form).getByRole("textbox", { name: "Smallest" }), "1")
    await user.type(within(form).getByRole("textbox", { name: "Largest" }), "65535")
    await user.click(within(form).getByRole("checkbox", { name: "Default value" }))
    await user.type(within(form).getByRole("textbox", { name: "Default" }), "8080")
    definitions = await saved(user, form)
    expect(definitions.at(-1)).toEqual({
      key: "port",
      label: "Port",
      valueType: { type: "integer" },
      default: { type: "integer", value: 8080 },
      validation: { min: 1, max: 65535 },
    })

    form = await newVariable(user, section, "debug", "Debug", "Yes/no")
    definitions = await saved(user, form)
    expect(definitions.at(-1)).toEqual({
      key: "debug",
      label: "Debug",
      valueType: { type: "boolean" },
    })

    form = await newVariable(user, section, "command", "Command", "Command (program and arguments)")
    expect(
      within(form).getByText("A command stays on this computer: it is never exported or imported."),
    ).toBeInTheDocument()
    await user.click(within(form).getByRole("checkbox", { name: "Default value" }))
    await user.type(within(form).getByRole("textbox", { name: "Default" }), "bonprix{Enter}status")
    definitions = await saved(user, form)
    expect(definitions.at(-1)).toEqual({
      key: "command",
      label: "Command",
      valueType: { type: "argv" },
      default: { type: "argv", value: ["bonprix", "status"] },
    })

    form = await newVariable(user, section, "token", "Token", "Secret (stored credential)")
    await user.click(within(form).getByRole("checkbox", { name: "Default value" }))
    await user.click(within(form).getByRole("combobox", { name: "Default" }))
    await user.click(await screen.findByRole("option", { name: "bonprix-token" }))
    definitions = await saved(user, form)
    // The credential's name, never a secret.
    expect(definitions.at(-1)).toEqual({
      key: "token",
      label: "Token",
      valueType: { type: "secretRef" },
      default: { type: "secretRef", value: "bonprix-token" },
    })
    expect(definitions.map((d) => d.key)).toEqual([
      "environment",
      "suffix",
      "port",
      "debug",
      "command",
      "token",
    ])
    expect(toast.success).toHaveBeenCalledWith("token saved")
  })

  it("refuses invalid, reserved and duplicate keys inline, and shows the backend's reason", async () => {
    const { user, section } = await renderVariables()
    const form = await newVariable(user, section, "Command", "Start")
    const save = within(form).getByRole("button", { name: "Save" })
    const key = within(form).getByRole("textbox", { name: "Key" })
    expect(
      within(form).getByText(
        "Use a lowercase letter, then up to 31 lowercase letters, digits or _.",
      ),
    ).toBeVisible()
    expect(key).toHaveAttribute("aria-invalid", "true")
    expect(save).toBeDisabled()
    await user.clear(key)
    await user.type(key, "repositories")
    expect(
      within(form).getByText(
        "“repositories” is already a project value (or kept for one); choose another key.",
      ),
    ).toBeVisible()
    await user.clear(key)
    await user.type(key, "environment")
    expect(within(form).getByText(/“environment” is already a project value/)).toBeVisible()
    await user.clear(key)
    await user.type(key, "command")
    expect(within(form).getByText("A variable “command” already exists.")).toBeVisible()
    expect(save).toBeDisabled()

    // What only the backend can tell is shown in the dialog, which stays open.
    await user.clear(key)
    await user.type(key, "start")
    api.saveProjectVariables.mockRejectedValueOnce({
      code: "projectVariables.invalidValidation",
      message: "the validation of `start` is not valid (pattern)",
      params: { key: "start", reason: "pattern" },
    })
    await user.click(save)
    expect(
      await within(form).findByText(
        /The project variables were not saved: The validation of `start` is not valid/,
      ),
    ).toBeVisible()
    expect(screen.getByRole("dialog", { name: "New project variable" })).toBeInTheDocument()
  })

  it("keeps the built-in environment: relabelled, never removed or retyped", async () => {
    const { user, section } = await renderVariables()
    const list = within(section).getByRole("list", { name: "Project variables" })
    expect(within(list).queryByRole("button", { name: "Delete Environment" })).toBeNull()
    expect(within(list).getByRole("button", { name: "Delete Command" })).toBeInTheDocument()
    await user.click(within(list).getByRole("button", { name: "Edit Environment" }))
    const form = await screen.findByRole("dialog", { name: "Edit Environment" })
    expect(within(form).getByRole("textbox", { name: "Key" })).toBeDisabled()
    expect(within(form).getByRole("combobox", { name: "Type" })).toBeDisabled()
    const label = within(form).getByRole("textbox", { name: "Name" })
    await user.clear(label)
    await user.type(label, "Stage")
    const definitions = await saved(user, form)
    expect(definitions[0]).toEqual({ ...ENVIRONMENT, label: "Stage" })
  })

  it("never changes a saved key: another key is another variable", async () => {
    const { user, section } = await renderVariables()
    await user.click(within(section).getByRole("button", { name: "Edit Command" }))
    const form = await screen.findByRole("dialog", { name: "Edit Command" })
    expect(within(form).getByRole("textbox", { name: "Key" })).toBeDisabled()
    expect(within(form).getByRole("combobox", { name: "Type" })).toBeDisabled()
    expect(within(form).getByText(/A saved key cannot be changed/)).toBeInTheDocument()
    const label = within(form).getByRole("textbox", { name: "Name" })
    await user.clear(label)
    await user.type(label, "Start command")
    const definitions = await saved(user, form)
    expect(definitions.map((d) => d.key)).toEqual(["environment", "command"])
    expect(definitions[1]?.label).toBe("Start command")
  })

  it("names the projects whose own values a deletion removes", async () => {
    const own = { command: { type: "argv" as const, value: ["bonprix", "start", "--frg"] } }
    const { user, section } = await renderVariables(
      [ENVIRONMENT, COMMAND],
      [
        project("PLG", {
          variables: { command: { type: "argv", value: ["bonprix", "start", "--plg"] } },
        }),
        project("FRG", { variables: own }),
        project("Shared"),
      ],
    )
    await user.click(within(section).getByRole("button", { name: "Delete Command" }))
    const confirm = screen.getByRole("alertdialog", { name: "Delete Command?" })
    expect(
      within(confirm).getByText(
        "Projects of this profile with their own value of it, which is deleted: PLG, FRG. Own values in other profiles are deleted too.",
      ),
    ).toBeVisible()
  })

  it("says a pattern matches anywhere, and leaves patterns to the core", async () => {
    const { user, section } = await renderVariables()
    const form = await newVariable(user, section, "stage", "Stage")
    expect(
      within(form).getByText(
        "Matched anywhere in the value — use ^…$ to match the whole value. Checked when you save.",
      ),
    ).toBeVisible()
    // A Rust pattern the browser cannot read is not refused here.
    await user.type(
      within(form).getByRole("textbox", { name: "Pattern (regular expression)" }),
      "(?i)frg",
    )
    await user.click(within(form).getByRole("checkbox", { name: "Default value" }))
    await user.type(within(form).getByRole("textbox", { name: "Default" }), "FRG")
    expect(
      within(form).getByText(
        "Preview not available for this pattern; it is checked when you save.",
      ),
    ).toBeVisible()
    const definitions = await saved(user, form)
    expect(definitions.at(-1)).toMatchObject({ validation: { pattern: "(?i)frg" } })
  })

  it("refuses a save made on a list that changed elsewhere, and reloads it", async () => {
    const { user, section } = await renderVariables()
    const form = await newVariable(user, section, "suffix", "Suffix")
    api.saveProjectVariables.mockRejectedValueOnce({
      code: "invalid.projectVariablesChanged",
      message: "the project variables were changed elsewhere; reload them and try again",
    })
    const loads = api.listProjectVariables.mock.calls.length
    await user.click(within(form).getByRole("button", { name: "Save" }))
    expect(
      await within(form).findByText(
        "The project variables were not saved: The project variables were changed elsewhere; reload them and try again.",
      ),
    ).toBeVisible()
    // Sent with the list as loaded, and the list is read again.
    expect(api.saveProjectVariables).toHaveBeenCalledWith(
      [ENVIRONMENT, COMMAND, { key: "suffix", label: "Suffix", valueType: { type: "string" } }],
      [ENVIRONMENT, COMMAND],
    )
    await waitFor(() => {
      expect(api.listProjectVariables.mock.calls.length).toBeGreaterThan(loads)
    })
  })

  it("deletes a variable after a confirmation that says what it removes", async () => {
    const { user, section } = await renderVariables()
    await user.click(within(section).getByRole("button", { name: "Delete Command" }))
    const confirm = screen.getByRole("alertdialog", { name: "Delete Command?" })
    expect(
      within(confirm).getByText(/Every project's own value of it is deleted too/),
    ).toBeVisible()
    await user.click(within(confirm).getByRole("button", { name: "Delete" }))
    await waitFor(() => {
      expect(api.saveProjectVariables).toHaveBeenCalledWith([ENVIRONMENT], [ENVIRONMENT, COMMAND])
    })
  })

  it("says when there are none, and works with a backend that has no project variables", async () => {
    api.listProjectVariables.mockRejectedValue("unknown command")
    api.getProfile.mockResolvedValue(profileView())
    api.checkResources.mockResolvedValue([])
    renderWithApp(<ProjectsPage />)
    expect(
      await screen.findByText("The project variables could not be loaded: Unknown command."),
    ).toBeInTheDocument()
    cleanup()
    await renderVariables([])
    expect(await screen.findByText("No project variables")).toBeInTheDocument()
  })
})

describe("project variable checks (mirroring deckpilot-core)", () => {
  it("checks values against type and rules", () => {
    const text = { valueType: { type: "string" as const }, validation: { choices: ["a", "b"] } }
    expect(valueIssue(text, { type: "string", value: "a" })).toBeNull()
    expect(valueIssue(text, { type: "string", value: "c" })).toBe("choices")
    expect(valueIssue({ valueType: { type: "string" } }, { type: "string", value: "a\nb" })).toBe(
      "lineBreak",
    )
    // An empty text is a value.
    expect(valueIssue({ valueType: { type: "string" } }, { type: "string", value: "" })).toBeNull()
    const command = { valueType: { type: "argv" as const }, validation: { maxItems: 2 } }
    expect(valueIssue(command, { type: "argv", value: [] })).toBe("items")
    expect(valueIssue(command, { type: "argv", value: ["a", "b", "c"] })).toBe("items")
    expect(valueIssue(command, { type: "argv", value: ["a", "b\tc"] })).toBe("item")
    expect(
      valueIssue(
        { valueType: { type: "integer" }, validation: { max: 3 } },
        { type: "integer", value: 4 },
      ),
    ).toBe("outOfRange")
    expect(valueIssue({ valueType: { type: "integer" } }, { type: "string", value: "4" })).toBe(
      "wrongType",
    )
  })

  it("refuses rules of another type and limits out of range", () => {
    const draft = { ...EMPTY_DRAFT, key: "port", label: "Port", kind: "integer" as const }
    expect(definitionOf({ ...draft, min: "5", max: "1" }, [])).toEqual({
      problems: { validation: "limit" },
    })
    // A pattern is the core's to judge (Rust's `regex`): only its length is checked here.
    expect(definitionOf({ ...draft, kind: "string", pattern: "(?i)frg" }, [])).toEqual({
      definition: {
        key: "port",
        label: "Port",
        valueType: { type: "string" },
        validation: { pattern: "(?i)frg" },
      },
    })
    expect(definitionOf({ ...draft, kind: "string", pattern: "x".repeat(257) }, [])).toEqual({
      problems: { validation: "pattern" },
    })
    expect(
      definitionOf(
        { ...draft, kind: "string", hasDefault: true, defaultText: "x", choices: "a\nb" },
        [],
      ),
    ).toEqual({ problems: { default: "choices" } })
    expect(definitionOf({ ...draft, key: "Port" }, [])).toEqual({ problems: { key: "invalid" } })
    expect(definitionOf({ ...draft, key: "port" }, ["PORT"])).toEqual({
      problems: { key: "duplicate" },
    })
  })
})

describe("project variables in reference diagnostics", () => {
  it("says where to define an unknown one, and why a project has no value", () => {
    const unknown = { status: "missing", reason: "unknownVariable" } as const
    expect(describeStatus(unknown, "projects.current.comand").detail).toBe(
      "No project variable “comand” is defined. Define it in Projects › Variables.",
    )
    expect(describeStatus(unknown, "shared.paths.root").detail).toBe("There is no such variable.")
    expect(
      describeStatus(
        { status: "missing", reason: "requiredWithoutValue" },
        "projects.current.command",
      ).detail,
    ).toBe("The project variable is required, and the project has no value.")
    expect(describeStatus({ status: "missing", reason: "invalidValue" }).detail).toBe(
      "The project's value does not fit the project variable.",
    )
  })
})

describe("Projects › Variables in Polish", { timeout: 30_000 }, () => {
  afterEach(async () => {
    await i18n.changeLanguage("en")
  })

  it("shows its texts in Polish", async () => {
    await i18n.changeLanguage("pl")
    api.getProfile.mockResolvedValue(profileView())
    api.checkResources.mockResolvedValue([])
    api.listProjectVariables.mockResolvedValue([ENVIRONMENT, COMMAND])
    api.listCredentials.mockResolvedValue([])
    renderWithApp(<ProjectsPage />)
    const section = await screen.findByRole("region", { name: "Zmienne" })
    expect(within(section).getByRole("button", { name: "Dodaj zmienną" })).toBeInTheDocument()
    expect(await within(section).findByText("Domyślnie: bonprix status")).toBeInTheDocument()
    expect(within(section).getByText("Wbudowana")).toBeInTheDocument()
    expect(within(section).getByRole("button", { name: "Edytuj Command" })).toBeInTheDocument()
  })
})
