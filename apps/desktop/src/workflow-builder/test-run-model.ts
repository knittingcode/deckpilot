import type { LiveExecution } from "@/lib/executions"
import type { ActionEffect, NodeReport, TestMock, WorkflowGraph, WorkflowTest } from "@/lib/types"

import { type Lookup, actionOf, describeNode } from "./describe"
import { MASK } from "./paused-run-model"

// What test mode decides (decision 8), apart from how it looks
// (test-run-panel.tsx, mock-editor.tsx).

/**
 * A node a test run can give a mock result instead of running it
 * (decision 8): every Run Command node, and every action. Nodes whose
 * effect is not read-only are mocked by default; read-only actions run for
 * real unless the user mocks them too.
 */
export interface MockTarget {
  node: string
  title: string
  command: boolean
  effect: ActionEffect
  /** The outputs the node declares (a command: exit code, stdout, stderr). */
  outputs: { key: string; label: string; sensitive?: boolean }[]
}

/** What the user set for one node's mock. */
export interface MockDraft {
  enabled: boolean
  exitCode: string
  outputs: Record<string, string>
  fail: string
}

/** The outputs of a Run Command node (`graph::command`); stdout and stderr are sensitive. */
const COMMAND_OUTPUTS = [
  { key: "stdout", label: "stdout", sensitive: true },
  { key: "stderr", label: "stderr", sensitive: true },
]

/** The nodes of `graph` a test run can mock, in graph order. */
export function mockTargets(graph: WorkflowGraph, lookup: Lookup): MockTarget[] {
  const targets: MockTarget[] = []
  for (const node of graph.nodes) {
    // `command` is a node of graph format 2 (protocol 26).
    if ((node.type as string) === "command") {
      targets.push({
        node: node.id,
        title: node.label?.trim() || node.id,
        command: true,
        effect: "modifies",
        outputs: COMMAND_OUTPUTS,
      })
    } else if (node.type === "action") {
      const { type } = actionOf(node, lookup)
      targets.push({
        node: node.id,
        title: describeNode(node, lookup).title,
        command: false,
        effect: type?.node?.effect ?? "readOnly",
        outputs: (type?.node?.outputs ?? []).map(({ key, label, sensitive }) => ({
          key,
          label,
          sensitive,
        })),
      })
    }
  }
  return targets
}

/** The starting mock of a node: on for anything that opens or changes something. */
export function initialMock(target: MockTarget): MockDraft {
  return { enabled: target.effect !== "readOnly", exitCode: "0", outputs: {}, fail: "" }
}

/** A draft as the engine's mock (`graph::test_mode::Mock`); `null` when off. */
export function toMock(target: MockTarget, draft: MockDraft): TestMock | null {
  if (!draft.enabled) return null
  const mock: TestMock = {}
  const outputs = Object.fromEntries(
    Object.entries(draft.outputs).filter(([key]) => target.outputs.some((o) => o.key === key)),
  )
  if (Object.keys(outputs).length > 0) mock.outputs = outputs
  if (target.command) {
    const code = Number.parseInt(draft.exitCode, 10)
    if (Number.isFinite(code)) mock.exitCode = code
  }
  if (draft.fail.trim()) mock.fail = draft.fail.trim()
  return mock
}

/** The report message of a mocked node and of a node a test skipped (`graph::executor`). */
export const MOCKED = "mocked (test)"
export const SKIPPED = "skipped (test)"

/** Output keys that hold data the run must not show (a command's streams, a response body). */
const SENSITIVE_KEYS = new Set(["stdout", "stderr", "body"])

/** Which definition a test run uses. */
export type Source = { type: "draft" } | { type: "revision"; revision: number }

/**
 * The test run as `startWorkflowTest` sends it: mocks of the nodes the user
 * kept mocked, and real side effects only when the user allowed them for
 * this run (off by default).
 */
export function buildTest(
  workflow: string,
  source: Source,
  targets: MockTarget[],
  drafts: Record<string, MockDraft>,
  allowSideEffects: boolean,
  inputs: Record<string, string>,
): WorkflowTest {
  const mocks: Record<string, TestMock> = {}
  for (const target of targets) {
    const mock = toMock(target, drafts[target.node] ?? initialMock(target))
    if (mock) mocks[target.node] = mock
  }
  const given = Object.fromEntries(Object.entries(inputs).filter(([, v]) => v !== ""))
  return {
    workflow,
    source,
    ...(Object.keys(given).length > 0 ? { inputs: given } : {}),
    mode: {
      ...(Object.keys(mocks).length > 0 ? { mocks } : {}),
      ...(allowSideEffects ? { allowSideEffects: true } : {}),
    },
  }
}

/**
 * A node's values as a test run shows them: anything declared sensitive,
 * a command's streams and a response body are masked, even when a value
 * came along (the agent keeps only declared, non-sensitive outputs).
 */
export function shownValues(
  report: NodeReport,
  sensitive: (node: string, key: string) => boolean,
): [string, string][] {
  return Object.entries(report.output ?? {}).map(([key, value]) => [
    key,
    SENSITIVE_KEYS.has(key) || sensitive(report.node, key) ? MASK : value,
  ])
}

/** The path a run took: its nodes in the order they started, those a test skipped flagged. */
export function testPath(run: Pick<LiveExecution, "nodes">): NodeReport[] {
  return [...run.nodes]
    .filter((r) => r.status !== "skipped" || r.message === SKIPPED)
    .sort((a, b) => a.startedMs - b.startedMs)
}

/**
 * One entry of `listWorkflowRevisions` as runs and tests read it (the
 * editor's `WorkflowRevision`, `deckpilot_ipc::workflows::WorkflowRevisionInfo`).
 */
export interface RevisionEntry {
  revision: number
  state: "published" | "draft"
  head?: boolean
}

/** What a workflow's revisions say for runs and tests. */
export interface RevisionsInfo {
  /** The published revision new runs start on. */
  head?: number
  /** The workflow has a draft. */
  draft: boolean
}

/**
 * What the workflow's revisions say for runs and tests: the head (the
 * revision new runs start on) and whether a draft exists. The agent
 * answers `listWorkflowRevisions` with every revision, the head flagged.
 */
export function revisionsSummary(revisions: RevisionEntry[]): RevisionsInfo {
  const head = revisions.find((r) => r.head === true && r.state === "published")?.revision
  return {
    ...(head !== undefined ? { head } : {}),
    draft: revisions.some((r) => r.state === "draft"),
  }
}

/** The definition a test run uses by default: the head, else the draft. */
export function defaultSource(revisions: RevisionsInfo): Source | null {
  if (revisions.head !== undefined) return { type: "revision", revision: revisions.head }
  return revisions.draft ? { type: "draft" } : null
}
