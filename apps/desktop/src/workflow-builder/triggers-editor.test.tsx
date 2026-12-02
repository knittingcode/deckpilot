// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/react"
import { useState } from "react"
import userEvent from "@testing-library/user-event"
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest"

import { pluginModules } from "@/lib/plugin-actions"
import type { GraphNode, WorkflowInput, WorkflowTrigger } from "@/lib/types"
import { installDomStubs } from "@/test/dom"
import { projectsPlugin } from "@/test/first-party"
import { renderWithApp } from "@/test/render"

import { describeNode } from "./describe"
import {
  describeTrigger,
  fieldAvailable,
  fieldFits,
  triggerText,
  triggersSummary,
} from "./trigger-model"
import { TriggersEditor } from "./triggers-editor"

const inputs: WorkflowInput[] = [
  { key: "serial", label: "Serial", kind: "text", required: true },
  { key: "count", kind: "integer", default: "2" },
]

function Harness({
  initial,
  onChange,
}: {
  initial: WorkflowTrigger[]
  onChange: (triggers: WorkflowTrigger[], paused: boolean) => void
}) {
  const [triggers, setTriggers] = useState(initial)
  const [paused, setPaused] = useState(false)
  return (
    <TriggersEditor
      triggers={triggers}
      paused={paused}
      inputs={inputs}
      onTriggers={(next) => {
        setTriggers(next)
        onChange(next, paused)
      }}
      onPaused={(next) => {
        setPaused(next)
        onChange(triggers, next)
      }}
    />
  )
}

describe("triggers editor", () => {
  afterEach(cleanup)

  it("shows an event trigger of a source this build does not report, with its inputs and runs", () => {
    const event: WorkflowTrigger = {
      type: "event",
      source: "calls.callEnded",
      inputs: { serial: { type: "event", field: "eventId" } },
    }
    let changed: WorkflowTrigger[] | undefined
    render(
      <Harness
        initial={[event]}
        onChange={(t) => {
          changed = t
        }}
      />,
    )
    expect(screen.getAllByText("Event calls.callEnded").length).toBeGreaterThan(0)
    // Not reported by this build: said so, and no de-duplication promised.
    expect(
      screen.getByText(
        "This build does not report this event; the trigger does not start the workflow.",
      ),
    ).toBeTruthy()
    expect(screen.queryByText(/same occurrence starts the workflow once/)).toBeNull()
    expect(describeTrigger(event)).toBe("Event calls.callEnded")
    expect(triggersSummary([event])).toBe("Event calls.callEnded")
    expect(fieldAvailable("eventId", event)).toBe(true)
    expect(fieldAvailable("deviceId", event)).toBe(false)
    expect(fieldAvailable("eventId", { type: "lifecycle", event: "deviceConnected" })).toBe(false)
    expect(triggerText({ trigger: "event", triggerDetail: "calls.callEnded" })).toContain(
      "calls.callEnded",
    )
    // Nothing is changed by showing it.
    expect(changed).toBeUndefined()
  })

  it("adds schedules and events, edits them and pauses them", () => {
    let triggers: WorkflowTrigger[] = []
    let paused = false
    render(
      <Harness
        initial={[]}
        onChange={(t, p) => {
          triggers = t
          paused = p
        }}
      />,
    )
    fireEvent.click(screen.getByRole("button", { name: /Schedule/ }))
    expect(triggers).toEqual([{ type: "schedule", schedule: { every: "interval", minutes: 15 } }])
    fireEvent.change(screen.getByLabelText("Trigger 1 minutes"), { target: { value: "5" } })
    expect(screen.getByRole("group", { name: "Trigger 1: Every 5 minutes" })).toBeTruthy()
    // The required input says it needs a value.
    expect(screen.getByText("Needs a value.")).toBeTruthy()

    fireEvent.click(screen.getByRole("button", { name: /Event/ }))
    expect(triggers[1]).toEqual({ type: "lifecycle", event: "deviceConnected" })
    expect(screen.getByRole("group", { name: "Trigger 2: Stream Deck connected" })).toBeTruthy()

    fireEvent.click(screen.getByRole("switch"))
    expect(paused).toBe(true)
    fireEvent.click(screen.getByRole("button", { name: "Remove trigger 1" }))
    expect(triggers).toHaveLength(1)
  })

  it("edits weekdays of a weekly schedule in week order", () => {
    let triggers: WorkflowTrigger[] = []
    render(
      <Harness
        initial={[{ type: "schedule", schedule: { every: "weekly", days: ["wed"], at: "08:30" } }]}
        onChange={(t) => (triggers = t)}
      />,
    )
    fireEvent.click(screen.getByRole("button", { name: "Mon" }))
    expect(triggers[0]).toMatchObject({ schedule: { days: ["mon", "wed"] } })
    fireEvent.change(screen.getByLabelText("Trigger 1 time"), { target: { value: "07:15" } })
    expect(describeTrigger(triggers[0] as WorkflowTrigger)).toBe("Mon, Wed at 07:15")
  })

  it("offers the manual Meeting ended event and says nothing detects a meeting's end", () => {
    render(
      <Harness initial={[{ type: "event", source: "calls.meetingEnded" }]} onChange={() => {}} />,
    )
    expect(
      screen.getByRole("group", { name: "Trigger 1: Meeting ended (manual key)" }),
    ).toBeTruthy()
    const hint = screen.getByText(/never detects the end of a meeting by itself/)
    expect(hint.textContent).not.toMatch(/Teams|Zoom|microphone/)
    // Reported by this build: the de-duplication applies.
    expect(screen.getByText(/same occurrence starts the workflow once within 10 min/)).toBeTruthy()
    expect(screen.queryByText(/does not report this event/)).toBeNull()
  })
})

