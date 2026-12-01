// @vitest-environment jsdom
// The owner's acceptance scenario for the Projects page, through the UI
// only: PLG, FRG and Shared with six repositories (the same keys in
// several projects), remote URLs typed by hand, IDEs, commands, reorder
// and the active project. The backend is a small fake that keeps what the
// commands save, so every assertion is on what the page sends.
import "@testing-library/jest-dom/vitest"

import { cleanup, screen, waitFor, within } from "@testing-library/react"
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest"

import type { ProjectInput } from "@/lib/api"
import { i18n } from "@/i18n"
import type {
  ModuleInfo,
  Project,
  ProjectVariableDefinition,
  ResourceCheck,
  VariableValue,
} from "@/lib/types"
import { ProjectsPage } from "@/modules/projects/projects-page"
import { api, resetApi } from "@/test/api-mock"
import { installDomStubs } from "@/test/dom"
import { profileView, project } from "@/test/fixtures"
import { type AppRender, renderWithApp } from "@/test/render"
import { resetToasts, toast } from "@/test/toast"

const dialog = vi.hoisted(() => ({ open: vi.fn() }))
vi.mock("@/lib/api", async () => (await import("@/test/api-mock")).apiModule)
vi.mock("sonner", async () => (await import("@/test/toast")).sonnerModule)
vi.mock("@tauri-apps/plugin-dialog", () => ({ open: dialog.open }))

/** A folder with a space and non-ASCII letters. */
const PLG_CMS = "/Users/owner/Projekty źródła/PLG CMS"

const TERMINAL = { id: "terminal", supported: true, configValues: {} } as unknown as ModuleInfo

/**
 * The fake backend: projects and this computer's bindings as saved, and
 * (when given) the project variables' definitions and each project's own
 * values, kept like the backend keeps them (a project save never touches
 * them).
 */
function fakeBackend({
  projects = [] as Project[],
  variables,
}: { projects?: Project[]; variables?: ProjectVariableDefinition[] } = {}) {
  let definitions = variables ? [...variables] : []
  const bindings = new Map<string, string>()
  let active: string | null = null
  const build = (id: string, input: ProjectInput): Project => ({
    id,
    key: input.key,
    name: input.name,
    resources: input.resources,
    ...(input.defaultIde ? { defaultIde: input.defaultIde } : {}),
    repositories: (input.repositories ?? []).map((r) => ({
      id: r.id ?? crypto.randomUUID(),
      key: r.key,
      name: r.name,
      resource: r.resource ?? `${input.key.toLowerCase()}.${r.key}`,
      ...(r.remoteUrl
        ? { remotes: [{ name: "origin", primary: true, remoteUrl: r.remoteUrl }] }
        : {}),
      ...(r.ide ? { ide: r.ide } : {}),
      ...(r.workingDirectory ? { workingDirectory: r.workingDirectory } : {}),
      ...(r.commands ? { commands: r.commands } : {}),
    })),
  })
  api.getProfile.mockImplementation(() =>
    Promise.resolve(profileView({ projects: [...projects] }, { activeProjectId: active })),
  )
  api.checkResources.mockImplementation(() =>
    Promise.resolve(
      [...bindings].map(([key, value]): ResourceCheck => ({
        key,
        kind: "directory",
        value,
        status: "ok",
        usedBy: [],
      })),
    ),
  )
  api.createProject.mockImplementation((_profile, input) => {
    const created = build(`p-${input.key.toLowerCase()}`, input)
    projects.push(created)
    return Promise.resolve(created)
  })
  api.updateProject.mockImplementation((_profile, id, input) => {
    const index = projects.findIndex((p) => p.id === id)
    const before = projects[index]
    // Repositories left out are kept as stored; variables always are.
    const updated: Project = {
      ...build(id, input),
      ...(input.repositories ? {} : { repositories: before?.repositories ?? [] }),
      ...(before?.variables ? { variables: before.variables } : {}),
    }
    projects[index] = updated
    return Promise.resolve(updated)
  })
  api.setResourceBinding.mockImplementation((key, _kind, value) => {
    bindings.set(key, value)
    return Promise.resolve(null as never)
  })
  api.moveProject.mockImplementation((_profile, id, to) => {
    const from = projects.findIndex((p) => p.id === id)
    const [moved] = projects.splice(from, 1)
    if (moved) projects.splice(to, 0, moved)
    return Promise.resolve(null)
  })
  api.selectProject.mockImplementation((_profile, id) => {
    active = id
    return Promise.resolve(null)
  })
  api.detectIdes.mockResolvedValue({ phpstorm: "/Applications/PhpStorm.app", vscode: null })
  api.listProjectVariables.mockImplementation(() => Promise.resolve([...definitions]))
  api.listCredentials.mockResolvedValue([])
  api.saveProjectVariables.mockImplementation((next) => {
    // A definition left out is deleted with every project's value of it.
    const keys = new Set(next.map((d) => d.key))
    for (const p of projects) {
      if (!p.variables) continue
      p.variables = Object.fromEntries(Object.entries(p.variables).filter(([k]) => keys.has(k)))
    }
    definitions = [...next]
    return Promise.resolve(next)
  })
  api.setProjectVariableValue.mockImplementation((_profile, projectId, key, value) => {
    const p = projects.find((candidate) => candidate.id === projectId)
    if (!p) return Promise.reject(new Error("the project is not in this profile"))
    const own: Record<string, VariableValue> = { ...(p.variables ?? {}) }
    if (value === null) Reflect.deleteProperty(own, key)
    else own[key] = value
    p.variables = own
    return Promise.resolve({
      key,
      state: value === null ? "inherited" : "overridden",
      effective: value,
      source: value === null ? "default" : "override",
    })
  })
  return { projects, bindings, definitions: () => definitions }
}

