import { describe, expect, it } from "vitest"

import type { TerminalSession } from "@/lib/types"

import {
  OutputCursor,
  decodeOutput,
  newestFirst,
  refusalReason,
  sessionState,
  startOf,
  startedByKeys,
  withAllowed,
} from "./model"

function session(id: number, overrides: Partial<TerminalSession> = {}): TerminalSession {
  return {
    id,
    title: `s${id}`,
    program: "/bin/sh",
    args: [],
    cwd: "/home/u",
    origin: "app",
    startedAt: id * 1000,
    size: { cols: 80, rows: 24 },
    ...overrides,
  }
}

const bytes = (text: string) => new TextEncoder().encode(text)
const text = (data: Uint8Array) => new TextDecoder().decode(data)

describe("terminal model", () => {
  it("decodes base64 output to bytes, UTF-8 intact", () => {
    const encoded = btoa(String.fromCharCode(...bytes("zażółć ✓\x1b[31m")))
    expect(text(decodeOutput(encoded))).toBe("zażółć ✓\x1b[31m")
  })

  it("shows each byte once across a reattach and says when output was dropped", () => {
    const cursor = new OutputCursor()
    expect(text(cursor.accept(0, bytes("hello ")).bytes)).toBe("hello ")
    // A reattach replays what was kept: only what is new passes.
    expect(text(cursor.accept(0, bytes("hello world")).bytes)).toBe("world")
    expect(cursor.accept(3, bytes("lo")).bytes.length).toBe(0)
    // A gap: the scrollback dropped output before this view read it.
    const later = cursor.accept(100, bytes("tail"))
    expect(later.dropped).toBe(true)
    expect(text(later.bytes)).toBe("tail")
    expect(cursor.next).toBe(104)
  })

  it("starts a late view where the kept output starts", () => {
    const cursor = new OutputCursor()
    const first = cursor.accept(5000, bytes("kept"))
    expect(first.dropped).toBe(false)
    expect(cursor.next).toBe(5004)
  })

  it("names how a session ended", () => {
    expect(sessionState(session(1))).toEqual({ kind: "running" })
    const ended = (exit: TerminalSession["exit"]) => sessionState(session(1, { exit }))
    expect(ended({ code: 3, terminated: false, endedAt: 1 })).toEqual({ kind: "exited", code: 3 })
    expect(ended({ signal: "Killed", terminated: false, endedAt: 1 })).toEqual({
      kind: "signal",
      signal: "Killed",
    })
    expect(ended({ code: 1, terminated: true, endedAt: 1 })).toEqual({ kind: "terminated" })
  })

  it("finds the sessions a key just started", () => {
    const before = [session(1)]
    const after = [
      session(1),
      session(2, { origin: "action" }),
      session(3, { origin: "app" }),
      session(4, { origin: "action", exit: { code: 0, terminated: false, endedAt: 1 } }),
    ]
    expect(startedByKeys(before, after).map((s) => s.id)).toEqual([2])
    expect(newestFirst(after).map((s) => s.id)).toEqual([4, 3, 2, 1])
  })

  it("takes arguments one per line, never split on spaces", () => {
    expect(
      startOf({ program: " bonprix ", args: "start\n--stage test\r\n\n", cwd: "", title: "" }),
    ).toEqual({ program: "bonprix", args: ["start", "--stage test"], size: { cols: 80, rows: 24 } })
    expect(startOf({ program: "sh", args: "", cwd: "/tmp", title: "Shell" })).toMatchObject({
      cwd: "/tmp",
      title: "Shell",
    })
  })

  it("adds an allowed executable once, keeping the other settings", () => {
    const config = { allowSessions: { type: "boolean" as const, value: true } }
    const once = withAllowed(config, "/usr/bin/bonprix")
    expect(once).toEqual({
      ...config,
      executableAllowList: { type: "text", value: "/usr/bin/bonprix" },
    })
    const twice = withAllowed(once, "/bin/sh")
    expect(twice.executableAllowList).toEqual({ type: "text", value: "/usr/bin/bonprix\n/bin/sh" })
    expect(withAllowed(twice, "/bin/sh")).toBe(twice)
  })

  it("reads the agent's reason of a refusal", () => {
    expect(
      refusalReason({ code: "agent.failed", message: "m", params: { reason: "terminal.echoOn" } }),
    ).toBe("terminal.echoOn")
    expect(refusalReason("plain")).toBeUndefined()
  })
})
