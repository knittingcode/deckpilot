import { describe, expect, it } from "vitest"

import { HOUR, MINUTE, NOW, olderSettings, settings, snapshot, workflow } from "@/test/work-session"

import {
  counting,
  draftOf,
  formatElapsed,
  hasConfirmationWindow,
  inputIssue,
  keyState,
  liveElapsedMs,
  nextTickMs,
  noticeText,
  secondsLeft,
  timerRunning,
  validateSettings,
  verificationIssue,
} from "./model"

describe("elapsed time", () => {
  it("formats h:mm by default (D4)", () => {
    expect(formatElapsed(0)).toBe("0:00")
    expect(formatElapsed(59_999)).toBe("0:00")
    expect(formatElapsed(MINUTE)).toBe("0:01")
    expect(formatElapsed(HOUR + 5 * MINUTE + 30_000)).toBe("1:05")
    expect(formatElapsed(25 * HOUR + 3 * MINUTE)).toBe("25:03")
    expect(formatElapsed(-5000)).toBe("0:00")
  })

  it("formats h:mm:ss with the seconds format", () => {
    expect(formatElapsed(HOUR + 5 * MINUTE + 9_400, "seconds")).toBe("1:05:09")
    expect(formatElapsed(0, "seconds")).toBe("0:00:00")
  })

  it("grows from the snapshot only while the timer runs", () => {
    const working = snapshot("working", { elapsedMs: HOUR, asOfMs: NOW })
    expect(liveElapsedMs(working, NOW + 2 * MINUTE)).toBe(HOUR + 2 * MINUTE)
    expect(liveElapsedMs(working, NOW - MINUTE)).toBe(HOUR)
    const stopping = snapshot("stopping", { elapsedMs: HOUR, asOfMs: NOW })
    expect(liveElapsedMs(stopping, NOW + 2 * MINUTE)).toBe(HOUR)
    expect(
      ["working", "verifyingEnd", "readyToFinish"].every((s) => timerRunning(s as never)),
    ).toBe(true)
    expect(timerRunning("idle") || timerRunning("starting") || timerRunning("stopping")).toBe(false)
  })

  it("counts while starting when the agent says so (time from the press)", () => {
    const starting = snapshot("starting", { elapsedMs: 30_000, asOfMs: NOW, counting: true })
    expect(counting(starting)).toBe(true)
    expect(liveElapsedMs(starting, NOW + MINUTE)).toBe(30_000 + MINUTE)
    // An agent before protocol 27 sends no `counting`: the state decides.
    expect(counting(snapshot("starting"))).toBe(false)
    expect(counting(snapshot("working"))).toBe(true)
  })

  it("counts the confirmation window down in whole seconds", () => {
    expect(secondsLeft(NOW + 5000, NOW)).toBe(5)
    expect(secondsLeft(NOW + 5000, NOW + 1)).toBe(5)
    expect(secondsLeft(NOW + 5000, NOW + 4001)).toBe(1)
    expect(secondsLeft(NOW + 5000, NOW + 5000)).toBe(0)
    expect(secondsLeft(NOW + 5000, NOW + 9000)).toBe(0)
  })

  it("ticks at the next minute boundary, or second with h:mm:ss", () => {
    expect(nextTickMs(HOUR + 20_000, "minutes")).toBe(40_000)
    expect(nextTickMs(HOUR, "minutes")).toBe(MINUTE)
    expect(nextTickMs(1_250, "seconds")).toBe(750)
  })
})

describe("verification contract", () => {
  it("needs a Boolean canFinish and text details", () => {
    expect(verificationIssue(workflow("w", "W"))).toBe("missingCanFinish")
    expect(
      verificationIssue(workflow("w", "W", { outputs: [{ key: "canFinish", kind: "text" }] })),
    ).toBe("canFinishNotBoolean")
    expect(
      verificationIssue(
        workflow("w", "W", {
          outputs: [
            { key: "canFinish", kind: "boolean" },
            { key: "details", kind: "integer" },
          ],
        }),
      ),
    ).toBe("detailsNotText")
    expect(
      verificationIssue(
        workflow("w", "W", {
          outputs: [
            { key: "canFinish", kind: "boolean" },
            { key: "details", kind: "text" },
          ],
        }),
      ),
    ).toBeNull()
  })

  it("accepts only inputs a session can fill", () => {
    expect(
      inputIssue(
        workflow("w", "W", {
          inputs: [
            { key: "sessionId", kind: "text", required: true },
            { key: "ticket", kind: "text", required: true, default: "X-1" },
            { key: "note", kind: "text" },
          ],
        }),
      ),
    ).toBeNull()
    expect(
      inputIssue(
        workflow("w", "W", {
          inputs: [{ key: "ticket", label: "Ticket", kind: "text", required: true }],
        }),
      ),
    ).toContain("“Ticket”")
  })
})

