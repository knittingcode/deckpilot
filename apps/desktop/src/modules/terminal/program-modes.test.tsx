// @vitest-environment jsdom
// Run in terminal's three Program modes (docs/terminal.md, "Program
// modes"): the model on its own, then the action editor end to end with a
// mocked agent: choosing /usr/bin/bash as a System program, its arguments,
// the preview, saving and reopening, switching modes, actions saved before,
// the consent to allow a program, and what the preview never shows.
import "@testing-library/jest-dom/vitest"

import { cleanup, screen, waitFor, within } from "@testing-library/react"
import { useState } from "react"
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest"

import { ActionEditor } from "@/components/action-editor"
import { DialogProvider } from "@/components/dialogs"
import type { ActionEdit, ActionEditValues } from "@/components/gesture-editor/action-edit"
import { GestureActionEditor } from "@/components/gesture-editor/gesture-action-editor"
import type {
  ActionInstance,
  ActionType,
  ControlBinding,
  DeviceLayout,
  MachineResourceBinding,
  ModuleInfo,
  Project,
  TerminalProgram,
} from "@/lib/types"
import { api, resetApi } from "@/test/api-mock"
import { installDomStubs } from "@/test/dom"
import { agentConnection, profileView } from "@/test/fixtures"
import { renderWithApp } from "@/test/render"
import { type FakeVariable, fakeVariableAgent } from "@/test/variables"

import { withAllowed } from "./model"
import {
  discoverExecutables,
  displayPath,
  hasHiddenCharacters,
  emptyOf,
  previewItems,
  programMode,
  resolveResource,
  samePath,
  switchMode,
} from "./program-modes"

vi.mock("@/lib/api", async () => (await import("@/test/api-mock")).apiModule)
vi.mock("sonner", async () => (await import("@/test/toast")).sonnerModule)
const dialog = vi.hoisted(() => ({ open: vi.fn() }))
vi.mock("@tauri-apps/plugin-dialog", () => ({ open: dialog.open }))

beforeAll(installDomStubs)

const SECRET = "hunter2-deploy"

