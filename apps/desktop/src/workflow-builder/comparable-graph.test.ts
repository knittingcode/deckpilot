// `comparableGraph`: a graph and the agent's copy of it are the same when
// they differ only where serde leaves a field out or fills it in
// (crates/deckpilot-core/src/graph/, `skip_serializing_if` and
// `#[serde(default)]`); a real change still counts.
import { describe, expect, it } from "vitest"

import type { ActionType, GraphNode, GraphNodeKind, WorkflowGraph } from "@/lib/types"

import { DEFAULT_POLICY, comparableGraph } from "./graph"
import {
  storedInput,
  storedOutput,
  storedStates,
  storedTrigger,
  storedVariable,
} from "./stored-form"

const run: ActionType = {
  id: "test.run",
  name: "Run",
  description: "",
  category: "General",
  requiresProject: false,
  parameters: [
    { key: "program", label: "Program", kind: { type: "text", multiline: false }, required: false },
  ],
}
const lookup = {
  actions: [
    {
      id: "a-run",
      name: "Run",
      actionType: run.id,
      parameters: {},
      description: "",
      icon: null,
      label: null,
    },
  ],
  types: [run],
}

const template = (text: string) => ({ type: "template" as const, template: text })

function graphOf(kind: GraphNodeKind, extra: Partial<GraphNode> = {}): WorkflowGraph {
  return {
    version: 2,
    nodes: [
      { id: "start", type: "trigger", position: { x: 0, y: 0 } },
      { id: "n", position: { x: 100, y: 0 }, ...kind, ...extra } as GraphNode,
    ],
    edges: [{ from: "start", port: "out", to: "n" }],
  }
}

const same = (a: WorkflowGraph, b: WorkflowGraph) =>
  comparableGraph(a, lookup) === comparableGraph(b, lookup)

