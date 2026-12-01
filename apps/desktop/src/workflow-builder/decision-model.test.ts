// The decision nodes' previews mirror the engine (graph/decision.rs,
// graph/url.rs), and the graph format follows `required_version`.
import { describe, expect, it } from "vitest"

import type { ActionInstance, DynamicSource, GraphNode, WorkflowGraph } from "@/lib/types"

import {
  encodeFragment,
  encodeSegment,
  previewOptions,
  previewUrl,
  privateDataOutput,
  sourceProblems,
  splitLine,
  validPointer,
} from "./decision-model"
import { DEFAULT_POLICY, outputPorts, requiredVersion, withRequiredVersion } from "./graph"

/** The task fixture of the acceptance scenarios (never production data). */
const TASKS = JSON.stringify({
  tasks: [
    { key: "BP-1255", summary: "Fix login" },
    { key: "BP-1256", summary: "Export report" },
    { key: "BP-1257", summary: "Update docs" },
  ],
})

const json: DynamicSource = {
  source: { type: "output", reference: { node: "list_tasks", output: "stdout" } },
  format: { type: "json", items: "/tasks" },
  map: { value: "/key", label: "/summary" },
}

const at = { x: 0, y: 0 }

describe("Dynamic Choice preview", () => {
  it("offers the three tasks of the fixture, as the engine reads them", () => {
    const preview = previewOptions(json, TASKS)
    expect(preview).toEqual({
      options: [
        { value: "BP-1255", label: "Fix login", description: "", group: "", metadata: {} },
        { value: "BP-1256", label: "Export report", description: "", group: "", metadata: {} },
        { value: "BP-1257", label: "Update docs", description: "", group: "", metadata: {} },
      ],
    })
  })

  it("reads delimited lines with a header, the last column taking the rest", () => {
    const lines: DynamicSource = {
      ...json,
      format: { type: "lines", skipLines: 1, delimiter: "pipe", columns: ["key", "summary"] },
      map: { value: "/key", label: "/summary" },
    }
    const preview = previewOptions(lines, "KEY|SUMMARY\nBP-1|Fix | login\n\nBP-2|Docs\n")
    expect(preview).toMatchObject({
      options: [
        { value: "BP-1", label: "Fix | login" },
        { value: "BP-2", label: "Docs" },
      ],
    })
    expect(splitLine("  a   b c  ", "whitespace", 2)).toEqual(["a", "b c"])
    expect(splitLine("a\tb\tc", "tab", 2)).toEqual(["a", "b\tc"])
  })

  it("says why there are no options with the engine's codes", () => {
    expect(previewOptions(json, "{not json")).toEqual({ error: "choice-invalid-json" })
    expect(previewOptions(json, JSON.stringify({ tasks: {} }))).toEqual({
      error: "choice-not-array",
    })
    expect(previewOptions(json, JSON.stringify({ tasks: [] }))).toEqual({ error: "choice-empty" })
    expect(previewOptions(json, JSON.stringify({ tasks: [{ key: "A" }] }))).toEqual({
      error: "choice-missing-field",
      index: 0,
      field: "label",
    })
    expect(
      previewOptions(
        json,
        JSON.stringify({
          tasks: [
            { key: "A", summary: "x" },
            { key: "A", summary: "y" },
          ],
        }),
      ),
    ).toEqual({ error: "choice-duplicate-value", index: 1 })
    // A value with a line break could add an argument: refused.
    expect(
      previewOptions(json, JSON.stringify({ tasks: [{ key: "A\nB", summary: "x" }] })),
    ).toEqual({ error: "choice-invalid-value", index: 0 })
    const many = {
      tasks: Array.from({ length: 201 }, (_, i) => ({ key: `K${String(i)}`, summary: "s" })),
    }
    expect(previewOptions(json, JSON.stringify(many))).toEqual({ error: "choice-too-many" })
    expect(previewOptions(json, "x".repeat(256 * 1024 + 1))).toEqual({
      error: "choice-source-too-large",
    })
  })

  it("shows labels as plain text and checks pointers and columns", () => {
    const preview = previewOptions(
      json,
      JSON.stringify({ tasks: [{ key: "A", summary: "<b>bold</b>\tnow" }] }),
    )
    expect(preview).toMatchObject({ options: [{ label: "<b>bold</b> now" }] })
    expect(validPointer("")).toBe(true)
    expect(validPointer("/tasks/0/key")).toBe(true)
    expect(validPointer("tasks")).toBe(false)
    expect(validPointer("/a~2b")).toBe(false)
    expect(sourceProblems({ ...json, map: { value: "key", label: "/summary" } })).toEqual(["value"])
    expect(
      sourceProblems({
        ...json,
        format: { type: "lines", delimiter: "tab", columns: ["key"] },
        map: { value: "/key", label: "/summary" },
      }),
    ).toEqual(["label"])
  })
})