describe("program modes, the model", () => {
  it("tells the mode by the saved value's type, never by its text", () => {
    expect(programMode({ type: "text", value: "/usr/bin/bash" })).toBe("system")
    expect(programMode({ type: "template", value: "{{ projects.current.shell }}" })).toBe("system")
    expect(programMode({ type: "resource", value: { type: "projectRole", role: "shell" } })).toBe(
      "projectResource",
    )
    expect(programMode({ type: "resource", value: { type: "fixed", key: "tools.bash" } })).toBe(
      "fixedResource",
    )
    // A key that looks like a name is still a key; a path is still text.
    expect(programMode({ type: "resource", value: { type: "fixed", key: "bash" } })).toBe(
      "fixedResource",
    )
    expect(programMode({ type: "reference", value: "shared.tools.shell" })).toBeNull()
  })

  it("switches without converting one mode's value into another's", () => {
    const fixed = { type: "resource", value: { type: "fixed", key: "tools.bash" } } as const
    expect(switchMode("system", { fixedResource: fixed })).toEqual(emptyOf("system"))
    expect(switchMode("projectResource", { fixedResource: fixed })).toEqual({
      type: "resource",
      value: { type: "projectRole", role: "" },
    })
    expect(switchMode("fixedResource", { fixedResource: fixed })).toBe(fixed)
  })

  it("discovers the allowed executables: files, links, duplicates, missing and denied", async () => {
    const answers: Record<string, TerminalProgram> = {
      "/usr/bin/bash": { path: "/usr/bin/bash", allowed: true },
      "/bin/bash": { path: "/usr/bin/bash", allowed: true },
      "/usr/local/bin/python3": {
        path: "/usr/local/Cellar/python/3.13/bin/python3.13",
        allowed: true,
      },
      "/usr/bin/sudo": { path: "/usr/bin/sudo", allowed: false, denied: "never as another user" },
    }
    const resolve = vi.fn((program: string) =>
      answers[program]
        ? Promise.resolve(answers[program])
        : Promise.reject(new Error("terminal.programNotFound")),
    )
    const found = await discoverExecutables(
      [
        "/usr/bin/bash",
        " /bin/bash ",
        "/usr/local/bin/python3",
        "/opt/gone/node",
        "/usr/bin/sudo",
        "/usr/bin/bash",
        "",
        // Not absolute: the agent's list ignores it, so it is not offered.
        "python3",
      ],
      resolve,
    )
    // Only the listed entries were looked at, each once.
    expect(resolve.mock.calls.map(([program]) => program)).toEqual([
      "/usr/bin/bash",
      "/bin/bash",
      "/usr/local/bin/python3",
      "/opt/gone/node",
      "/usr/bin/sudo",
    ])
    expect(found).toEqual([
      {
        entry: "/usr/bin/bash",
        name: "bash",
        path: "/usr/bin/bash",
        status: "available",
        link: false,
      },
      {
        entry: "/bin/bash",
        name: "bash",
        path: "/usr/bin/bash",
        status: "available",
        link: true,
        duplicateOf: "/usr/bin/bash",
      },
      {
        entry: "/usr/local/bin/python3",
        name: "python3",
        path: "/usr/local/Cellar/python/3.13/bin/python3.13",
        status: "available",
        link: true,
      },
      { entry: "/opt/gone/node", name: "node", status: "unavailable", link: false },
      {
        entry: "/usr/bin/sudo",
        name: "sudo",
        path: "/usr/bin/sudo",
        status: "denied",
        denied: "never as another user",
        link: false,
      },
    ])
  })

  it("compares Windows paths as Windows does: verbatim prefix, case and slashes", async () => {
    expect(displayPath("\\\\?\\C:\\Windows\\System32\\cmd.exe")).toBe(
      "C:\\Windows\\System32\\cmd.exe",
    )
    expect(displayPath("\\\\?\\UNC\\srv\\tools\\git.exe")).toBe("\\\\srv\\tools\\git.exe")
    expect(displayPath("/usr/bin/bash")).toBe("/usr/bin/bash")
    expect(samePath("c:/windows/system32/CMD.EXE", "\\\\?\\C:\\Windows\\System32\\cmd.exe")).toBe(
      true,
    )
    // Elsewhere case counts.
    expect(samePath("/usr/bin/Bash", "/usr/bin/bash")).toBe(false)
    const cmd = "\\\\?\\C:\\Windows\\System32\\cmd.exe"
    const found = await discoverExecutables(
      ["C:\\Windows\\System32\\cmd.exe", "c:\\windows\\system32\\CMD.EXE"],
      () => Promise.resolve({ path: cmd, allowed: true }),
    )
    expect(found).toEqual([
      {
        entry: "C:\\Windows\\System32\\cmd.exe",
        name: "cmd.exe",
        path: "C:\\Windows\\System32\\cmd.exe",
        status: "available",
        link: false,
      },
      {
        entry: "c:\\windows\\system32\\CMD.EXE",
        name: "CMD.EXE",
        path: "C:\\Windows\\System32\\cmd.exe",
        status: "available",
        link: false,
        duplicateOf: "C:\\Windows\\System32\\cmd.exe",
      },
    ])
  })

  it("never allows a path that holds hidden characters", () => {
    expect(hasHiddenCharacters("/usr/bin/bash")).toBe(false)
    expect(hasHiddenCharacters("/srv/my projects/bin/tool")).toBe(false)
    for (const path of ["/tmp/d\n/usr/bin/zsh", "/tmp/\u202ehsab", "/usr/bin/ba\u200bsh"]) {
      expect(hasHiddenCharacters(path)).toBe(true)
      expect(() => withAllowed({}, path)).toThrow()
    }
    const windows = {
      executableAllowList: { type: "text", value: "C:\\Windows\\System32\\cmd.exe" },
    } as const
    expect(withAllowed(windows, "\\\\?\\C:\\Windows\\System32\\CMD.EXE")).toBe(windows)
    expect(withAllowed({}, "/usr/bin/bash")).toEqual({
      executableAllowList: { type: "text", value: "/usr/bin/bash" },
    })
  })

  it("resolves a role through the active project only, and a key through its binding only", () => {
    const bindings: MachineResourceBinding[] = [
      { key: "plg.bash", kind: "other", value: "/usr/bin/bash" },
      { key: "tools.zsh", kind: "other", value: "/bin/zsh" },
    ]
    const plg: Project = { id: "p1", key: "PLG", name: "PLG", resources: { shell: "plg.bash" } }
    const frg: Project = { id: "p2", key: "FRG", name: "FRG", resources: {} }
    const role = { type: "resource", value: { type: "projectRole", role: "shell" } } as const
    expect(resolveResource(role, plg, bindings)).toEqual({
      status: "resolved",
      key: "plg.bash",
      value: "/usr/bin/bash",
    })
    // FRG has no shell: no other project's, no other binding.
    expect(resolveResource(role, frg, bindings)).toEqual({
      status: "roleMissing",
      project: frg,
      role: "shell",
    })
    expect(resolveResource(role, null, bindings)).toEqual({ status: "noProject" })
    const fixed = (key: string) => ({ type: "resource", value: { type: "fixed", key } }) as const
    expect(resolveResource(fixed("tools.zsh"), null, bindings)).toEqual({
      status: "resolved",
      key: "tools.zsh",
      value: "/bin/zsh",
    })
    expect(resolveResource(fixed("tools.bash"), plg, bindings)).toEqual({
      status: "unbound",
      key: "tools.bash",
    })
  })

  it("previews each argument whole, hides sensitive values and reports unresolved ones", () => {
    const status = (reference: string) =>
      reference === "projects.current.start_command"
        ? ({ status: "resolved", text: "bonprix start --plg" } as const)
        : reference === "projects.current.token"
          ? ({ status: "redacted" } as const)
          : ({ status: "unresolved" } as const)
    expect(
      previewItems(
        { type: "text", value: "-lc\nbonprix start fr --allow-local-cert\n\n" },
        true,
        status,
        "(hidden)",
      ),
    ).toEqual({ items: ["-lc", "bonprix start fr --allow-local-cert"], unresolved: [] })
    expect(
      previewItems(
        {
          type: "template",
          value:
            "-lc\n  {{ projects.current.start_command }} \n--token={{ projects.current.token }}\n{{ projects.current.missing }}",
        },
        true,
        status,
        "(hidden)",
      ),
    ).toEqual({
      items: ["-lc", "bonprix start --plg", "--token=(hidden)", ""],
      unresolved: ["projects.current.missing"],
    })
    // A path with spaces is one item.
    expect(
      previewItems({ type: "text", value: "/srv/my projects/shop" }, false, status, "(hidden)"),
    ).toEqual({ items: ["/srv/my projects/shop"], unresolved: [] })
  })
})