beforeAll(installDomStubs)
beforeEach(() => {
  resetApi()
  resetToasts()
  dialog.open.mockReset()
})
afterEach(cleanup)

function row(form: HTMLElement, name: string): HTMLElement {
  return within(form).getByRole("listitem", { name: `Repository ${name}` })
}

interface RepositorySpec {
  folder: string
  key: string
  name: string
  remote: string
  ide?: "PhpStorm" | "VS Code"
}

async function addRepository(user: AppRender["user"], form: HTMLElement, spec: RepositorySpec) {
  dialog.open.mockResolvedValueOnce(spec.folder)
  await user.click(within(form).getByRole("button", { name: "Add repository…" }))
  const added = within(form)
    .getAllByRole("listitem", { name: /^Repository / })
    .at(-1)
  if (!added) throw new Error("no repository was added")
  const name = within(added).getByRole("textbox", { name: "Repository name" })
  await user.clear(name)
  await user.type(name, spec.name)
  const key = within(added).getByRole("textbox", { name: "Repository key" })
  await user.clear(key)
  await user.type(key, spec.key)
  if (spec.remote) {
    await user.type(within(added).getByRole("textbox", { name: "Remote URL" }), spec.remote)
  }
  if (spec.ide) {
    await user.click(within(added).getByRole("combobox", { name: "IDE" }))
    await user.click(await screen.findByRole("option", { name: spec.ide }))
  }
}

async function createProject(
  user: AppRender["user"],
  titlebarAction: AppRender["titlebarAction"],
  key: string,
  name: string,
  repositories: RepositorySpec[],
) {
  await titlebarAction("projects.new")
  const form = await screen.findByRole("dialog", { name: "New project" })
  await user.type(within(form).getByLabelText("Key"), key)
  if (name) await user.type(within(form).getByLabelText("Name"), name)
  for (const spec of repositories) await addRepository(user, form, spec)
  return form
}

async function save(user: AppRender["user"], form: HTMLElement) {
  await user.click(within(form).getByRole("button", { name: "Save" }))
  await waitFor(() => {
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument()
  })
}