describe("Build URL preview", () => {
  const base = "https://jira.example.test"

  it("encodes each part and keeps the base's origin", () => {
    expect(previewUrl(base, false, ["browse", "BP-1256"], [], undefined)).toEqual({
      url: "https://jira.example.test/browse/BP-1256",
    })
    // A value cannot add a slash, a host, a query or a fragment.
    expect(previewUrl(base, false, ["a/../b", "@evil.example", "x?y#z"], [], undefined)).toEqual({
      url: "https://jira.example.test/a%2F..%2Fb/@evil.example/x%3Fy%23z",
    })
    expect(encodeSegment("ż ł")).toBe("%C5%BC%20%C5%82")
    expect(previewUrl(base, false, [], [["jql", "key = BP-1 & x"]], undefined)).toEqual({
      url: "https://jira.example.test/?jql=key+%3D+BP-1+%26+x",
    })
  })

  it("writes the fragment as url's set_fragment does", () => {
    // Kept: `#`, `%`, brackets and the rest; encoded: space " < > ` and
    // non-ASCII; tabs and line breaks dropped; NUL encoded.
    expect(encodeFragment("a%20b#c[d]{e}|^")).toBe("a%20b#c[d]{e}|^")
    expect(encodeFragment(' "<>`ż')).toBe("%20%22%3C%3E%60%C5%BC")
    expect(encodeFragment("a\tb\nc\rd\u0000\u007f")).toBe("abcd%00%7F")
    // A lone surrogate cannot reach the engine; the preview does not throw.
    expect(encodeFragment("x\uD800")).toBe("x%EF%BF%BD")
    expect(previewUrl(base, false, ["browse"], [], "focus on")).toEqual({
      url: "https://jira.example.test/browse#focus%20on",
    })
  })

  it("refuses what the engine refuses", () => {
    expect(previewUrl("", false, [], [], undefined)).toEqual({ error: "url-base-invalid" })
    expect(previewUrl("http://jira.example.test", false, [], [], undefined)).toEqual({
      error: "url-scheme-not-allowed",
    })
    expect(previewUrl("http://jira.example.test", true, [], [], undefined)).toMatchObject({
      url: "http://jira.example.test/",
    })
    expect(previewUrl("https://u:p@jira.example.test", false, [], [], undefined)).toEqual({
      error: "url-base-invalid",
    })
    expect(previewUrl("javascript:alert(1)", true, [], [], undefined)).toEqual({
      error: "url-scheme-not-allowed",
    })
    expect(previewUrl(base, false, [".."], [], undefined)).toEqual({
      error: "url-segment-invalid",
    })
  })
})

describe("graph format", () => {
  const graph = (nodes: GraphNode[]): WorkflowGraph => ({
    version: 1,
    nodes: [{ id: "start", type: "trigger", position: at }, ...nodes],
    edges: [],
  })

  it("writes version 1 without format 2 constructs, and 2 with one", () => {
    expect(requiredVersion(graph([{ id: "w", type: "wait", minutes: 5, position: at }]))).toBe(1)
    expect(requiredVersion(graph([{ id: "w", type: "wait", position: at }]))).toBe(2)
    expect(requiredVersion(graph([{ id: "s", type: "stop", position: at }]))).toBe(1)
    expect(
      requiredVersion(graph([{ id: "s", type: "stop", outcome: "failed", position: at }])),
    ).toBe(2)
    const command: GraphNode = {
      id: "c",
      type: "command",
      command: { type: "template", template: "bonprix\ntasks\nlist" },
      policy: DEFAULT_POLICY,
      position: at,
    }
    expect(withRequiredVersion(graph([command])).version).toBe(2)
    const action: GraphNode = {
      id: "a",
      type: "action",
      action: "x",
      policy: { ...DEFAULT_POLICY, onError: "ask" },
      position: at,
    }
    expect(requiredVersion(graph([action]))).toBe(2)
  })

  it("gives the decision nodes their ports", () => {
    const choice: GraphNode = { id: "t", type: "dynamicChoice", prompt: "?", ...json, position: at }
    expect(outputPorts(choice)).toEqual(["out", "empty", "error"])
    expect(outputPorts({ type: "waitEvent", source: "x" })).toEqual(["out", "timeout"])
    expect(outputPorts({ type: "checklist", items: [], deadlineMinutes: 30 })).toEqual([
      "out",
      "overdue",
    ])
    expect(
      outputPorts({
        type: "question",
        prompt: "?",
        answer: { type: "yesNo" },
        required: false,
      }),
    ).toEqual(["true", "false", "skipped"])
    expect(outputPorts({ type: "buildUrl", base: { type: "template", template: "" } })).toEqual([
      "out",
      "error",
    ])
  })
})

describe("private data a Choice may show", () => {
  const action = (id: string, actionType: string): ActionInstance => ({
    id,
    name: id,
    actionType,
    parameters: {},
  })
  const actions = [
    action("a-http", "http.request"),
    action("a-run", "system.run-command"),
    action("a-plugin", "acme.fetch"),
  ]
  const graph: WorkflowGraph = {
    version: 2,
    nodes: [
      { id: "start", type: "trigger", position: at },
      {
        id: "run",
        type: "command",
        command: { type: "template", template: "bonprix" },
        policy: DEFAULT_POLICY,
        position: at,
      },
      { id: "http", type: "action", action: "a-http", policy: DEFAULT_POLICY, position: at },
      { id: "legacy", type: "action", action: "a-run", policy: DEFAULT_POLICY, position: at },
      { id: "plugin", type: "action", action: "a-plugin", policy: DEFAULT_POLICY, position: at },
      {
        id: "ask",
        type: "question",
        prompt: "Token?",
        answer: { type: "text", sensitive: true },
        position: at,
      },
    ],
    edges: [],
  }
  const is = (node: string, output: string) => privateDataOutput(graph, actions, { node, output })

  it("is a command's output, an HTTP body or extracted value, a legacy run's output", () => {
    expect(is("run", "stdout")).toBe(true)
    expect(is("run", "stderr")).toBe(true)
    expect(is("http", "body")).toBe(true)
    expect(is("http", "value")).toBe(true)
    expect(is("legacy", "stdout")).toBe(true)
    expect(is("legacy", "stderr")).toBe(true)
  })

  it("is never a secret: an answer, a plugin's output, another output", () => {
    expect(is("ask", "answer")).toBe(false)
    expect(is("plugin", "body")).toBe(false)
    expect(is("http", "headers")).toBe(false)
    expect(is("run", "exitCode")).toBe(false)
    expect(is("missing", "stdout")).toBe(false)
  })
})