const terminalRun: ActionType = {
  id: "terminal.run",
  name: "Run in terminal",
  description: "Runs a program in a terminal session.",
  category: "Terminal",
  requiresProject: false,
  parameters: [
    {
      key: "command",
      label: "Command",
      kind: { type: "lines", itemLabel: "Item" },
      required: false,
    },
    {
      key: "program",
      label: "Program",
      kind: { type: "resource", local_path: true },
      required: false,
    },
    {
      key: "arguments",
      label: "Arguments",
      kind: { type: "lines", itemLabel: "Argument" },
      required: false,
    },
    {
      key: "workingDirectory",
      label: "Working folder",
      kind: { type: "resource", kind: "directory", local_path: true },
      required: false,
    },
    {
      key: "title",
      label: "Session title",
      kind: { type: "text", multiline: false, maxLength: 80 },
      required: false,
    },
    {
      key: "keyFeedback",
      label: "Key appearance during execution",
      kind: { type: "text", multiline: false, maxLength: 64 },
      required: false,
    },
  ],
}

function terminalModule(allowed: string[]): ModuleInfo {
  return {
    id: "terminal",
    name: "Terminal",
    version: "0.20.0",
    description: "Terminal sessions",
    platforms: [],
    pages: [],
    capabilities: [],
    config: [],
    dependencies: [],
    enabledByDefault: true,
    enabled: true,
    supported: true,
    configValues: {
      allowSessions: { type: "boolean", value: true },
      executableAllowList: { type: "text", value: allowed.join("\n") },
    },
    actionTypes: [terminalRun],
  }
}

const plg: Project = { id: "p-plg", key: "PLG", name: "PLG", resources: { shell: "plg.bash" } }
const frg: Project = { id: "p-frg", key: "FRG", name: "FRG", resources: {} }

/** What the agent says about programs on this test computer. */
const programs: Record<string, TerminalProgram> = {
  "/usr/bin/bash": { path: "/usr/bin/bash", allowed: true },
  "/bin/zsh": { path: "/bin/zsh", allowed: true },
  "/opt/bonprix/bin/bonprix": { path: "/opt/bonprix/bin/bonprix", allowed: false },
}

function variable(reference: string, value: FakeVariable["resolve"], sensitive = false) {
  return {
    entry: {
      reference,
      label: reference,
      group: "project",
      valueType: { type: "string" },
      scope: "project",
      availability: "available",
      ...(sensitive ? { sensitive: true } : {}),
    },
    resolve: value,
  } as FakeVariable
}