// Many fields typed through the UI: slow under a full parallel run.
describe("Projects acceptance: PLG, FRG and Shared", { timeout: 60_000 }, () => {
  it("configures three projects with six repositories through the page", async () => {
    const backend = fakeBackend()
    const { user, titlebarAction } = renderWithApp(<ProjectsPage />, { modules: [TERMINAL] })
    expect(await screen.findByText("No projects in this profile")).toBeInTheDocument()

    let form = await createProject(user, titlebarAction, "PLG", "Polska", [
      { folder: PLG_CMS, key: "cms", name: "CMS", remote: "git@gitlab.example.com:plg/cms.git" },
      {
        folder: "/src/plg/scripts",
        key: "scripts",
        name: "SCRIPTS",
        remote: "https://gitlab.example.com/plg/scripts.git",
      },
      {
        folder: "/src/plg/www",
        key: "www",
        name: "WWW",
        remote: "ssh://git@gitlab.example.com/plg/www.git",
        ide: "PhpStorm",
      },
    ])
    // Where PhpStorm is installed, for the repository that uses it.
    expect(within(row(form, "WWW")).getByRole("status")).toHaveTextContent(
      "Installed at /Applications/PhpStorm.app",
    )
    // A command of PLG's SCRIPTS, run in its working folder.
    const scripts = row(form, "SCRIPTS")
    await user.type(within(scripts).getByRole("textbox", { name: "Working folder" }), "bin")
    await user.click(within(scripts).getByRole("button", { name: "Add command" }))
    const command = within(scripts).getByRole("listitem", { name: "Command Command 1" })
    await user.type(within(command).getByRole("textbox", { name: "Command name" }), "Import")
    await user.type(within(command).getByRole("textbox", { name: "Program" }), "php")
    await user.type(
      within(command).getByRole("textbox", { name: "Arguments (one per line)" }),
      "import.php{Enter}--dry run",
    )
    // Reordered before saving: WWW first.
    await user.click(within(row(form, "WWW")).getByRole("button", { name: "More for WWW" }))
    await user.click(await screen.findByRole("menuitem", { name: "Move up" }))
    await user.click(within(row(form, "WWW")).getByRole("button", { name: "More for WWW" }))
    await user.click(await screen.findByRole("menuitem", { name: "Move up" }))
    await save(user, form)

    const plg = api.createProject.mock.calls[0]?.[1]
    expect(plg).toMatchObject({ key: "PLG", name: "Polska", resources: {} })
    expect(plg?.defaultIde).toBeUndefined()
    expect(plg?.repositories).toEqual([
      expect.objectContaining({
        key: "www",
        name: "WWW",
        remoteUrl: "ssh://git@gitlab.example.com/plg/www.git",
        ide: { kind: "phpstorm" },
      }),
      expect.objectContaining({
        key: "cms",
        name: "CMS",
        remoteUrl: "git@gitlab.example.com:plg/cms.git",
      }),
      expect.objectContaining({
        key: "scripts",
        name: "SCRIPTS",
        remoteUrl: "https://gitlab.example.com/plg/scripts.git",
        workingDirectory: "bin",
        commands: [
          {
            id: expect.stringMatching(/^[0-9a-f-]{36}$/) as unknown,
            name: "Import",
            program: "php",
            args: ["import.php", "--dry run"],
          },
        ],
      }),
    ])
    // Only the IDE that differs from the project's is saved.
    expect(plg?.repositories?.[1]).not.toHaveProperty("ide")
    expect(plg?.repositories?.[2]).not.toHaveProperty("ide")

    form = await createProject(user, titlebarAction, "FRG", "France", [
      {
        folder: "/src/frg/scripts",
        key: "scripts",
        name: "SCRIPTS",
        remote: "https://gitlab.example.com/frg/scripts.git",
      },
      {
        folder: "/src/frg/www",
        key: "www",
        name: "WWW",
        remote: "git@gitlab.example.com:frg/www.git",
        ide: "VS Code",
      },
    ])
    // VS Code is not installed here: the page says so and offers its program.
    expect(within(row(form, "WWW")).getByRole("status")).toHaveTextContent(
      "VS Code was not found on this computer. Choose its program below.",
    )
    await save(user, form)

    form = await createProject(user, titlebarAction, "Shared", "Shared", [
      {
        folder: "/src/shared/cms",
        key: "cms",
        name: "CMS",
        remote: "https://gitlab.example.com/shared/cms.git",
      },
    ])
    await save(user, form)

    const [, frg, shared] = api.createProject.mock.calls.map((call) => call[1])
    expect(frg?.repositories?.map((r) => [r.key, r.ide?.kind ?? "project"])).toEqual([
      ["scripts", "project"],
      ["www", "vscode"],
    ])
    expect(shared?.repositories?.map((r) => [r.key, r.remoteUrl])).toEqual([
      ["cms", "https://gitlab.example.com/shared/cms.git"],
    ])
    // Six folders, one per repository, set on this computer under their keys.
    expect(Object.fromEntries(backend.bindings)).toEqual({
      "plg.www": "/src/plg/www",
      "plg.cms": PLG_CMS,
      "plg.scripts": "/src/plg/scripts",
      "frg.scripts": "/src/frg/scripts",
      "frg.www": "/src/frg/www",
      "shared.cms": "/src/shared/cms",
    })

    // The list shows them in the cycle order; FRG becomes the active one.
    expect(await screen.findByText("Repositories: www, cms, scripts")).toBeInTheDocument()

    // The cycle order without dragging: Move up / Move down (`move_project`).
    const order = () =>
      screen
        .getAllByRole("button", { name: /^Edit / })
        .map((button) => button.getAttribute("aria-label")?.replace("Edit ", ""))
    expect(order()).toEqual(["PLG", "FRG", "Shared"])
    expect(screen.getByRole("button", { name: "Move PLG up" })).toBeDisabled()
    expect(screen.getByRole("button", { name: "Move Shared down" })).toBeDisabled()
    await user.click(screen.getByRole("button", { name: "Move FRG down" }))
    expect(api.moveProject).toHaveBeenLastCalledWith("profile-1", "p-frg", 2)
    await waitFor(() => {
      expect(order()).toEqual(["PLG", "Shared", "FRG"])
    })
    await user.click(screen.getByRole("button", { name: "Move Shared up" }))
    expect(api.moveProject).toHaveBeenLastCalledWith("profile-1", "p-shared", 0)
    await waitFor(() => {
      expect(order()).toEqual(["Shared", "PLG", "FRG"])
    })
    await user.click(screen.getByRole("button", { name: "Move Shared down" }))
    expect(api.moveProject).toHaveBeenLastCalledWith("profile-1", "p-shared", 1)
    await user.click(await screen.findByRole("button", { name: "Move FRG up" }))
    expect(api.moveProject).toHaveBeenLastCalledWith("profile-1", "p-frg", 1)
    // Back to PLG → FRG → Shared, the order Next cycles through.
    await waitFor(() => {
      expect(order()).toEqual(["PLG", "FRG", "Shared"])
    })
    expect(api.moveProject).toHaveBeenCalledTimes(4)
    await user.click(await screen.findByRole("radio", { name: "FRG" }))
    expect(api.selectProject).toHaveBeenCalledWith("profile-1", "p-frg")

    // Editing PLG again: the saved settings are shown, and the folders are found.
    await user.click(screen.getByRole("button", { name: "Edit PLG" }))
    form = await screen.findByRole("dialog", { name: "Edit PLG" })
    const cms = row(form, "CMS")
    expect(within(cms).getByText(PLG_CMS)).toBeInTheDocument()
    expect(within(cms).getByText("Found")).toBeInTheDocument()
    expect(within(cms).getByRole("textbox", { name: "Remote URL" })).toHaveValue(
      "git@gitlab.example.com:plg/cms.git",
    )
    expect(within(row(form, "WWW")).getByRole("combobox", { name: "IDE" })).toHaveTextContent(
      "PhpStorm",
    )
    // Saved unchanged, the repositories are not sent again.
    await user.click(within(form).getByRole("button", { name: "Save" }))
    await waitFor(() => {
      expect(api.updateProject).toHaveBeenCalledTimes(1)
    })
    expect(api.updateProject.mock.calls[0]?.[2]).toEqual({
      key: "PLG",
      name: "Polska",
      resources: {},
    })
  })

  it("runs a command as a Terminal session, with Allow and start for a program not allowed", async () => {
    fakeBackend()
    const { user, titlebarAction, context } = renderWithApp(<ProjectsPage />, {
      modules: [TERMINAL],
    })
    await screen.findByText("No projects in this profile")
    const form = await createProject(user, titlebarAction, "PLG", "Polska", [
      { folder: PLG_CMS, key: "cms", name: "CMS", remote: "" },
    ])
    const cms = row(form, "CMS")
    await user.type(within(cms).getByRole("textbox", { name: "Working folder" }), "app")
    await user.click(within(cms).getByRole("button", { name: "Add command" }))
    const command = within(cms).getByRole("listitem", { name: "Command Command 1" })
    await user.type(within(command).getByRole("textbox", { name: "Command name" }), "Tests")
    await user.type(within(command).getByRole("textbox", { name: "Program" }), "composer")
    await user.type(
      within(command).getByRole("textbox", { name: "Arguments (one per line)" }),
      "test",
    )
    await user.type(within(command).getByRole("textbox", { name: "Working folder" }), "tests")

    api.terminalStart.mockRejectedValueOnce({
      code: "agent.refused",
      message: "not allowed",
      params: { reason: "terminal.notAllowed" },
    })
    api.terminalResolveProgram.mockResolvedValue({
      path: "/usr/local/bin/composer",
      allowed: false,
    })
    api.setModuleConfig.mockResolvedValue([TERMINAL])
    await user.click(within(command).getByRole("button", { name: "Run Tests" }))
    expect(api.terminalStart).toHaveBeenCalledWith({
      program: "composer",
      args: ["test"],
      cwd: `${PLG_CMS}/app/tests`,
      title: "PLG · CMS · Tests",
      size: { cols: 80, rows: 24 },
    })
    expect(
      await within(command).findByText("/usr/local/bin/composer is not an allowed executable."),
    ).toBeInTheDocument()
    await user.click(within(command).getByRole("button", { name: "Allow and start" }))
    await waitFor(() => {
      expect(api.terminalStart).toHaveBeenCalledTimes(2)
    })
    expect(api.setModuleConfig).toHaveBeenCalledWith("terminal", {
      executableAllowList: { type: "text", value: "/usr/local/bin/composer" },
    })
    expect(context.setModules).toHaveBeenCalledWith([TERMINAL])
    expect(toast.success).toHaveBeenCalledWith("Tests started", {
      description: "It runs in Terminals.",
    })
  })

  it("disables Run while the repository's working folder is invalid, and keeps lines of spaces", async () => {
    fakeBackend()
    const { user, titlebarAction } = renderWithApp(<ProjectsPage />, { modules: [TERMINAL] })
    await screen.findByText("No projects in this profile")
    const form = await createProject(user, titlebarAction, "PLG", "", [
      { folder: "/src/plg/cms", key: "cms", name: "CMS", remote: "" },
    ])
    const cms = row(form, "CMS")
    await user.type(within(cms).getByRole("textbox", { name: "Working folder" }), "../up")
    await user.click(within(cms).getByRole("button", { name: "Add command" }))
    const command = within(cms).getByRole("listitem", { name: "Command Command 1" })
    await user.type(within(command).getByRole("textbox", { name: "Command name" }), "Echo")
    await user.type(within(command).getByRole("textbox", { name: "Program" }), "echo")
    await user.type(
      within(command).getByRole("textbox", { name: "Arguments (one per line)" }),
      "a{Enter}{Enter}  {Enter}b",
    )
    const run = within(command).getByRole("button", { name: "Run Echo" })
    expect(run).toBeDisabled()
    expect(run).toHaveAccessibleDescription("Correct the repository's working folder first.")
    await user.clear(
      within(cms).getAllByRole("textbox", { name: "Working folder" })[0] as HTMLElement,
    )
    expect(run).toBeEnabled()
    await user.click(run)
    // The empty line is no argument; the line of spaces is one.
    expect(api.terminalStart).toHaveBeenCalledWith(
      expect.objectContaining({ args: ["a", "  ", "b"], cwd: "/src/plg/cms" }),
    )
  })

  it("disables Run on Windows, where Terminal sessions are not available, and says why", async () => {
    fakeBackend()
    const { user, titlebarAction } = renderWithApp(<ProjectsPage />, {
      modules: [{ ...TERMINAL, supported: false }],
    })
    await screen.findByText("No projects in this profile")
    const form = await createProject(user, titlebarAction, "PLG", "", [
      { folder: "C:\\src\\plg\\cms", key: "cms", name: "CMS", remote: "" },
    ])
    const cms = row(form, "CMS")
    await user.click(within(cms).getByRole("button", { name: "Add command" }))
    const command = within(cms).getByRole("listitem", { name: "Command Command 1" })
    await user.type(within(command).getByRole("textbox", { name: "Command name" }), "Tests")
    await user.type(within(command).getByRole("textbox", { name: "Program" }), "composer")
    const run = within(command).getByRole("button", { name: "Run Tests" })
    expect(run).toBeDisabled()
    expect(run).toHaveAccessibleDescription(
      "Commands run as Terminal sessions, which are not available on Windows yet.",
    )
    expect(api.terminalStart).not.toHaveBeenCalled()
  })

  it("refuses remote URLs, working folders and IDE programs the core refuses, inline", async () => {
    fakeBackend()
    const { user, titlebarAction } = renderWithApp(<ProjectsPage />)
    await screen.findByText("No projects in this profile")
    const form = await createProject(user, titlebarAction, "PLG", "", [
      { folder: "/src/plg/www", key: "www", name: "WWW", remote: "", ide: "PhpStorm" },
    ])
    const www = row(form, "WWW")
    const save = within(form).getByRole("button", { name: "Save" })
    const url = within(www).getByRole("textbox", { name: "Remote URL" })
    const invalidUrl =
      "Enter an https://, http://, ssh:// or git:// URL, or user@host:path, without spaces, a password, a query or a fragment."
    for (const bad of [
      "gitlab.example.com/plg/www",
      "https://owner:secret@gitlab.example.com/plg/www.git",
      "https://gitlab.example.com/plg/www.git?token=1",
      "ftp://gitlab.example.com/plg/www.git",
    ]) {
      await user.clear(url)
      await user.type(url, bad)
      expect(within(www).getByText(invalidUrl)).toBeVisible()
      expect(url).toHaveAttribute("aria-invalid", "true")
      expect(save).toBeDisabled()
    }
    await user.clear(url)
    await user.type(url, "http://git.example.com/plg/www.git")
    expect(within(www).queryByText(invalidUrl)).toBeNull()
    expect(save).toBeEnabled()

    const folder = within(www).getByRole("textbox", { name: "Working folder" })
    await user.type(folder, "../other")
    expect(
      within(www).getByText("The working folder cannot leave the repository's folder (..)."),
    ).toBeVisible()
    await user.clear(folder)
    await user.type(folder, "/abs")
    expect(
      within(www).getByText("Enter a path inside the repository's folder, not a full path."),
    ).toBeVisible()
    expect(save).toBeDisabled()
    await user.clear(folder)

    const program = within(www).getByRole("textbox", { name: "Program" })
    await user.type(program, "phpstorm")
    expect(within(www).getByText("Enter the program's full path.")).toBeVisible()
    await user.clear(program)
    await user.type(program, "C:\\Tools\\phpstorm.cmd")
    expect(
      within(www).getByText("Batch files (.bat, .cmd) cannot be used: choose the program itself."),
    ).toBeVisible()
    expect(save).toBeDisabled()
    await user.clear(program)
    await user.type(program, "/opt/PhpStorm 2026/bin/phpstorm.sh")
    await user.type(
      within(www).getByRole("textbox", { name: "Arguments (one per line, before the folder)" }),
      "nosplash",
    )
    expect(save).toBeEnabled()
    await user.click(save)
    await waitFor(() => {
      expect(api.createProject).toHaveBeenCalled()
    })
    expect(api.createProject.mock.calls[0]?.[1].repositories?.[0]).toMatchObject({
      remoteUrl: "http://git.example.com/plg/www.git",
      ide: {
        kind: "phpstorm",
        executable: "/opt/PhpStorm 2026/bin/phpstorm.sh",
        args: ["nosplash"],
      },
    })
    expect(api.createProject.mock.calls[0]?.[1].repositories?.[0]).not.toHaveProperty(
      "workingDirectory",
    )
  })
})

