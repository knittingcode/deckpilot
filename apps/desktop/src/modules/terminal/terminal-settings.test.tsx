// @vitest-environment jsdom
import "@testing-library/jest-dom/vitest"

import { cleanup, screen, waitFor, within } from "@testing-library/react"
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest"

import type { ModuleInfo } from "@/lib/types"
import { api, resetApi } from "@/test/api-mock"
import { installDomStubs } from "@/test/dom"
import { renderWithApp } from "@/test/render"
import { resetBackend } from "@/test/tauri"
import { resetToasts } from "@/test/toast"

import { TerminalSettings } from "./terminal-settings"

vi.mock("@/lib/api", async () => (await import("@/test/api-mock")).apiModule)
vi.mock("sonner", async () => (await import("@/test/toast")).sonnerModule)
vi.mock("@tauri-apps/api/event", async () => (await import("@/test/tauri")).eventModule)

beforeAll(installDomStubs)
beforeEach(() => {
  resetApi()
  resetBackend()
  resetToasts()
})
afterEach(cleanup)

const lines = (key: string, label: string) => ({
  key,
  label,
  kind: { type: "lines", maxItems: 16, maxLength: 4096 },
  required: false,
})

function terminal(config: ModuleInfo["configValues"]): ModuleInfo {
  return {
    id: "terminal",
    name: "Terminal",
    config: [
      {
        key: "allowSessions",
        label: "Allow keys to start terminal sessions",
        kind: { type: "boolean" },
        required: true,
      },
      lines("executableAllowList", "Allowed executables"),
      lines("variableShellAllowList", "Shells that may receive values from variables"),
    ],
    configValues: config,
  } as unknown as ModuleInfo
}

describe("Settings › Terminal: shells that may receive values from variables", () => {
  it("is off by default and is turned on for a shell only after a warning", async () => {
    const module = terminal({
      allowSessions: { type: "boolean", value: true },
      executableAllowList: { type: "text", value: "/bin/bash\n/usr/local/bin/bonprix" },
    })
    const saved = [terminal({})]
    api.setModuleConfig.mockResolvedValue(saved)
    const { user, context } = renderWithApp(<TerminalSettings />, { modules: [module] })
    expect(screen.getByText("None. Values of variables never reach a shell.")).toBeInTheDocument()
    // Never a field to type paths into.
    expect(screen.queryByText("Shell 1")).toBeNull()
    expect(screen.getAllByRole("note")[0]).toHaveTextContent(/can then run any command as you/)

    const row = screen.getByText("/bin/bash").closest("li")
    if (!row) throw new Error("a row")
    await user.click(within(row).getByRole("button", { name: "Allow values from variables" }))
    const dialog = await screen.findByRole("alertdialog")
    expect(dialog).toHaveTextContent("Let /bin/bash receive values from variables?")
    expect(api.setModuleConfig).not.toHaveBeenCalled()
    await user.click(within(dialog).getByRole("button", { name: "Allow" }))
    await waitFor(() => {
      expect(api.setModuleConfig).toHaveBeenCalledWith("terminal", {
        allowSessions: { type: "boolean", value: true },
        executableAllowList: { type: "text", value: "/bin/bash\n/usr/local/bin/bonprix" },
        variableShellAllowList: { type: "text", value: "/bin/bash" },
      })
    })
    expect(context.setModules).toHaveBeenCalledWith(saved)
  })

  it("lists the shells, says when one is not allowed, and removes one", async () => {
    const module = terminal({
      executableAllowList: { type: "text", value: "/bin/bash" },
      variableShellAllowList: { type: "text", value: "/bin/bash\n/bin/zsh" },
    })
    api.setModuleConfig.mockResolvedValue([module] as never)
    const { user } = renderWithApp(<TerminalSettings />, { modules: [module] })
    const list = screen.getByRole("list", { name: "Shells that may receive values from variables" })
    expect(within(list).getAllByRole("listitem")).toHaveLength(2)
    expect(within(list).getByText(/Not in Allowed executables/)).toBeInTheDocument()
    await user.click(
      screen.getByRole("button", { name: "Stop passing values of variables to /bin/zsh" }),
    )
    await waitFor(() => {
      expect(api.setModuleConfig).toHaveBeenCalledWith("terminal", {
        executableAllowList: { type: "text", value: "/bin/bash" },
        variableShellAllowList: { type: "text", value: "/bin/bash" },
      })
    })
  })
})