describe("key states", () => {
  const notice = (problem: Parameters<typeof noticeText>[0]["problem"]) => ({
    problem,
    message: "",
    atMs: NOW,
  })

  it("refine the machine state like the agent's keys", () => {
    expect(keyState(snapshot("working"))).toBe("working")
    expect(keyState(snapshot("working", { notices: [notice("needsReview")] }))).toBe("working")
    for (const problem of [
      "startFailed",
      "startInterrupted",
      "verificationFailed",
      "verificationInterrupted",
      "notReady",
    ] as const) {
      expect(keyState(snapshot("working", { notices: [notice(problem)] }))).toBe("failed")
    }
    expect(keyState(snapshot("working", { notices: [notice("approvalExpired")] }))).toBe("expired")
    expect(keyState(snapshot("working", { notices: [notice("approvalInvalidated")] }))).toBe(
      "expired",
    )
    const done = { session: "s-0", elapsedMs: HOUR, stoppedAtMs: NOW }
    expect(keyState(snapshot("idle", { completed: done }))).toBe("completed")
    expect(keyState(snapshot("idle"))).toBe("idle")
    expect(keyState(snapshot("readyToFinish"))).toBe("readyToFinish")
  })
})

describe("settings validation", () => {
  const check = workflow("check", "Check", { outputs: [{ key: "canFinish", kind: "boolean" }] })
  const plain = workflow("plain", "Plain")

  it("turns a valid form into settings", () => {
    const draft = { ...draftOf(settings()), verificationWorkflow: "check", approvalMinutes: "15" }
    expect(validateSettings(draft, [check, plain])).toEqual({
      settings: settings({ verificationWorkflow: "check", approvalTtlSeconds: 900 }),
      issues: {},
    })
  })

  it("saves only what the form edits, not the answer's profile and time", () => {
    const saved = settings({ profile: "profile-1", updatedAtMs: NOW, reviewGapSeconds: 1800 })
    expect(validateSettings(draftOf(saved), [check]).settings).toEqual(
      settings({ reviewGapSeconds: 1800 }),
    )
  })

  it("flags a verification workflow without a Boolean canFinish output", () => {
    const draft = { ...draftOf(settings()), verificationWorkflow: "plain" }
    const { settings: result, issues } = validateSettings(draft, [check, plain])
    expect(result).toBeNull()
    expect(issues.verificationWorkflow).toMatch(/canFinish/)
  })

  it("checks the confirmation window, and leaves it out for an older agent", () => {
    expect(hasConfirmationWindow(settings())).toBe(true)
    expect(hasConfirmationWindow(olderSettings())).toBe(false)
    const draft = {
      ...draftOf(settings()),
      confirmSeconds: "12",
      countFrom: "started" as const,
      verifyGesture: "doubleClick" as const,
    }
    expect(validateSettings(draft, [check]).settings).toEqual(
      settings({ confirmWindowMs: 12_000, countFrom: "started", verifyGesture: "doubleClick" }),
    )
    for (const bad of ["1", "61", "2.5", ""]) {
      const { settings: result, issues } = validateSettings({ ...draft, confirmSeconds: bad }, [
        check,
      ])
      expect(result).toBeNull()
      expect(issues.confirmSeconds).toBe("Enter whole seconds from 2 to 60.")
    }
    // An agent before protocol 27 would drop them: they are not sent.
    const older = draftOf(olderSettings())
    expect(older.confirmSeconds).toBe("5")
    expect(validateSettings({ ...older, confirmSeconds: "x" }, [check], false).settings).toEqual(
      olderSettings(),
    )
  })

  it("flags deleted workflows and out-of-range numbers", () => {
    const draft = {
      ...draftOf(settings()),
      startWorkflow: "gone",
      approvalMinutes: "0",
      reviewGapMinutes: "abc",
    }
    const { issues } = validateSettings(draft, [check])
    expect(Object.keys(issues).sort()).toEqual([
      "approvalMinutes",
      "reviewGapMinutes",
      "startWorkflow",
    ])
  })
})

it("says what a notice means and what to do", () => {
  expect(
    noticeText({ problem: "startFailed", message: "the step Open IDE failed", atMs: NOW }),
  ).toEqual({
    title: "The start workflow failed",
    detail:
      "The step Open IDE failed. The session and its time go on. Hold the key to retry the start, or click it to acknowledge.",
  })
})
