// @vitest-environment jsdom
// A project's own values of the project variables, in the project form.
import "@testing-library/jest-dom/vitest"

import { cleanup, screen, waitFor, within } from "@testing-library/react"
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest"

import { i18n } from "@/i18n"
import type { ProjectVariableDefinition } from "@/lib/types"
import { ProjectsPage } from "@/modules/projects/projects-page"
import { api, resetApi } from "@/test/api-mock"
import { installDomStubs } from "@/test/dom"
import { profileView, project } from "@/test/fixtures"
import { renderWithApp } from "@/test/render"
import { resetToasts, toast } from "@/test/toast"

vi.mock("@/lib/api", async () => (await import("@/test/api-mock")).apiModule)
vi.mock("sonner", async () => (await import("@/test/toast")).sonnerModule)

const DEFINITIONS: ProjectVariableDefinition[] = [
  {
    key: "port",
    label: "Port",
    valueType: { type: "integer" },
    default: { type: "integer", value: 8080 },
    validation: { min: 1, max: 65535 },
  },
  { key: "token", label: "Token", valueType: { type: "secretRef" }, required: true },
  { key: "debug", label: "Debug", valueType: { type: "boolean" } },
  {
    key: "stage",
    label: "Stage",
    valueType: { type: "string" },
    validation: { choices: ["dev", "prod"] },
  },
]

const shop = project("SHOP", {
  name: "Online Shop",
  // Stored by the backend: an own value, kept as it is.
  variables: { token: { type: "secretRef", value: "shop-token" } },
})

beforeAll(installDomStubs)
beforeEach(() => {
  resetApi()
  resetToasts()
})
afterEach(cleanup)

async function openShop(definitions: ProjectVariableDefinition[] = DEFINITIONS) {
  api.getProfile.mockResolvedValue(profileView({ projects: [shop] }))
  api.checkResources.mockResolvedValue([])
  api.listProjectVariables.mockResolvedValue(definitions)
  api.listCredentials.mockResolvedValue([
    { id: "shop-token", updatedAt: 0 },
    { id: "other-token", updatedAt: 0 },
  ])
  api.updateProject.mockResolvedValue(shop)
  const rendered = renderWithApp(<ProjectsPage />)
  await rendered.user.click(await screen.findByRole("button", { name: "Edit SHOP" }))
  const form = await screen.findByRole("dialog", { name: "Edit SHOP" })
  await within(form).findByRole("listitem", { name: "Project variable Port" })
  return { ...rendered, form }
}

const item = (form: HTMLElement, label: string) =>
  within(form).getByRole("listitem", { name: `Project variable ${label}` })