describe("triggers editor without the Projects plugin", () => {
  beforeAll(installDomStubs)
  afterEach(() => {
    cleanup()
    vi.unstubAllEnvs()
  })

  it("offers project events and fields only while the plugin is on", async () => {
    vi.stubEnv("VITE_DECKPILOT_PLUGINS", "1")
    const user = userEvent.setup()
    const initial: WorkflowTrigger[] = [{ type: "lifecycle", event: "agentStarted" }]
    const ui = <Harness initial={initial} onChange={() => undefined} />
    const { rerender, context } = renderWithApp(ui, { pluginModules: [] })
    await user.click(screen.getByRole("combobox", { name: /Trigger 1 event/ }))
    expect(screen.queryByRole("option", { name: "Active project changed" })).toBeNull()
    expect(screen.getByRole("option", { name: "Stream Deck connected" })).toBeTruthy()
    await user.keyboard("{Escape}")
    await user.click(screen.getByRole("combobox", { name: "Trigger 1 Serial value" }))
    expect(screen.queryByRole("option", { name: /project/i })).toBeNull()
    await user.keyboard("{Escape}")

    rerender(ui, { ...context, pluginModules: pluginModules([projectsPlugin()]) })
    await user.click(screen.getByRole("combobox", { name: /Trigger 1 event/ }))
    expect(screen.getByRole("option", { name: "Active project changed" })).toBeTruthy()
  })

  it("keeps a saved project event shown while the plugin is off", async () => {
    vi.stubEnv("VITE_DECKPILOT_PLUGINS", "1")
    const user = userEvent.setup()
    renderWithApp(
      <Harness
        initial={[{ type: "lifecycle", event: "projectChanged" }]}
        onChange={() => undefined}
      />,
      { pluginModules: [] },
    )
    await user.click(screen.getByRole("combobox", { name: /Trigger 1 event/ }))
    expect(screen.getByRole("option", { name: "Active project changed" })).toBeTruthy()
  })
})

describe("trigger model", () => {
  const connected: WorkflowTrigger = { type: "lifecycle", event: "deviceConnected" }
  const daily: WorkflowTrigger = { type: "schedule", schedule: { every: "daily", at: "09:00" } }

  it("offers only the event fields a trigger has, of a fitting kind", () => {
    expect(fieldAvailable("deviceId", connected)).toBe(true)
    expect(fieldAvailable("deviceId", daily)).toBe(false)
    expect(fieldAvailable("previousProjectKey", connected)).toBe(false)
    expect(fieldAvailable("firedAt", daily)).toBe(true)
    expect(fieldFits("projectKey", "text")).toBe(true)
    expect(fieldFits("deviceId", "integer")).toBe(false)
    expect(fieldFits("projectKey", "projectKey")).toBe(true)
    const manual: WorkflowTrigger = { type: "event", source: "calls.meetingEnded" }
    expect(fieldAvailable("eventId", manual)).toBe(true)
    expect(fieldAvailable("deviceId", manual)).toBe(false)
    expect(fieldAvailable("eventId", connected)).toBe(false)
    expect(describeTrigger({ type: "event", source: "other.unknown" })).toBe("Event other.unknown")
    expect(triggerText({ trigger: "event", triggerDetail: "calls.meetingEnded" })).toBe(
      "Started by an event (Meeting ended (manual key))",
    )
  })

  it("summarizes triggers on the start node and in run history", () => {
    expect(triggersSummary([daily, connected])).toBe("Daily at 09:00 · Stream Deck connected")
    expect(triggersSummary([daily], true)).toBe("Paused · Daily at 09:00")
    const start: GraphNode = { id: "start", type: "trigger", position: { x: 0, y: 0 } }
    const lookup = { actions: [], types: [], workflows: [], projects: [], triggers: [daily] }
    expect(describeNode(start, lookup)).toEqual({ title: "Start", detail: "Daily at 09:00" })
    expect(triggerText({ trigger: "schedule", triggerDetail: "every 15 min" })).toBe(
      "Started by a schedule (every 15 min)",
    )
    expect(triggerText({ trigger: "other" })).toBe("Started automatically")
  })
})