describe("Repository folders and opening in the IDE", { timeout: 20_000 }, () => {
  const WWW = "33333333-3333-4333-8333-333333333333"
  const ids = ["11111111-1111-4111-8111-111111111111", "22222222-2222-4222-8222-222222222222"]
  const plg = project("PLG", {
    name: "Polska",
    defaultIde: { kind: "vscode" },
    repositories: [
      { id: ids[0] ?? "", key: "cms", name: "CMS", resource: "plg.cms" },
      { id: ids[1] ?? "", key: "scripts", name: "SCRIPTS", resource: "plg.scripts" },
      { id: WWW, key: "www", name: "WWW", resource: "plg.www", ide: { kind: "phpstorm" } },
      {
        id: "44444444-4444-4444-8444-444444444444",
        key: "docs",
        name: "DOCS",
        resource: "plg.docs",
      },
    ],
  })
  const checks: ResourceCheck[] = [
    { key: "plg.cms", kind: "directory", value: "/src/plg/cms", status: "ok", usedBy: [] },
    { key: "plg.scripts", kind: "directory", value: "/gone", status: "missing", usedBy: [] },
    { key: "plg.www", kind: null, value: null, status: "unbound", usedBy: [] },
    { key: "plg.docs", kind: "url", value: "https://docs", status: "ok", usedBy: [] },
  ]

  async function openPlg() {
    api.getProfile.mockResolvedValue(profileView({ projects: [plg] }))
    api.checkResources.mockResolvedValue(checks)
    api.detectIdes.mockResolvedValue({ phpstorm: null, vscode: "/usr/bin/code" })
    const rendered = renderWithApp(<ProjectsPage />, { modules: [TERMINAL] })
    await rendered.user.click(await screen.findByRole("button", { name: "Edit PLG" }))
    const form = await screen.findByRole("dialog", { name: "Edit PLG" })
    return { ...rendered, form }
  }

  it("says for each repository whether its folder is on this computer", async () => {
    const { form, user } = await openPlg()
    expect(within(row(form, "CMS")).getByText("Found")).toBeInTheDocument()
    expect(within(row(form, "SCRIPTS")).getByText("Folder not found")).toBeInTheDocument()
    expect(within(row(form, "WWW")).getByText("No folder on this computer")).toBeInTheDocument()
    expect(within(row(form, "DOCS")).getByText("Not a folder")).toBeInTheDocument()
    // A command needs the folder to be there.
    await user.click(within(row(form, "SCRIPTS")).getByRole("button", { name: "Add command" }))
    const command = within(row(form, "SCRIPTS")).getByRole("listitem", {
      name: "Command Command 1",
    })
    await user.type(within(command).getByRole("textbox", { name: "Command name" }), "Lint")
    await user.type(within(command).getByRole("textbox", { name: "Program" }), "make")
    expect(within(command).getByRole("button", { name: "Run Lint" })).toHaveAccessibleDescription(
      "The repository's folder is not on this computer.",
    )
  })

  it("opens a saved repository in its IDE, the project's default otherwise", async () => {
    api.openRepository.mockResolvedValue({ repositoryName: "WWW", ide: "phpstorm" })
    const { form, user } = await openPlg()
    // The project's default IDE is VS Code, found on this computer.
    expect(
      within(row(form, "CMS")).getByRole("button", { name: "Open CMS in VS Code" }),
    ).toBeEnabled()
    expect(within(row(form, "CMS")).getByRole("combobox", { name: "IDE" })).toHaveTextContent(
      "Project default (VS Code)",
    )
    expect(within(row(form, "WWW")).getByRole("status")).toHaveTextContent(
      "PhpStorm was not found on this computer. Choose its program below.",
    )
    await user.click(within(row(form, "WWW")).getByRole("button", { name: "Open WWW in PhpStorm" }))
    expect(api.openRepository).toHaveBeenCalledWith("profile-1", plg.id, WWW)
    await waitFor(() => {
      expect(toast.success).toHaveBeenCalledWith("WWW opened in PhpStorm")
    })

    // A repository added in the form opens once the project is saved.
    dialog.open.mockResolvedValue("/src/plg/api")
    await user.click(within(form).getByRole("button", { name: "Add repository…" }))
    const open = within(row(form, "api")).getByRole("button", { name: "Open api in VS Code" })
    expect(open).toBeDisabled()
    expect(open).toHaveAttribute("title", "Save the project first to open this repository.")
  })

  it("says why opening failed", async () => {
    api.openRepository.mockRejectedValue("PhpStorm is not installed on this computer")
    const { form, user } = await openPlg()
    await user.click(within(row(form, "WWW")).getByRole("button", { name: "Open WWW in PhpStorm" }))
    await waitFor(() => {
      expect(toast.error).toHaveBeenCalledWith("WWW was not opened", {
        description: "PhpStorm is not installed on this computer.",
      })
    })
  })

  it("keeps an IDE kind this version does not know, shown as the system default", async () => {
    const fleet = { kind: "fleet", args: ["--project"] }
    const newer = {
      ...plg,
      defaultIde: fleet,
      repositories: (plg.repositories ?? []).map((r) =>
        r.key === "www" ? { ...r, ide: fleet } : r,
      ),
    }
    api.getProfile.mockResolvedValue(profileView({ projects: [newer] }))
    api.checkResources.mockResolvedValue(checks)
    const { user } = renderWithApp(<ProjectsPage />, { modules: [TERMINAL] })
    await user.click(await screen.findByRole("button", { name: "Edit PLG" }))
    const form = await screen.findByRole("dialog", { name: "Edit PLG" })
    const www = row(form, "WWW")
    expect(within(www).getByRole("combobox", { name: "IDE" })).toHaveTextContent("System default")
    expect(within(www).getByRole("note")).toHaveTextContent(
      "Saved as “fleet”, which this version does not know",
    )
    expect(within(www).getByRole("button", { name: "Open WWW in System default" })).toBeEnabled()
    // Another edit saves the unknown settings back unchanged.
    await user.type(within(www).getByRole("textbox", { name: "Repository name" }), "!")
    await user.click(within(form).getByRole("button", { name: "Save" }))
    await waitFor(() => {
      expect(api.updateProject).toHaveBeenCalled()
    })
    const input = api.updateProject.mock.calls[0]?.[2]
    expect(input?.defaultIde).toEqual(fleet)
    expect(input?.repositories?.find((r) => r.key === "www")?.ide).toEqual(fleet)
  })

  it("resets an unknown IDE kind when any IDE is chosen, System default too", async () => {
    const newer = {
      ...plg,
      // Refused on save as it is (`invalidKind`): the user has to choose.
      defaultIde: { kind: "x".repeat(65) },
      repositories: (plg.repositories ?? []).map((r) =>
        r.key === "www" ? { ...r, ide: { kind: "fleet" } } : r,
      ),
    }
    api.getProfile.mockResolvedValue(profileView({ projects: [newer] }))
    api.checkResources.mockResolvedValue(checks)
    const { user } = renderWithApp(<ProjectsPage />, { modules: [TERMINAL] })
    await user.click(await screen.findByRole("button", { name: "Edit PLG" }))
    const form = await screen.findByRole("dialog", { name: "Edit PLG" })
    const save = within(form).getByRole("button", { name: "Save" })
    expect(
      within(form).getByText("This IDE setting cannot be saved as it is: choose an IDE."),
    ).toBeVisible()
    expect(save).toBeDisabled()
    const projectIde = within(form).getAllByRole("combobox", { name: "IDE" })[0] as HTMLElement
    expect(projectIde).toHaveTextContent("System default")
    await user.click(projectIde)
    await user.click(await screen.findByRole("option", { name: "PhpStorm" }))
    expect(save).toBeEnabled()

    const www = within(row(form, "WWW")).getByRole("combobox", { name: "IDE" })
    expect(www).toHaveTextContent("System default")
    await user.click(www)
    await user.click(await screen.findByRole("option", { name: "System default" }))
    expect(within(row(form, "WWW")).queryByRole("note")).toBeNull()
    await user.click(save)
    await waitFor(() => {
      expect(api.updateProject).toHaveBeenCalled()
    })
    const input = api.updateProject.mock.calls[0]?.[2]
    expect(input?.defaultIde).toEqual({ kind: "phpstorm" })
    expect(input?.repositories?.find((r) => r.key === "www")?.ide).toEqual({ kind: "system" })
  })

  it("saves the project's default IDE", async () => {
    const { form, user } = await openPlg()
    const ide = within(form).getAllByRole("combobox", { name: "IDE" })[0] as HTMLElement
    await user.click(ide)
    await user.click(await screen.findByRole("option", { name: "PhpStorm" }))
    await user.click(within(form).getByRole("button", { name: "Save" }))
    await waitFor(() => {
      expect(api.updateProject).toHaveBeenCalled()
    })
    expect(api.updateProject.mock.calls[0]?.[2]).toEqual({
      key: "PLG",
      name: "Polska",
      resources: {},
      defaultIde: { kind: "phpstorm" },
    })
  })
})