describe("Project variables in the project form", () => {
  it("shows each variable's state and effective value; a secret by its credential's name", async () => {
    const { form } = await openShop()
    expect(within(item(form, "Port")).getByText("Inherited")).toBeInTheDocument()
    expect(within(item(form, "Port")).getByRole("status")).toHaveTextContent(
      "Effective value: 8080 (the default)",
    )
    expect(within(item(form, "Token")).getByText("Overridden")).toBeInTheDocument()
    expect(within(item(form, "Token")).getByRole("status")).toHaveTextContent(
      "Effective value: credential shop-token",
    )
    expect(within(item(form, "Debug")).getByText("No value")).toBeInTheDocument()
    expect(within(item(form, "Debug")).getByRole("status")).toHaveTextContent(
      "Effective value: none",
    )
    expect(
      within(item(form, "Token")).getByRole("switch", { name: "Own value for Token" }),
    ).toBeChecked()
    expect(
      within(item(form, "Port")).getByRole("switch", { name: "Own value for Port" }),
    ).not.toBeChecked()
  })

  it("says what is wrong with a value and keeps the project from being saved", async () => {
    const { form, user } = await openShop()
    const port = item(form, "Port")
    await user.click(within(port).getByRole("switch", { name: "Own value for Port" }))
    const value = within(port).getByRole("textbox", { name: "Value of Port for this project" })
    expect(value).toHaveValue("8080")
    await user.clear(value)
    await user.type(value, "70000")
    expect(within(port).getByText("Invalid")).toBeInTheDocument()
    expect(within(port).getByText("The number is out of range.")).toBeVisible()
    expect(value).toHaveAttribute("aria-invalid", "true")
    expect(within(form).getByRole("button", { name: "Save" })).toBeDisabled()
    await user.clear(value)
    await user.type(value, "abc")
    expect(within(port).getByText("This is not a value of the variable's type.")).toBeVisible()
    await user.clear(value)
    await user.type(value, "3000")
    expect(within(form).getByRole("button", { name: "Save" })).toBeEnabled()
  })

  it("shows the core's verdict on a value as saved, until the form changes it", async () => {
    api.projectVariableValues.mockResolvedValue([
      {
        key: "port",
        state: "inherited",
        effective: { type: "integer", value: 8080 },
        source: "default",
      },
      // The core finds the stored secret invalid (the form would not).
      { key: "token", state: "invalid", effective: null, source: "override", issue: "wrongType" },
      { key: "debug", state: "missing", effective: null, source: null },
      { key: "stage", state: "missing", effective: null, source: null },
    ])
    const { form } = await openShop()
    await waitFor(() => {
      expect(within(item(form, "Token")).getByText("Invalid")).toBeInTheDocument()
    })
    expect(api.projectVariableValues).toHaveBeenCalledWith("profile-1", shop.id)
    // An unchanged stored value never blocks the project's save.
    expect(within(form).getByRole("button", { name: "Save" })).toBeEnabled()
  })

  it("refuses numbers a value cannot carry, and only previews a pattern", async () => {
    const { form, user } = await openShop([
      ...DEFINITIONS,
      {
        key: "suffix",
        label: "Suffix",
        valueType: { type: "string" },
        validation: { pattern: "^-[a-z]+$" },
      },
    ])
    const port = item(form, "Port")
    await user.click(within(port).getByRole("switch", { name: "Own value for Port" }))
    const value = within(port).getByRole("textbox", { name: "Value of Port for this project" })
    await user.clear(value)
    await user.type(value, "9007199254740993")
    expect(within(port).getByText("The number is out of range.")).toBeVisible()
    await user.clear(value)
    await user.type(value, "3000")
    const suffix = await within(form).findByRole("listitem", { name: "Project variable Suffix" })
    await user.click(within(suffix).getByRole("switch", { name: "Own value for Suffix" }))
    await user.type(
      within(suffix).getByRole("textbox", { name: "Value of Suffix for this project" }),
      "PROD",
    )
    expect(
      within(suffix).getByText(
        "Preview: this does not seem to match the pattern; it is checked when you save.",
      ),
    ).toBeVisible()
    // A preview never blocks: the core decides when the value is written.
    expect(within(form).getByRole("button", { name: "Save" })).toBeEnabled()
  })

  it("writes only what changed when the project is saved: values, removals, choices", async () => {
    const { form, user } = await openShop()
    // A required secret without its own value has none: it says so.
    await user.click(
      within(item(form, "Token")).getByRole("switch", { name: "Own value for Token" }),
    )
    expect(within(item(form, "Token")).getByRole("status")).toHaveTextContent(
      "none — required: a run that uses it stops",
    )
    await user.click(
      within(item(form, "Debug")).getByRole("switch", { name: "Own value for Debug" }),
    )
    await user.click(within(item(form, "Debug")).getByRole("combobox", { name: /Value of Debug/ }))
    await user.click(await screen.findByRole("option", { name: "Yes" }))
    await user.click(
      within(item(form, "Stage")).getByRole("switch", { name: "Own value for Stage" }),
    )
    await user.click(within(item(form, "Stage")).getByRole("combobox", { name: /Value of Stage/ }))
    await user.click(await screen.findByRole("option", { name: "prod" }))
    await user.click(within(form).getByRole("button", { name: "Save" }))
    await waitFor(() => {
      expect(api.setProjectVariableValue).toHaveBeenCalledTimes(3)
    })
    expect(api.setProjectVariableValue.mock.calls).toEqual([
      ["profile-1", shop.id, "token", null],
      ["profile-1", shop.id, "debug", { type: "boolean", value: true }],
      ["profile-1", shop.id, "stage", { type: "string", value: "prod" }],
    ])
    // The project itself is saved without its values (the backend keeps them).
    expect(api.updateProject.mock.calls[0]?.[2]).not.toHaveProperty("variables")
    expect(toast.success).toHaveBeenCalledWith("Project saved")
  })

  it("says which values were not written, after the project was saved", async () => {
    api.setProjectVariableValue.mockRejectedValue({
      code: "projectVariables.invalidValue",
      message: "the value of `port` is not valid (outOfRange)",
      params: { key: "port", reason: "outOfRange" },
    })
    const { form, user } = await openShop()
    await user.click(within(item(form, "Port")).getByRole("switch", { name: "Own value for Port" }))
    await user.click(within(form).getByRole("button", { name: "Save" }))
    await waitFor(() => {
      expect(toast.error).toHaveBeenCalledWith(
        "The project was saved, but some variable values were not",
        {
          description: expect.stringContaining("Port: The value of `port` is not valid") as unknown,
        },
      )
    })
  })

  it("leads to Projects › Variables when none are defined", async () => {
    api.getProfile.mockResolvedValue(profileView({ projects: [shop] }))
    api.checkResources.mockResolvedValue([])
    api.listProjectVariables.mockResolvedValue([])
    const { user } = renderWithApp(<ProjectsPage />)
    await user.click(await screen.findByRole("button", { name: "Edit SHOP" }))
    const form = await screen.findByRole("dialog", { name: "Edit SHOP" })
    expect(await within(form).findByText("No project variables are defined.")).toBeInTheDocument()
    await user.click(
      within(form).getByRole("button", { name: "Define them in Projects › Variables." }),
    )
    await waitFor(() => {
      expect(screen.queryByRole("dialog", { name: "Edit SHOP" })).toBeNull()
    })
  })
})

describe("Project variables in the project form, in Polish", () => {
  afterEach(async () => {
    await i18n.changeLanguage("en")
  })

  it("shows the states in Polish", async () => {
    await i18n.changeLanguage("pl")
    api.getProfile.mockResolvedValue(profileView({ projects: [shop] }))
    api.checkResources.mockResolvedValue([])
    api.listProjectVariables.mockResolvedValue(DEFINITIONS)
    api.listCredentials.mockResolvedValue([])
    const { user } = renderWithApp(<ProjectsPage />)
    await user.click(await screen.findByRole("button", { name: "Edytuj SHOP" }))
    const form = await screen.findByRole("dialog")
    const port = await within(form).findByRole("listitem", { name: "Zmienna projektu Port" })
    expect(within(port).getByText("Dziedziczona")).toBeInTheDocument()
    expect(within(port).getByRole("switch", { name: "Własna wartość: Port" })).toBeInTheDocument()
    expect(within(port).getByRole("status")).toHaveTextContent(
      "Wartość obowiązująca: 8080 (domyślna)",
    )
  })
})