function renderEditor(
  action: ActionInstance,
  {
    allowed = ["/usr/bin/bash", "/bin/zsh"],
    active = plg,
  }: { allowed?: string[]; active?: Project } = {},
) {
  const modules = [terminalModule(allowed)]
  api.listModules.mockResolvedValue(modules)
  api.getProfile.mockResolvedValue(
    profileView({ projects: [plg, frg] }, { activeProjectId: active.id }),
  )
  const onSaved = vi.fn()
  const rendered = renderWithApp(
    <DialogProvider>
      <ActionEditor
        profileId="profile-1"
        modules={modules}
        projects={[plg, frg]}
        action={action}
        references={[]}
        canRun={false}
        onSaved={onSaved}
        onDeleted={vi.fn()}
      />
    </DialogProvider>,
    {
      modules,
      agent: agentConnection({ capabilities: ["variables"] }),
    },
  )
  return { ...rendered, onSaved }
}

function saved(parameters: ActionInstance["parameters"]): ActionInstance {
  return { id: "a1", name: "Bonprix FR", actionType: "terminal.run", parameters }
}

const preview = () => screen.getByRole("region", { name: "Runs with" })

describe("Run in terminal: the Program in the action editor", () => {
  beforeEach(() => {
    resetApi()
    dialog.open.mockReset()
    api.getMachineConfig.mockResolvedValue({
      os: "linux",
      bindings: [
        { key: "plg.bash", kind: "other", value: "/usr/bin/bash" },
        { key: "tools.zsh", kind: "other", value: "/bin/zsh" },
        { key: "plg.www", kind: "directory", value: "/home/user/projects/PLG/WWW" },
      ],
    })
    api.terminalResolveProgram.mockImplementation((program: string) =>
      programs[program]
        ? Promise.resolve(programs[program])
        : Promise.reject(
            Object.assign(new Error("not found"), {
              params: { reason: "terminal.programNotFound" },
            }),
          ),
    )
    api.updateAction.mockImplementation((_profile, action) => Promise.resolve(action))
    fakeVariableAgent([
      variable("projects.current.start_command", () => ({
        type: "string",
        value: "bonprix start --plg",
      })),
      variable("projects.current.token", () => ({ type: "string", value: SECRET }), true),
    ]).install(api)
  })
  afterEach(cleanup)

  it("chooses /usr/bin/bash as a System program, previews the owner's command and saves it", async () => {
    const { user, onSaved } = renderEditor(saved({}))
    // A new Program starts as a System program; no resource needed.
    expect(screen.getByRole("combobox", { name: "Program mode" })).toHaveTextContent(
      "System program",
    )
    await user.click(screen.getByRole("combobox", { name: "Choose an allowed program (Program)" }))
    const option = await screen.findByRole("option", { name: /bash.*\/usr\/bin\/bash/ })
    await user.click(option)
    expect(screen.getByLabelText("Program")).toHaveValue("/usr/bin/bash")
    await user.click(screen.getByRole("button", { name: "Add argument" }))
    await user.type(screen.getByLabelText("Argument 1"), "-lc")
    await user.click(screen.getByRole("button", { name: "Add argument" }))
    await user.type(screen.getByLabelText("Argument 2"), "bonprix start fr --allow-local-cert")

    // The preview: the program, each argument whole, the folder, allowed.
    await waitFor(() => {
      expect(within(preview()).getByText("Allowed")).toBeInTheDocument()
    })
    expect(within(preview()).getByTestId("preview-program")).toHaveTextContent("/usr/bin/bash")
    const args = within(within(preview()).getByTestId("preview-arguments")).getAllByRole("listitem")
    expect(args.map((item) => item.textContent)).toEqual([
      "-lc",
      "bonprix start fr --allow-local-cert",
    ])
    expect(within(preview()).getByText("Your home folder")).toBeInTheDocument()
    expect(screen.getByText("Allowed: runs /usr/bin/bash")).toBeInTheDocument()

    await user.click(screen.getByRole("button", { name: /^save$/i }))
    expect(api.updateAction).toHaveBeenCalledWith(
      "profile-1",
      expect.objectContaining({
        parameters: {
          program: { type: "text", value: "/usr/bin/bash" },
          arguments: { type: "text", value: "-lc\nbonprix start fr --allow-local-cert" },
        },
      }),
    )
    expect(onSaved).toHaveBeenCalled()
  })

  it("keeps the Program and each argument as typed in the action editor; the title is prose", async () => {
    const { user } = renderEditor(saved({}))
    await user.click(screen.getByRole("button", { name: "Add argument" }))
    expectLiteral(screen.getByLabelText("Program"))
    expectLiteral(screen.getByLabelText("Argument 1"))
    // People read the title: the system's spell checking stays on.
    const title = screen.getByLabelText(/^Session title/)
    expect(title).not.toHaveAttribute("spellcheck")
    expect(title).not.toHaveAttribute("autocorrect")
    expect(title).not.toHaveAttribute("autocapitalize")
  })

  it("shows the key's status only when the user turns it on, never changing an existing action", async () => {
    const program = { type: "text", value: "/usr/bin/bash" } as const
    const { user } = renderEditor(saved({ program }))
    const section = screen.getByTestId("key-feedback")
    expect(
      within(section).getByRole("heading", { name: "Key appearance during execution" }),
    ).toBeInTheDocument()
    // Its own section, not a text field among the parameters.
    expect(screen.queryByRole("textbox", { name: /Key appearance/ })).not.toBeInTheDocument()
    const show = within(section).getByRole("checkbox", {
      name: "Show the status on the key that started it",
    })
    expect(show).not.toBeChecked()

    // Saved without touching it: the action stays exactly as it was.
    await user.click(screen.getByRole("button", { name: /^save$/i }))
    expect(api.updateAction).toHaveBeenLastCalledWith(
      "profile-1",
      expect.objectContaining({ parameters: { program } }),
    )

    // Turned on: the built-in profile, with what each state looks like.
    await user.click(show)
    expect(
      within(section).getByRole("combobox", { name: "Key appearance profile" }),
    ).toHaveTextContent("Terminal status (built-in)")
    expect(within(section).getByText(/5 quick green flashes/)).toBeInTheDocument()
    await user.click(screen.getByRole("button", { name: /^save$/i }))
    expect(api.updateAction).toHaveBeenLastCalledWith(
      "profile-1",
      expect.objectContaining({
        parameters: { program, keyFeedback: { type: "text", value: "builtin:terminal-status" } },
      }),
    )

    // Turned off again: the parameter is gone, not saved empty.
    await user.click(show)
    await user.click(screen.getByRole("button", { name: /^save$/i }))
    expect(api.updateAction).toHaveBeenLastCalledWith(
      "profile-1",
      expect.objectContaining({ parameters: { program } }),
    )
  })

  it("offers the user's own key appearance profiles by name", async () => {
    const deploy = {
      profile: {
        id: "0b8f2c0e-3c2f-4d1e-9a3b-6f1e2d3c4b5a",
        name: "Deploy",
        succeeded: {
          type: "flash" as const,
          color: "#7c3aed",
          count: 3,
          onMs: 120,
          offMs: 120,
          thickness: 6,
          radius: 8,
        },
      },
      builtin: false,
      revision: 1,
      useCount: 0,
    }
    api.listEffectProfiles.mockResolvedValue([deploy])
    const program = { type: "text", value: "/usr/bin/bash" } as const
    const { user } = renderEditor(
      saved({ program, keyFeedback: { type: "text", value: "builtin:terminal-status" } }),
    )
    const section = screen.getByTestId("key-feedback")
    await user.click(within(section).getByRole("combobox", { name: "Key appearance profile" }))
    await user.click(await screen.findByRole("option", { name: "Deploy" }))
    await user.click(screen.getByRole("button", { name: /^save$/i }))
    expect(api.updateAction).toHaveBeenLastCalledWith(
      "profile-1",
      expect.objectContaining({
        parameters: { program, keyFeedback: { type: "text", value: deploy.profile.id } },
      }),
    )
  })

  it("reopens an action with key feedback on, and keeps a profile it does not know", () => {
    renderEditor(
      saved({
        program: { type: "text", value: "/usr/bin/bash" },
        keyFeedback: { type: "text", value: "f3a1-custom" },
      }),
    )
    const section = screen.getByTestId("key-feedback")
    expect(within(section).getByRole("checkbox")).toBeChecked()
    expect(
      within(section).getByRole("combobox", { name: "Key appearance profile" }),
    ).toHaveTextContent("f3a1-custom")
  })

  it("reopens a saved System program as it was saved", async () => {
    renderEditor(
      saved({
        program: { type: "text", value: "/usr/bin/bash" },
        arguments: { type: "text", value: "-lc\nbonprix start fr --allow-local-cert" },
        workingDirectory: { type: "text", value: "/srv/my projects/shop" },
      }),
    )
    expect(screen.getByRole("combobox", { name: "Program mode" })).toHaveTextContent(
      "System program",
    )
    expect(screen.getByLabelText("Program")).toHaveValue("/usr/bin/bash")
    expect(screen.getByRole("combobox", { name: "Folder source" })).toHaveTextContent(
      "Folder on this computer",
    )
    expect(screen.getByLabelText("Argument 2")).toHaveValue("bonprix start fr --allow-local-cert")
    await waitFor(() => {
      expect(within(preview()).getByText("Allowed")).toBeInTheDocument()
    })
    expect(within(preview()).getByText("/srv/my projects/shop")).toBeInTheDocument()
  })

  it("opens actions saved before in their own mode and switches between all three", async () => {
    const { user } = renderEditor(
      saved({ program: { type: "resource", value: { type: "fixed", key: "tools.zsh" } } }),
    )
    const mode = screen.getByRole("combobox", { name: "Program mode" })
    expect(mode).toHaveTextContent("Fixed resource")
    expect(screen.getByRole("combobox", { name: "Resource" })).toHaveValue("tools.zsh")
    expect(await screen.findByText("On this computer: /bin/zsh")).toBeInTheDocument()

    // System program: empty, the key is never taken for a path.
    await user.click(mode)
    await user.click(screen.getByRole("option", { name: "System program" }))
    expect(screen.getByLabelText("Program")).toHaveValue("")
    // Active project resource: PLG's shell.
    await user.click(mode)
    await user.click(screen.getByRole("option", { name: "Active project resource" }))
    await user.type(screen.getByRole("combobox", { name: "Resource role" }), "shell")
    expect(await screen.findByText("PLG: /usr/bin/bash")).toBeInTheDocument()
    await waitFor(() => {
      expect(within(preview()).getByTestId("preview-program")).toHaveTextContent("/usr/bin/bash")
    })
    // Back to Fixed resource: what it held.
    await user.click(mode)
    await user.click(screen.getByRole("option", { name: "Fixed resource" }))
    expect(screen.getByRole("combobox", { name: "Resource" })).toHaveValue("tools.zsh")
    await user.click(screen.getByRole("button", { name: /^save$/i }))
    expect(api.updateAction).toHaveBeenCalledWith(
      "profile-1",
      expect.objectContaining({
        parameters: { program: { type: "resource", value: { type: "fixed", key: "tools.zsh" } } },
      }),
    )
  })

  it("says when the active project has no resource for the role, and uses nothing else", async () => {
    renderEditor(
      saved({ program: { type: "resource", value: { type: "projectRole", role: "shell" } } }),
      { active: frg },
    )
    expect(screen.getByRole("combobox", { name: "Program mode" })).toHaveTextContent(
      "Active project resource",
    )
    expect(
      await screen.findAllByText(
        "The active project FRG has no resource for “shell”. Nothing else is used in its place.",
      ),
    ).not.toHaveLength(0)
    expect(within(preview()).queryByTestId("preview-program")).not.toBeInTheDocument()
  })

  it("allows a program that is not allowed yet only after the user confirms, exactly its file", async () => {
    api.setModuleConfig.mockImplementation((_id, config) =>
      Promise.resolve([{ ...terminalModule([]), configValues: config }]),
    )
    const { user, context } = renderEditor(
      saved({ program: { type: "text", value: "/opt/bonprix/bin/bonprix" } }),
    )
    expect(
      await screen.findByText(
        "Not allowed yet: /opt/bonprix/bin/bonprix is not among the allowed executables.",
      ),
    ).toBeInTheDocument()
    await waitFor(() => {
      expect(within(preview()).getByText("Not allowed")).toBeInTheDocument()
    })
    await user.click(screen.getByRole("button", { name: "Allow…" }))
    const confirm = screen.getByRole("alertdialog")
    expect(api.setModuleConfig).not.toHaveBeenCalled()
    await user.click(within(confirm).getByRole("button", { name: "Allow" }))
    await waitFor(() => {
      expect(api.setModuleConfig).toHaveBeenCalledWith("terminal", {
        allowSessions: { type: "boolean", value: true },
        executableAllowList: {
          type: "text",
          value: "/usr/bin/bash\n/bin/zsh\n/opt/bonprix/bin/bonprix",
        },
      })
    })
    expect(context.setModules).toHaveBeenCalled()
  })

  it("shows a folder from an unresolved variable as an error, never as the home folder", async () => {
    renderEditor(
      saved({
        program: { type: "text", value: "/usr/bin/bash" },
        workingDirectory: {
          type: "template",
          value: "{{ projects.current.repositories.www.path }}",
        },
      }),
    )
    expect(
      await within(preview()).findByText(
        "{{ projects.current.repositories.www.path }} does not resolve here; the action would fail before it starts.",
      ),
    ).toBeInTheDocument()
    expect(within(preview()).queryByText("Your home folder")).not.toBeInTheDocument()
  })

  it("says when keys may not start sessions on this computer", async () => {
    const allowed = terminalModule(["/usr/bin/bash"])
    const modules = [
      {
        ...allowed,
        configValues: {
          ...allowed.configValues,
          allowSessions: { type: "boolean", value: false },
        },
      } satisfies ModuleInfo,
    ]
    api.getProfile.mockResolvedValue(profileView({ projects: [plg] }, { activeProjectId: plg.id }))
    renderWithApp(
      <DialogProvider>
        <ActionEditor
          profileId="profile-1"
          modules={modules}
          projects={[plg]}
          action={saved({ program: { type: "text", value: "/usr/bin/bash" } })}
          references={[]}
          canRun={false}
          onSaved={vi.fn()}
          onDeleted={vi.fn()}
        />
      </DialogProvider>,
      { modules },
    )
    expect(
      await screen.findByText(
        "Keys may not start terminal sessions on this computer yet (Settings › Modules › Terminal).",
      ),
    ).toBeInTheDocument()
  })

  it("reports a missing program before it is saved", async () => {
    renderEditor(saved({ program: { type: "text", value: "/usr/local/bin/missing" } }))
    expect(await screen.findByText("Not found on this computer.")).toBeInTheDocument()
    await waitFor(() => {
      expect(within(preview()).getByText("Not found")).toBeInTheDocument()
    })
  })

  it("browses for a program with the system dialog", async () => {
    dialog.open.mockResolvedValue("/usr/bin/bash")
    const { user } = renderEditor(saved({}))
    await user.click(screen.getByRole("button", { name: "Browse…" }))
    expect(dialog.open).toHaveBeenCalledWith({ directory: false, multiple: false })
    expect(screen.getByLabelText("Program")).toHaveValue("/usr/bin/bash")
  })

  it("previews project variables, never a sensitive value, and flags a missing one", async () => {
    renderEditor(
      saved({
        program: { type: "text", value: "/usr/bin/bash" },
        arguments: {
          type: "template",
          value:
            "-lc\n{{ projects.current.start_command }}\n{{ projects.current.token }}\n{{ projects.current.unknown_command }}",
        },
      }),
    )
    await waitFor(() => {
      const args = within(within(preview()).getByTestId("preview-arguments")).getAllByRole(
        "listitem",
      )
      expect(args.map((item) => item.textContent)).toEqual([
        "-lc",
        "bonprix start --plg",
        "(sensitive value hidden)",
        "",
      ])
    })
    expect(
      within(preview()).getByText(
        "{{ projects.current.unknown_command }} does not resolve here; the action would fail before it starts.",
      ),
    ).toBeInTheDocument()
    expect(document.body).not.toHaveTextContent(SECRET)
  })
})