describe("Repository settings in Polish", () => {
  afterEach(async () => {
    await i18n.changeLanguage("en")
  })

  it("shows the new fields in Polish", async () => {
    await i18n.changeLanguage("pl")
    fakeBackend()
    const { user, titlebarAction } = renderWithApp(<ProjectsPage />, { modules: [TERMINAL] })
    await screen.findByText(/^Brak projektów/)
    await titlebarAction("projects.new")
    const form = await screen.findByRole("dialog")
    dialog.open.mockResolvedValueOnce("/src/www")
    await user.click(within(form).getByRole("button", { name: "Dodaj repozytorium…" }))
    expect(within(form).getByRole("textbox", { name: "Adres repozytorium zdalnego" })).toBeVisible()
    expect(within(form).getByRole("textbox", { name: "Folder roboczy" })).toBeVisible()
    expect(within(form).getByRole("button", { name: "Dodaj polecenie" })).toBeVisible()
    expect(within(form).getByText("Domyślne IDE")).toBeVisible()
  })
})

// --- Project variables: the owner's `command` per project -------------------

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
  description: "What starts this project",
  valueType: { type: "argv" },
  default: { type: "argv", value: ["bonprix", "status"] },
  required: true,
}
const SUFFIX: ProjectVariableDefinition = {
  key: "suffix",
  label: "Suffix",
  valueType: { type: "string" },
  default: { type: "string", value: "-dev" },
}

