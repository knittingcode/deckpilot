// The Terminals page's model (docs/terminal.md), kept free of React and
// xterm so it can be tested on its own.

import type { ActionParameters, TerminalExit, TerminalSession, TerminalStart } from "@/lib/types"

import { hasHiddenCharacters, samePath } from "./program-modes"

/** Output and exits of attached sessions (`TERMINAL_EVENT` in the backend). */
export const TERMINAL_EVENT = "agent-terminal"
/** The backend's viewer connection ended; the page attaches again. */
export const TERMINAL_CLOSED_EVENT = "agent-terminal-closed"
/** Every session, when one starts, ends or is closed. */
export const TERMINALS_EVENT = "agent-terminals"

/** The bytes of a base64 output chunk. */
export function decodeOutput(data: string): Uint8Array {
  const binary = atob(data)
  const bytes = new Uint8Array(binary.length)
  for (let i = 0; i < binary.length; i++) bytes[i] = binary.charCodeAt(i)
  return bytes
}

/**
 * Where a view is in a session's output. The agent sends output by offset;
 * after a reattach it sends what it kept again, which the view already
 * shows. `accept` returns the part of a chunk that is new, and whether
 * output was dropped before it (the view read slower than the scrollback
 * kept).
 */
export class OutputCursor {
  next: number | null = null

  accept(offset: number, bytes: Uint8Array): { bytes: Uint8Array; dropped: boolean } {
    if (this.next === null) {
      this.next = offset + bytes.length
      return { bytes, dropped: false }
    }
    const end = offset + bytes.length
    if (end <= this.next) return { bytes: new Uint8Array(), dropped: false }
    const dropped = offset > this.next
    const fresh = offset < this.next ? bytes.subarray(this.next - offset) : bytes
    this.next = end
    return { bytes: fresh, dropped }
  }
}

export type SessionState =
  | { kind: "running" }
  | { kind: "exited"; code: number }
  | { kind: "signal"; signal: string }
  | { kind: "terminated" }
  | { kind: "ended" }

export function sessionState(session: TerminalSession): SessionState {
  const exit: TerminalExit | undefined = session.exit
  if (!exit) return { kind: "running" }
  if (exit.terminated) return { kind: "terminated" }
  if (exit.code !== undefined) return { kind: "exited", code: exit.code }
  if (exit.signal) return { kind: "signal", signal: exit.signal }
  return { kind: "ended" }
}

/** Newest first: the session a key just started is on top. */
export function newestFirst(sessions: TerminalSession[]): TerminalSession[] {
  return [...sessions].sort((a, b) => b.startedAt - a.startedAt || b.id - a.id)
}

/** Sessions in `next` that a key started and `previous` did not list. */
export function startedByKeys(
  previous: TerminalSession[],
  next: TerminalSession[],
): TerminalSession[] {
  const known = new Set(previous.map((s) => s.id))
  return next.filter((s) => !known.has(s.id) && s.origin === "action" && !s.exit)
}

export interface StartForm {
  program: string
  /** One argument per line; nothing is split on spaces. */
  args: string
  cwd: string
  title: string
}

/** What the form starts: arguments one per line, as `terminal.run` takes them. */
export function startOf(form: StartForm, size = { cols: 80, rows: 24 }): TerminalStart {
  const args = form.args
    .split("\n")
    .map((line) => line.replace(/\r$/, ""))
    .filter((line) => line.trim() !== "")
  const cwd = form.cwd.trim()
  const title = form.title.trim()
  return {
    program: form.program.trim(),
    args,
    ...(cwd ? { cwd } : {}),
    ...(title ? { title } : {}),
    size,
  }
}

/** The agent's machine-readable reason of a refused terminal request. */
export function refusalReason(error: unknown): string | undefined {
  if (typeof error !== "object" || error === null) return undefined
  const params = (error as { params?: Record<string, unknown> }).params
  return typeof params?.reason === "string" ? params.reason : undefined
}

/** The `terminal` module and its setting of allowed executables. */
export const TERMINAL_MODULE = "terminal"
export const ALLOWED_EXECUTABLES = "executableAllowList"

/**
 * The shells that may receive values of variables (docs/terminal.md):
 * machine-local, off by default, only ever set from Settings › Terminal
 * after a warning.
 */
export const VARIABLE_SHELLS = "variableShellAllowList"

/** The non-empty lines of a one-per-line setting. */
export function settingLines(config: ActionParameters, key: string): string[] {
  const value = config[key]
  return value?.type === "text"
    ? value.value
        .split("\n")
        .map((line) => line.trim())
        .filter((line) => line !== "")
    : []
}

/** The module settings with `shells` as the shells that may receive values of variables. */
export function withVariableShells(config: ActionParameters, shells: string[]): ActionParameters {
  const next = Object.fromEntries(Object.entries(config).filter(([key]) => key !== VARIABLE_SHELLS))
  if (shells.length > 0) next[VARIABLE_SHELLS] = { type: "text", value: shells.join("\n") }
  return next
}

/**
 * The module settings with `path` added to the allowed executables. A path
 * with a line break or another hidden character is refused: it would add
 * other lines to the list, or read as something else in the consent.
 */
export function withAllowed(config: ActionParameters, path: string): ActionParameters {
  if (hasHiddenCharacters(path)) {
    throw new Error("the path holds control or invisible characters and cannot be allowed")
  }
  const current = config[ALLOWED_EXECUTABLES]
  const lines = current?.type === "text" ? current.value.split("\n").filter((l) => l.trim()) : []
  // The same file written another way (Windows: case, `\\?\` prefix) is there.
  if (lines.some((line) => samePath(line.trim(), path))) return config
  return { ...config, [ALLOWED_EXECUTABLES]: { type: "text", value: [...lines, path].join("\n") } }
}

/** The terminal's link handler: activating a link does nothing. */
export const NO_LINKS = {
  activate: () => {},
  allowNonHttpProtocols: false,
}

/**
 * A session another view asked the Terminals page to show (a workflow run's
 * terminal session): the page selects it when it next lists the sessions,
 * once. Lives for this window only.
 */
let requestedSession: number | null = null

export function requestTerminalSession(session: number) {
  requestedSession = session
}

/** The requested session, if `sessions` has it; the request is used up either way. */
export function takeRequestedSession(sessions: { id: number }[]): number | null {
  const session = requestedSession
  requestedSession = null
  return session !== null && sessions.some((s) => s.id === session) ? session : null
}
