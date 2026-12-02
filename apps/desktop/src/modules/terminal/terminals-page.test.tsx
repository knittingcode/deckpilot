// @vitest-environment jsdom
import "@testing-library/jest-dom/vitest"

import { act, cleanup, screen, waitFor, within } from "@testing-library/react"
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest"

import type { TerminalSession } from "@/lib/types"
import { api, resetApi } from "@/test/api-mock"
import { installDomStubs } from "@/test/dom"
import { renderWithApp } from "@/test/render"
import { emitBackend, resetBackend } from "@/test/tauri"
import { resetToasts } from "@/test/toast"

import { TERMINALS_EVENT, TERMINAL_EVENT } from "./model"
import { TerminalsPage } from "./terminals-page"

vi.mock("@/lib/api", async () => (await import("@/test/api-mock")).apiModule)
vi.mock("sonner", async () => (await import("@/test/toast")).sonnerModule)
vi.mock("@tauri-apps/api/event", async () => (await import("@/test/tauri")).eventModule)
vi.mock("@xterm/xterm/css/xterm.css", () => ({}))

/** What the page's terminals were given: written output and handlers. */
const { terminals, FakeTerminal } = vi.hoisted(() => {
  const terminals: InstanceType<typeof FakeTerminal>[] = []
  class FakeTerminal {
    written: string[] = []
    disposed = false
    onDataHandler: ((data: string) => void) | null = null
    options: Record<string, unknown>
    constructor(options: Record<string, unknown>) {
      this.options = options
      terminals.push(this)
    }
    loadAddon() {}
    open() {}
    write(data: string | Uint8Array) {
      this.written.push(typeof data === "string" ? data : new TextDecoder().decode(data))
    }
    onData(handler: (data: string) => void) {
      this.onDataHandler = handler
      return { dispose: () => {} }
    }
    onResize() {
      return { dispose: () => {} }
    }
    dispose() {
      this.disposed = true
    }
  }
  return { terminals, FakeTerminal }
})
type FakeTerminal = InstanceType<typeof FakeTerminal>

vi.mock("@xterm/xterm", () => ({ Terminal: FakeTerminal }))
vi.mock("@xterm/addon-fit", () => ({
  FitAddon: class {
    fit() {}
  },
}))

function session(id: number, overrides: Partial<TerminalSession> = {}): TerminalSession {
  return {
    id,
    title: `bonprix ${id}`,
    program: "/usr/local/bin/bonprix",
    args: ["start"],
    cwd: "/home/u",
    origin: "app",
    startedAt: id * 1000,
    size: { cols: 80, rows: 24 },
    ...overrides,
  }
}

const b64 = (text: string) => btoa(String.fromCharCode(...new TextEncoder().encode(text)))

beforeAll(installDomStubs)
beforeEach(() => {
  resetApi()
  resetBackend()
  resetToasts()
  terminals.length = 0
  api.terminalAttach.mockImplementation((id: number) =>
    Promise.resolve({ session: session(id), start: 0, end: 0 }),
  )
  api.terminalInput.mockResolvedValue(null)
  api.terminalSecureInput.mockResolvedValue(null)
})
afterEach(cleanup)

async function attached(id: number) {
  await waitFor(() => {
    expect(api.terminalAttach).toHaveBeenCalledWith(id)
  })
  return terminals.at(-1) as FakeTerminal
}