/** PLG, FRG and Shared as saved by 0.18.0: repositories and IDEs, no variables. */
function savedProjects(): Project[] {
  const repository = (projectKey: string, key: string) => ({
    id: `${projectKey}-${key}`,
    key,
    name: key.toUpperCase(),
    resource: `${projectKey}.${key}`,
  })
  return [
    project("PLG", {
      name: "Polska",
      defaultIde: { kind: "phpstorm" },
      repositories: [repository("plg", "cms"), repository("plg", "www")],
    }),
    project("FRG", { name: "France", repositories: [repository("frg", "www")] }),
    project("Shared", { name: "Shared", repositories: [repository("shared", "cms")] }),
  ]
}

async function editProject(user: AppRender["user"], key: string) {
  await user.click(await screen.findByRole("button", { name: `Edit ${key}` }))
  return screen.findByRole("dialog", { name: `Edit ${key}` })
}

function variable(form: HTMLElement, label: string): HTMLElement {
  return within(form).getByRole("listitem", { name: `Project variable ${label}` })
}

/** Turns the project's own value of `label` on and sets it to `items`, one per line. */
async function ownCommand(user: AppRender["user"], form: HTMLElement, items: string[]) {
  const item = variable(form, "Command")
  await user.click(within(item).getByRole("switch", { name: "Own value for Command" }))
  const value = within(item).getByRole("textbox", { name: "Value of Command for this project" })
  await user.clear(value)
  await user.type(value, items.join("{Enter}"))
}