describe("comparableGraph", () => {
  // As the editor writes it, then as the agent gives it back.
  const equivalent: [string, GraphNodeKind, GraphNodeKind][] = [
    [
      "a Set variable node without values",
      { type: "setVariable", values: {} },
      { type: "setVariable" },
    ],
    ["an Output node without values", { type: "output", values: {} }, { type: "output" }],
    [
      "a Sub-workflow node without inputs",
      { type: "call", workflow: "w2", inputs: {}, policy: DEFAULT_POLICY },
      { type: "call", workflow: "w2", policy: DEFAULT_POLICY },
    ],
    [
      "a Wait for event node without fields to match",
      { type: "waitEvent", source: "calls.meetingEnded", match: {} },
      { type: "waitEvent", source: "calls.meetingEnded" },
    ],
    [
      "an action node without overrides or mappings",
      { type: "action", action: "a-run", overrides: {}, mappings: {}, policy: DEFAULT_POLICY },
      { type: "action", action: "a-run", policy: DEFAULT_POLICY },
    ],
    [
      "an action node's values in another key order",
      {
        type: "action",
        action: "a-run",
        overrides: {
          program: { type: "text", value: "x" },
          arguments: { type: "text", value: "" },
        },
        mappings: { z: template("1"), a: template("2") },
        policy: DEFAULT_POLICY,
      },
      {
        type: "action",
        action: "a-run",
        overrides: {
          arguments: { type: "text", value: "" },
          program: { type: "text", value: "x" },
        },
        mappings: { a: template("2"), z: template("1") },
        policy: DEFAULT_POLICY,
      },
    ],
    [
      "a mapping's default left unset",
      {
        type: "setVariable",
        values: { count: { type: "variable", reference: "shared.n", default: undefined } },
      },
      { type: "setVariable", values: { count: { type: "variable", reference: "shared.n" } } },
    ],
    [
      "a policy's timeout left unset",
      { type: "action", action: "a-run", policy: { ...DEFAULT_POLICY, timeoutMs: undefined } },
      { type: "action", action: "a-run", policy: DEFAULT_POLICY },
    ],
    [
      "an End node that succeeds",
      { type: "stop", outcome: "succeeded", message: "" },
      { type: "stop" },
    ],
    ["a Wait for user", { type: "wait", minutes: undefined }, { type: "wait" }],
    [
      "a required question with its defaults",
      {
        type: "question",
        prompt: "Name?",
        description: "",
        required: true,
        answer: { type: "text", multiline: false, sensitive: false },
      },
      { type: "question", prompt: "Name?", answer: { type: "text", minLength: 0 } },
    ],
    [
      "a choice question with its defaults",
      {
        type: "question",
        prompt: "Which?",
        answer: { type: "choice", options: [], fromProjects: true, multiple: false, branch: false },
      },
      { type: "question", prompt: "Which?", answer: { type: "choice", fromProjects: true } },
    ],
    [
      "a checklist with its defaults",
      {
        type: "checklist",
        title: "",
        items: [{ key: "a", label: "A", optional: false }],
      },
      {
        type: "checklist",
        items: [{ key: "a", label: "A" }],
        completion: { type: "allRequired" },
        autoContinue: true,
      },
    ],
    [
      "a Dynamic Choice with its defaults",
      {
        type: "dynamicChoice",
        prompt: "Pick",
        description: "",
        multiple: false,
        showsSensitiveSource: false,
        source: { type: "variable", reference: "shared.list" },
        format: { type: "json" },
        map: { value: "/id", label: "/name", metadata: {} },
      },
      {
        type: "dynamicChoice",
        prompt: "Pick",
        source: { type: "variable", reference: "shared.list" },
        format: { type: "json", items: "" },
        map: { value: "/id", label: "/name" },
      },
    ],
    [
      "a Run Command node with its defaults",
      { type: "command", command: template("ls"), acceptExitCodes: [], policy: DEFAULT_POLICY },
      { type: "command", command: template("ls"), policy: DEFAULT_POLICY },
    ],
    [
      "a Build URL node with its defaults",
      { type: "buildUrl", base: template("https://x"), path: [], query: [], allowHttp: false },
      { type: "buildUrl", base: template("https://x") },
    ],
  ]

  it.each(equivalent)("is the same for %s", (_name, edited, stored) => {
    expect(same(graphOf(edited), graphOf(stored))).toBe(true)
  })

  it("is the same without a node label", () => {
    const edited = graphOf({ type: "delay", ms: 1 }, { label: "" })
    const stored = graphOf({ type: "delay", ms: 1 })
    expect(same(edited, stored)).toBe(true)
  })

  // A real change is a change.
  const changed: [string, GraphNodeKind, GraphNodeKind][] = [
    [
      "an action node's overrides",
      {
        type: "action",
        action: "a-run",
        overrides: { program: { type: "text", value: "/bin/true" } },
        policy: DEFAULT_POLICY,
      },
      {
        type: "action",
        action: "a-run",
        overrides: { program: { type: "text", value: "/bin/false" } },
        policy: DEFAULT_POLICY,
      },
    ],
    [
      "an override of an empty text, against none",
      {
        type: "action",
        action: "a-run",
        overrides: { program: { type: "text", value: "" } },
        policy: DEFAULT_POLICY,
      },
      { type: "action", action: "a-run", policy: DEFAULT_POLICY },
    ],
    [
      "an action node's mappings",
      {
        type: "action",
        action: "a-run",
        mappings: { program: template("a") },
        policy: DEFAULT_POLICY,
      },
      {
        type: "action",
        action: "a-run",
        mappings: { program: template("b") },
        policy: DEFAULT_POLICY,
      },
    ],
    [
      "a mapping added",
      { type: "action", action: "a-run", mappings: {}, policy: DEFAULT_POLICY },
      {
        type: "action",
        action: "a-run",
        mappings: { program: template("") },
        policy: DEFAULT_POLICY,
      },
    ],
    [
      "a Set variable node's values",
      { type: "setVariable", values: { count: template("1") } },
      { type: "setVariable", values: { count: template("2") } },
    ],
    [
      "a value added to a Set variable node",
      { type: "setVariable", values: {} },
      { type: "setVariable", values: { count: template("1") } },
    ],
    [
      "an Output node's values",
      { type: "output", values: { result: template("a") } },
      { type: "output", values: { other: template("a") } },
    ],
    [
      "a Sub-workflow node's inputs",
      { type: "call", workflow: "w2", inputs: { x: template("1") }, policy: DEFAULT_POLICY },
      { type: "call", workflow: "w2", inputs: {}, policy: DEFAULT_POLICY },
    ],
    [
      "a Wait for event node's fields to match",
      { type: "waitEvent", source: "calls.meetingEnded", match: { room: "a" } },
      { type: "waitEvent", source: "calls.meetingEnded" },
    ],
    [
      "a mapping's default",
      { type: "setVariable", values: { n: { type: "variable", reference: "shared.n" } } },
      {
        type: "setVariable",
        values: {
          n: { type: "variable", reference: "shared.n", default: { type: "integer", value: 0 } },
        },
      },
    ],
    [
      "a question that may be skipped",
      { type: "question", prompt: "Name?", answer: { type: "yesNo" }, required: false },
      { type: "question", prompt: "Name?", answer: { type: "yesNo" } },
    ],
    ["an End node that fails", { type: "stop", outcome: "failed" }, { type: "stop" }],
    [
      "a checklist that waits for Continue",
      { type: "checklist", items: [], autoContinue: false },
      { type: "checklist", items: [] },
    ],
  ]

  it.each(changed)("tells a change of %s", (_name, before, after) => {
    expect(same(graphOf(before), graphOf(after))).toBe(false)
  })

  it("tells a change of a node label", () => {
    expect(
      same(
        graphOf({ type: "delay", ms: 1 }, { label: "Pause" }),
        graphOf({ type: "delay", ms: 1 }),
      ),
    ).toBe(false)
  })
})

describe("a workflow's other parts as stored", () => {
  it("leave out what the agent leaves out, and keep what it keeps", () => {
    expect(
      storedInput({ key: "a", label: "", kind: "text", required: false, sensitive: false }),
    ).toEqual({ key: "a", kind: "text" })
    expect(storedInput({ key: "a", kind: "text", required: true, default: "" })).toEqual({
      key: "a",
      kind: "text",
      required: true,
      default: "",
    })
    expect(storedOutput({ key: "o", label: "", kind: "text", sensitive: false })).toEqual({
      key: "o",
      kind: "text",
    })
    expect(storedVariable({ key: "v", label: "", kind: "text", sensitive: false })).toEqual({
      key: "v",
      kind: "text",
    })
    expect(storedTrigger({ type: "event", source: "calls.meetingEnded", inputs: {} })).toEqual({
      type: "event",
      source: "calls.meetingEnded",
    })
    expect(
      storedStates({
        initial: "open",
        states: [{ key: "open", label: "Open", terminal: false }],
        transitions: [],
        onEnter: {},
        onExit: {},
      }),
    ).toEqual({ initial: "open", states: [{ key: "open", label: "Open" }] })
  })
})