describe("Terminals page", () => {
  it("shows a session's output, sends typing in order and detaches when hidden", async () => {
    api.terminalList.mockResolvedValue([session(1)])
    const view = renderWithApp(<TerminalsPage />)
    const terminal = await attached(1)
    // Links in program output open nothing, and nothing asks.
    const open = vi.spyOn(window, "open").mockReturnValue(null)
    const confirm = vi.spyOn(window, "confirm").mockReturnValue(true)
    const links = terminal.options.linkHandler as { activate: (...args: unknown[]) => void }
    links.activate(new MouseEvent("click"), "https://example.com", {})
    expect(open).not.toHaveBeenCalled()
    expect(confirm).not.toHaveBeenCalled()
    expect(terminal.options.linkHandler).toMatchObject({ allowNonHttpProtocols: false })
    act(() => {
      emitBackend(TERMINAL_EVENT, {
        type: "output",
        session: 1,
        offset: 0,
        data: b64("Type TAK to continue: "),
      })
      // Another session's output is not this view's.
      emitBackend(TERMINAL_EVENT, { type: "output", session: 2, offset: 0, data: b64("other") })
    })
    expect(terminal.written.join("")).toBe("Type TAK to continue: ")
    act(() => {
      terminal.onDataHandler?.("T")
      terminal.onDataHandler?.("AK\r")
    })
    await waitFor(() => {
      expect(api.terminalInput.mock.calls.map((call) => call[1]).join("")).toBe("TAK\r")
    })
    // A reload detaches too.
    window.dispatchEvent(new Event("beforeunload"))
    expect(api.terminalDetach).toHaveBeenCalledWith(1)
    api.terminalDetach.mockClear()
    view.rerender(<div />)
    expect(api.terminalDetach).toHaveBeenCalledWith(1)
    expect(terminal.disposed).toBe(true)
  })

  it("shows what runs as the agent started it, each argument whole", async () => {
    // A project's start command from a variable, resolved: one argument.
    api.terminalList.mockResolvedValue([
      session(1, { program: "/bin/bash", args: ["-lc", "bonprix start --plg"], origin: "action" }),
    ])
    renderWithApp(<TerminalsPage />)
    await attached(1)
    expect(await screen.findByText('/bin/bash -lc "bonprix start --plg"')).toBeInTheDocument()
  })

  it("opens a session a key started and offers the secure field at a password prompt", async () => {
    api.terminalList.mockResolvedValue([session(1)])
    const { user } = renderWithApp(<TerminalsPage />)
    await attached(1)
    act(() => {
      emitBackend(TERMINALS_EVENT, [session(1), session(2, { origin: "action", title: "deploy" })])
    })
    const terminal = await attached(2)
    expect(screen.getByRole("heading", { name: "deploy" })).toBeInTheDocument()
    act(() => {
      emitBackend(TERMINAL_EVENT, {
        type: "output",
        session: 2,
        offset: 0,
        data: b64("Password: "),
        echo: false,
      })
    })
    expect(terminal.written.join("")).toBe("Password: ")
    expect(await screen.findByText(/waiting for hidden input/)).toBeInTheDocument()
    const field = screen.getByLabelText("Hidden input")
    expect(field).toHaveAttribute("type", "password")
    await user.type(field, "hunter2")
    await user.click(screen.getByRole("button", { name: "Send" }))
    await waitFor(() => {
      expect(api.terminalSecureInput).toHaveBeenCalledWith(2, "hunter2\r")
    })
    expect(field).toHaveValue("")
    // The secret never reaches the terminal widget.
    expect(terminal.written.join("")).not.toContain("hunter2")
  })

  it("explains a refused secret while the program shows typing", async () => {
    api.terminalList.mockResolvedValue([session(1)])
    api.terminalSecureInput.mockRejectedValue({
      code: "agent.failed",
      message: "the program shows what is typed now",
      params: { reason: "terminal.echoOn" },
    })
    const { user } = renderWithApp(<TerminalsPage />)
    await attached(1)
    await user.type(screen.getByLabelText("Hidden input"), "secret")
    await user.click(screen.getByRole("button", { name: "Send" }))
    expect(await screen.findByText(/secret would appear on screen/)).toBeInTheDocument()
  })

  it("interrupts, stops after confirmation and removes an ended session", async () => {
    api.terminalList.mockResolvedValue([session(1)])
    const { user } = renderWithApp(<TerminalsPage />)
    await attached(1)
    await user.click(screen.getByRole("button", { name: "Interrupt (Ctrl+C)" }))
    expect(api.terminalInterrupt).toHaveBeenCalledWith(1)
    await user.click(screen.getByRole("button", { name: "Stop" }))
    const dialog = await screen.findByRole("alertdialog")
    await user.click(within(dialog).getByRole("button", { name: "Stop" }))
    expect(api.terminalTerminate).toHaveBeenCalledWith(1)
    act(() => {
      emitBackend(TERMINALS_EVENT, [
        session(1, { exit: { code: 130, terminated: true, endedAt: 2 } }),
      ])
    })
    expect(await screen.findAllByText("Stopped")).not.toHaveLength(0)
    expect(screen.queryByLabelText("Hidden input")).not.toBeInTheDocument()
    await user.click(screen.getByRole("button", { name: "Remove" }))
    expect(api.terminalClose).toHaveBeenCalledWith(1)
  })

  it("starts a session with its arguments one per line", async () => {
    api.terminalList.mockResolvedValue([])
    api.terminalStart.mockResolvedValue(session(5))
    const { user, titlebarAction } = renderWithApp(<TerminalsPage />)
    expect(await screen.findByText("No terminal sessions")).toBeInTheDocument()
    await titlebarAction("terminal.new")
    await user.type(await screen.findByLabelText("Program"), "bonprix")
    await user.type(screen.getByLabelText("Arguments"), "start{Enter}--stage test")
    await user.click(screen.getByRole("button", { name: "Start" }))
    await waitFor(() => {
      expect(api.terminalStart).toHaveBeenCalledWith({
        program: "bonprix",
        args: ["start", "--stage test"],
        size: { cols: 80, rows: 24 },
      })
    })
  })

  it("offers to allow an executable the user has not allowed, then starts it", async () => {
    api.terminalList.mockResolvedValue([])
    api.terminalStart
      .mockRejectedValueOnce({
        code: "agent.failed",
        message: "not allowed",
        params: { reason: "terminal.notAllowed" },
      })
      .mockResolvedValueOnce(session(6))
    api.terminalResolveProgram.mockResolvedValue({
      path: "/usr/local/bin/bonprix",
      allowed: false,
    })
    const updated = [{ id: "terminal" }]
    api.setModuleConfig.mockResolvedValue(updated as never)
    const terminalModule = {
      id: "terminal",
      configValues: { allowSessions: { type: "boolean", value: false } },
    }
    const { user, titlebarAction, context } = renderWithApp(<TerminalsPage />, {
      modules: [terminalModule] as never,
    })
    await screen.findByText("No terminal sessions")
    await titlebarAction("terminal.new")
    await user.type(await screen.findByLabelText("Program"), "bonprix")
    await user.click(screen.getByRole("button", { name: "Start" }))
    expect(
      await screen.findByText("/usr/local/bin/bonprix is not an allowed executable."),
    ).toBeInTheDocument()
    // Nothing is allowed until the user says so.
    expect(api.setModuleConfig).not.toHaveBeenCalled()
    // Changing the program withdraws the offer; starting again brings it back.
    await user.type(screen.getByLabelText("Program"), "x")
    expect(screen.queryByRole("button", { name: "Allow and start" })).not.toBeInTheDocument()
    await user.type(screen.getByLabelText("Program"), "{Backspace}")
    api.terminalStart.mockReset()
    api.terminalStart
      .mockRejectedValueOnce({
        code: "agent.failed",
        message: "not allowed",
        params: { reason: "terminal.notAllowed" },
      })
      .mockResolvedValueOnce(session(6))
    await user.click(screen.getByRole("button", { name: "Start" }))
    await user.click(await screen.findByRole("button", { name: "Allow and start" }))
    await waitFor(() => {
      expect(api.setModuleConfig).toHaveBeenCalledWith("terminal", {
        allowSessions: { type: "boolean", value: false },
        executableAllowList: { type: "text", value: "/usr/local/bin/bonprix" },
      })
    })
    expect(context.setModules).toHaveBeenCalledWith(updated)
    await waitFor(() => {
      expect(api.terminalStart).toHaveBeenCalledTimes(2)
    })
  })

  it("says that escalation and container tools never run, and offers nothing", async () => {
    api.terminalList.mockResolvedValue([])
    api.terminalStart.mockRejectedValue({
      code: "agent.failed",
      message: "denied",
      params: { reason: "terminal.denied" },
    })
    api.terminalResolveProgram.mockResolvedValue({
      path: "/usr/bin/sudo",
      allowed: false,
      denied: "programs that act as another user never run in a terminal session",
    })
    const { user, titlebarAction } = renderWithApp(<TerminalsPage />)
    await screen.findByText("No terminal sessions")
    await titlebarAction("terminal.new")
    await user.type(await screen.findByLabelText("Program"), "sudo")
    await user.click(screen.getByRole("button", { name: "Start" }))
    expect(await screen.findByText(/never runs in a terminal session/)).toBeInTheDocument()
    expect(screen.queryByRole("button", { name: "Allow and start" })).not.toBeInTheDocument()
  })

  it("says when hidden input cannot be checked on this system", async () => {
    api.terminalList.mockResolvedValue([session(1)])
    api.terminalSecureInput.mockRejectedValue({
      code: "agent.failed",
      message: "unknown",
      params: { reason: "terminal.echoUnknown" },
    })
    const { user } = renderWithApp(<TerminalsPage />)
    await attached(1)
    await user.type(screen.getByLabelText("Hidden input"), "secret")
    await user.click(screen.getByRole("button", { name: "Send" }))
    expect(await screen.findByText(/hidden input is not available here/)).toBeInTheDocument()
  })

  it("says that terminal sessions are not available on Windows yet", async () => {
    api.terminalList.mockResolvedValue([])
    const { titlebar } = renderWithApp(<TerminalsPage />, {
      modules: [{ id: "terminal", supported: false, configValues: {} }] as never,
    })
    expect(
      await screen.findByText("Terminal sessions are not available on Windows yet."),
    ).toBeInTheDocument()
    const action = titlebar.getSnapshot().actions?.find((a) => a.id === "terminal.new")
    expect(action?.disabled).toBe(true)
  })

  it("explains the agent's refusal on Windows when a start gets there", async () => {
    api.terminalList.mockResolvedValue([])
    api.terminalStart.mockRejectedValue({
      code: "agent.unsupported",
      message: "terminal sessions are not available on Windows yet",
      params: { reason: "terminal.unavailable" },
    })
    const { user, titlebarAction } = renderWithApp(<TerminalsPage />)
    await screen.findByText("No terminal sessions")
    await titlebarAction("terminal.new")
    await user.type(await screen.findByLabelText("Program"), "cmd.exe")
    await user.click(screen.getByRole("button", { name: "Start" }))
    expect(
      await screen.findByText("Terminal sessions are not available on Windows yet."),
    ).toBeInTheDocument()
    expect(api.terminalResolveProgram).not.toHaveBeenCalled()
  })

  it("says when the agent is too old", async () => {
    api.terminalList.mockRejectedValue({
      code: "invalid.terminalAgentTooOld",
      message: "too old",
    })
    renderWithApp(<TerminalsPage />)
    expect(await screen.findByText(/does not support terminal sessions/)).toBeInTheDocument()
  })
})