async function saveForm(user: AppRender["user"], form: HTMLElement) {
  await user.click(within(form).getByRole("button", { name: "Save" }))
  await waitFor(() => {
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument()
  })
}

const argv = (...value: string[]): VariableValue => ({ type: "argv", value })

describe(
  "Project variables acceptance: the command of PLG, FRG and Shared",
  { timeout: 60_000 },
  () => {
    it("overrides per project, inherits, follows the default, restores it and keeps an explicit empty value", async () => {
      const backend = fakeBackend({
        projects: savedProjects(),
        variables: [ENVIRONMENT, COMMAND, SUFFIX],
      })
      const { user } = renderWithApp(<ProjectsPage />, { modules: [TERMINAL] })

      // Projects › Variables lists the definitions, the built-in one too.
      const section = await screen.findByRole("region", { name: "Variables" })
      const list = await within(section).findByRole("list", { name: "Project variables" })
      expect(within(list).getByText("{{ projects.current.command }}")).toBeInTheDocument()
      expect(within(list).getByText("Default: bonprix status")).toBeInTheDocument()
      expect(within(list).getByText("Built in")).toBeInTheDocument()

      // (1) FRG: bonprix start --frg, its own value.
      let form = await editProject(user, "FRG")
      expect(within(variable(form, "Command")).getByText("Inherited")).toBeInTheDocument()
      await ownCommand(user, form, ["bonprix", "start", "--frg"])
      expect(within(variable(form, "Command")).getByText("Overridden")).toBeInTheDocument()
      expect(within(variable(form, "Command")).getByRole("status")).toHaveTextContent(
        "Effective value: bonprix start --frg",
      )
      await saveForm(user, form)
      expect(api.setProjectVariableValue).toHaveBeenLastCalledWith(
        "profile-1",
        "p-frg",
        "command",
        argv("bonprix", "start", "--frg"),
      )
      // (12) The project's other data is not sent again, so it is kept.
      expect(api.updateProject).toHaveBeenLastCalledWith("profile-1", "p-frg", {
        key: "FRG",
        name: "France",
        resources: {},
      })

      // (2) PLG: bonprix start --plg.
      form = await editProject(user, "PLG")
      await ownCommand(user, form, ["bonprix", "start", "--plg"])
      await saveForm(user, form)
      expect(api.setProjectVariableValue).toHaveBeenLastCalledWith(
        "profile-1",
        "p-plg",
        "command",
        argv("bonprix", "start", "--plg"),
      )
      // (12) PLG's repositories and default IDE are still there.
      const plg = backend.projects.find((p) => p.key === "PLG")
      expect(plg?.repositories?.map((r) => r.key)).toEqual(["cms", "www"])
      expect(plg?.defaultIde).toEqual({ kind: "phpstorm" })
      expect(await screen.findByText("Repositories: cms, www")).toBeInTheDocument()

      // (3) Shared inherits bonprix status; (6) an explicit empty suffix.
      form = await editProject(user, "Shared")
      expect(within(variable(form, "Command")).getByText("Inherited")).toBeInTheDocument()
      expect(within(variable(form, "Command")).getByRole("status")).toHaveTextContent(
        "Effective value: bonprix status (the default)",
      )
      const suffix = variable(form, "Suffix")
      await user.click(within(suffix).getByRole("switch", { name: "Own value for Suffix" }))
      const suffixValue = within(suffix).getByRole("textbox", {
        name: "Value of Suffix for this project",
      })
      expect(suffixValue).toHaveValue("-dev")
      await user.clear(suffixValue)
      expect(within(suffix).getByRole("status")).toHaveTextContent(
        "Effective value: empty text (this project's own value)",
      )
      await saveForm(user, form)
      expect(api.setProjectVariableValue).toHaveBeenCalledWith("profile-1", "p-shared", "suffix", {
        type: "string",
        value: "",
      })
      expect(
        api.setProjectVariableValue.mock.calls.filter(
          ([, id, key]) => id === "p-shared" && key === "command",
        ),
      ).toEqual([])

      // (4) A new default reaches Shared only.
      await user.click(within(list).getByRole("button", { name: "Edit Command" }))
      const definitionForm = await screen.findByRole("dialog", { name: "Edit Command" })
      const fallback = within(definitionForm).getByRole("textbox", { name: "Default" })
      await user.clear(fallback)
      await user.type(fallback, "bonprix{Enter}status{Enter}--all")
      await user.click(within(definitionForm).getByRole("button", { name: "Save" }))
      await waitFor(() => {
        expect(api.saveProjectVariables).toHaveBeenCalled()
      })
      expect(
        api.saveProjectVariables.mock.calls.at(-1)?.[0].find((d) => d.key === "command"),
      ).toMatchObject({ default: argv("bonprix", "status", "--all"), required: true })
      await waitFor(() => {
        expect(screen.queryByRole("dialog")).not.toBeInTheDocument()
      })
      form = await editProject(user, "Shared")
      expect(within(variable(form, "Command")).getByRole("status")).toHaveTextContent(
        "Effective value: bonprix status --all (the default)",
      )
      // (6) The empty suffix is still Shared's own value.
      expect(within(variable(form, "Suffix")).getByText("Overridden")).toBeInTheDocument()
      expect(within(variable(form, "Suffix")).getByRole("status")).toHaveTextContent(
        "empty text (this project's own value)",
      )
      await user.click(within(form).getByRole("button", { name: "Cancel" }))
      form = await editProject(user, "FRG")
      expect(within(variable(form, "Command")).getByRole("status")).toHaveTextContent(
        "Effective value: bonprix start --frg",
      )

      // (5) Removing FRG's own value restores the default.
      await user.click(
        within(variable(form, "Command")).getByRole("switch", { name: "Own value for Command" }),
      )
      expect(within(variable(form, "Command")).getByText("Inherited")).toBeInTheDocument()
      await saveForm(user, form)
      expect(api.setProjectVariableValue).toHaveBeenLastCalledWith(
        "profile-1",
        "p-frg",
        "command",
        null,
      )
      form = await editProject(user, "FRG")
      expect(within(variable(form, "Command")).getByRole("status")).toHaveTextContent(
        "Effective value: bonprix status --all (the default)",
      )
      expect(backend.projects.find((p) => p.key === "FRG")?.variables).toEqual({})
      expect(backend.projects.find((p) => p.key === "PLG")?.variables).toEqual({
        command: argv("bonprix", "start", "--plg"),
      })
    })
  },
)