/**
 * A gesture's action editor for a key whose single press runs `action`,
 * keeping what is typed as the Device Editor does.
 */
function GestureEditorHarness({
  action,
  onValues,
}: {
  action: ActionInstance
  onValues: (values: ActionEditValues) => void
}) {
  const binding: ControlBinding = {
    control: { kind: "key", index: 0 },
    trigger: { type: "press" },
    target: { type: "action", action: action.id },
    label: null,
  }
  const draft: DeviceLayout = {
    id: "layout",
    name: "Main",
    model: "elgato.streamdeck.mk2",
    homePage: "home",
    pages: [{ id: "home", name: "Home", bindings: [binding] }],
  }
  const [edit, setEdit] = useState<ActionEdit>({
    context: {
      profileId: "profile-1",
      modelId: "elgato.streamdeck.mk2",
      layoutId: "layout",
      pageId: "home",
      control: binding.control,
      gesture: "click",
    },
    target: binding.target,
    initial: { label: null, overrides: {} },
    values: { label: null, overrides: {} },
  })
  return (
    <GestureActionEditor
      edit={edit}
      binding={binding}
      stale={null}
      dirty
      saving={false}
      error={null}
      draft={draft}
      profile={{ actions: [action], workflows: [], projects: [plg, frg] }}
      types={[terminalRun]}
      titleInHeader={false}
      onChange={(values) => {
        setEdit({ ...edit, values })
        onValues(values)
      }}
      onSave={vi.fn()}
      onCancel={vi.fn()}
      onBack={vi.fn()}
    />
  )
}

/**
 * A field whose text reaches the program as typed: macOS (WKWebView) never
 * turns its quotes into typographic ones, its `--` into a dash or its words
 * into corrections (QA 2026-12, T3: `echo "x"` was saved as `echo „x”`).
 */
function expectLiteral(field: HTMLElement) {
  expect(field).toHaveAttribute("spellcheck", "false")
  expect(field).toHaveAttribute("autocorrect", "off")
  expect(field).toHaveAttribute("autocapitalize", "off")
}

describe("Run in terminal: overridden on a gesture", () => {
  beforeEach(() => {
    resetApi()
    api.getMachineConfig.mockResolvedValue({
      os: "linux",
      bindings: [{ key: "tools.zsh", kind: "other", value: "/bin/zsh" }],
    })
    api.terminalResolveProgram.mockImplementation((program: string) =>
      programs[program]
        ? Promise.resolve(programs[program])
        : Promise.reject(new Error("not found")),
    )
  })
  afterEach(cleanup)

  it("overrides every parameter in the gesture's editor, the Program in all its modes", async () => {
    const modules = [terminalModule(["/usr/bin/bash", "/bin/zsh"])]
    api.listModules.mockResolvedValue(modules)
    api.getProfile.mockResolvedValue(profileView({ projects: [plg, frg] }))
    const onValues = vi.fn()
    const { user } = renderWithApp(
      <DialogProvider>
        <GestureEditorHarness
          action={saved({
            program: { type: "resource", value: { type: "fixed", key: "tools.zsh" } },
          })}
          onValues={onValues}
        />
      </DialogProvider>,
      { modules },
    )
    // Command, Program, Arguments, Working folder and Session title, each overridable.
    for (const label of ["Command", "Program", "Arguments", "Working folder", "Session title"]) {
      expect(screen.getByRole("checkbox", { name: `Override “${label}”` })).not.toBeChecked()
    }
    // The Program starts from the action's: its Fixed resource.
    await user.click(screen.getByRole("checkbox", { name: "Override “Program”" }))
    const mode = screen.getByRole("combobox", { name: "Program mode" })
    expect(mode).toHaveTextContent("Fixed resource")
    expect(screen.getByRole("combobox", { name: "Resource" })).toHaveValue("tools.zsh")
    await user.click(mode)
    await user.click(screen.getByRole("option", { name: "Active project resource" }))
    await user.click(mode)
    await user.click(screen.getByRole("option", { name: "System program" }))
    await user.type(screen.getByLabelText("Program"), "/usr/bin/bash")

    await user.click(screen.getByRole("checkbox", { name: "Override “Arguments”" }))
    await user.click(screen.getByRole("button", { name: "Add argument" }))
    await user.type(screen.getByLabelText("Argument 1"), "--login")
    await user.click(screen.getByRole("checkbox", { name: "Override “Session title”" }))
    await user.type(screen.getByLabelText(/^Session title/), "Shop")

    expect(onValues).toHaveBeenLastCalledWith({
      label: null,
      overrides: {
        program: { type: "text", value: "/usr/bin/bash" },
        arguments: { type: "text", value: "--login" },
        title: { type: "text", value: "Shop" },
      },
    })
  })

  it("keeps the Program and each argument as typed: no smart quotes, dashes or corrections", async () => {
    const modules = [terminalModule(["/usr/bin/bash"])]
    api.listModules.mockResolvedValue(modules)
    api.getProfile.mockResolvedValue(profileView({ projects: [plg, frg] }))
    const { user } = renderWithApp(
      <DialogProvider>
        <GestureEditorHarness action={saved({})} onValues={vi.fn()} />
      </DialogProvider>,
      { modules },
    )
    await user.click(screen.getByRole("checkbox", { name: "Override “Program”" }))
    await user.click(screen.getByRole("checkbox", { name: "Override “Arguments”" }))
    await user.click(screen.getByRole("button", { name: "Add argument" }))
    await user.click(screen.getByRole("button", { name: "Add argument" }))
    expectLiteral(screen.getByLabelText("Program"))
    expectLiteral(screen.getByLabelText("Argument 1"))
    expectLiteral(screen.getByLabelText("Argument 2"))
    await user.type(screen.getByLabelText("Argument 2"), 'echo "x"; read -p "Type: " x')
    expect(screen.getByLabelText("Argument 2")).toHaveValue('echo "x"; read -p "Type: " x')
  })
})
