import { FlaskConical, TriangleAlert } from "lucide-react"
import { useMemo, useState } from "react"

import { Button } from "@/components/ui/button"
import { Input } from "@/components/ui/input"
import { Label } from "@/components/ui/label"
import { Switch } from "@/components/ui/switch"
import { useTranslation } from "@/i18n"
import { api, errorMessage } from "@/lib/api"
import type { LiveExecution } from "@/lib/executions"
import type {
  ExecutionSummary,
  NodeReport,
  TestMock,
  Workflow,
  WorkflowGraph,
  WorkflowTest,
} from "@/lib/types"

import type { Lookup } from "./describe"
import {
  type MockDraft,
  type MockTarget,
  MockEditor,
  initialMock,
  mockTargets,
  toMock,
} from "./mock-editor"
import { MASK } from "./run-transcript"

/** The report message of a mocked node and of a node a test skipped (`graph::executor`). */
const MOCKED = "mocked (test)"
const SKIPPED = "skipped (test)"

/** Output keys that hold data the run must not show (a command's streams, a response body). */
const SENSITIVE_KEYS = new Set(["stdout", "stderr", "body"])

/** Which definition a test run uses. */
type Source = { type: "draft" } | { type: "revision"; revision: number }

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
 * Test mode (decision 8) in the workflow panel: mock results per Run
 * Command and action node, a per-run switch for real side effects (off by
 * default), and the path the test took with the values per step, masked
 * where sensitive. A test run only ever goes through `startWorkflowTest`.
 */
export function TestRunPanel({
  profileId,
  workflow,
  graph,
  lookup,
  headRevision,
  blocked,
  run,
  title,
  sensitive,
  onStarted,
}: {
  profileId: string
  workflow: Workflow
  graph: WorkflowGraph
  lookup: Lookup
  /** The workflow's current revision, when the agent said. */
  headRevision?: number
  /** Why no run can start now (as for Run); `null` when one can. */
  blocked: string | null
  /** The newest test run of this workflow, when there is one. */
  run?: LiveExecution
  title: (node: string) => string
  /** Whether a node's output is declared sensitive. */
  sensitive: (node: string, key: string) => boolean
  onStarted: (execution: ExecutionSummary) => void
}) {
  const { t } = useTranslation()
  const [open, setOpen] = useState(false)
  const targets = useMemo(() => mockTargets(graph, lookup), [graph, lookup])
  const [drafts, setDrafts] = useState<Record<string, MockDraft>>({})
  const [allowSideEffects, setAllowSideEffects] = useState(false)
  const [useDraft, setUseDraft] = useState(headRevision === undefined)
  const [inputs, setInputs] = useState<Record<string, string>>({})
  const [starting, setStarting] = useState(false)
  const [problem, setProblem] = useState<string | null>(null)
  const source: Source =
    useDraft || headRevision === undefined
      ? { type: "draft" }
      : { type: "revision", revision: headRevision }
  const start = () => {
    setStarting(true)
    setProblem(null)
    api
      .startWorkflowTest(
        profileId,
        buildTest(workflow.id, source, targets, drafts, allowSideEffects, inputs),
      )
      .then(onStarted, (e: unknown) => {
        setProblem(errorMessage(e))
      })
      .finally(() => {
        setStarting(false)
      })
  }
  return (
    <section className="grid gap-2 border-t px-4 py-3" aria-label={t("runs:test.title")}>
      <div className="flex items-center gap-2">
        <h3 className="flex flex-1 items-center gap-1.5 text-xs font-medium text-muted-foreground uppercase">
          <FlaskConical className="size-3.5" aria-hidden />
          {t("runs:test.title")}
        </h3>
        <Button
          variant="ghost"
          size="sm"
          className="h-6 px-1.5 text-xs"
          aria-expanded={open}
          onClick={() => {
            setOpen((o) => !o)
          }}
        >
          {open ? t("runs:test.hide") : t("runs:test.setUp")}
        </Button>
      </div>
      {open && (
        <div className="grid gap-2">
          <p className="text-xs text-muted-foreground">{t("runs:test.description")}</p>
          <div className="grid gap-1" role="radiogroup" aria-label={t("runs:test.source")}>
            <span className="text-xs font-medium">{t("runs:test.source")}</span>
            <label className="flex items-center gap-2 text-xs">
              <input
                type="radio"
                name={`test-source-${workflow.id}`}
                className="accent-primary"
                checked={!useDraft && headRevision !== undefined}
                disabled={headRevision === undefined}
                onChange={() => {
                  setUseDraft(false)
                }}
              />
              {headRevision === undefined
                ? t("runs:test.sourceHeadUnknown")
                : t("runs:test.sourceHead", { revision: headRevision })}
            </label>
            <label className="flex items-center gap-2 text-xs">
              <input
                type="radio"
                name={`test-source-${workflow.id}`}
                className="accent-primary"
                checked={useDraft || headRevision === undefined}
                onChange={() => {
                  setUseDraft(true)
                }}
              />
              {t("runs:test.sourceDraft")}
            </label>
          </div>
          {(workflow.inputs ?? []).length > 0 && (
            <div className="grid gap-1">
              <span className="text-xs font-medium">{t("runs:test.inputs")}</span>
              {(workflow.inputs ?? []).map((input) => (
                <div key={input.key} className="grid gap-0.5">
                  <Label htmlFor={`test-input-${input.key}`} className="text-xs">
                    {input.label || input.key}
                  </Label>
                  <Input
                    id={`test-input-${input.key}`}
                    type={input.sensitive ? "password" : "text"}
                    className="h-7 text-xs"
                    placeholder={input.default}
                    value={inputs[input.key] ?? ""}
                    onChange={(e) => {
                      setInputs((current) => ({ ...current, [input.key]: e.target.value }))
                    }}
                  />
                </div>
              ))}
            </div>
          )}
          <div className="grid gap-1">
            <span className="text-xs font-medium">{t("runs:test.mocks")}</span>
            {targets.length === 0 ? (
              <p className="text-xs text-muted-foreground">{t("runs:test.noMocks")}</p>
            ) : (
              targets.map((target) => (
                <MockEditor
                  key={target.node}
                  target={target}
                  draft={drafts[target.node] ?? initialMock(target)}
                  onChange={(draft) => {
                    setDrafts((current) => ({ ...current, [target.node]: draft }))
                  }}
                />
              ))
            )}
          </div>
          <div className="grid gap-1 rounded-md border px-2.5 py-2">
            <div className="flex items-center gap-2">
              <Switch
                id={`test-effects-${workflow.id}`}
                checked={allowSideEffects}
                onCheckedChange={setAllowSideEffects}
              />
              <Label htmlFor={`test-effects-${workflow.id}`} className="text-xs">
                {t("runs:test.sideEffects")}
              </Label>
            </div>
            <p className="text-[0.6875rem] text-muted-foreground">
              {t("runs:test.sideEffectsHint")}
            </p>
            {allowSideEffects && (
              <p className="flex items-center gap-1.5 text-xs text-amber-700 dark:text-amber-400">
                <TriangleAlert className="size-3.5" aria-hidden />
                {t("runs:test.sideEffectsOn")}
              </p>
            )}
          </div>
          {problem && (
            <p role="alert" className="text-xs text-destructive">
              {t("runs:test.startFailed", { problem })}
            </p>
          )}
          <Button
            size="sm"
            className="w-fit"
            disabled={blocked !== null || starting}
            title={blocked ?? undefined}
            onClick={start}
          >
            {t("runs:test.start")}
          </Button>
          {blocked && <p className="text-xs text-muted-foreground">{blocked}</p>}
        </div>
      )}
      {run && <TestRunResult run={run} title={title} sensitive={sensitive} />}
    </section>
  )
}

/** The path a test run took and the values per step, masked where sensitive. */
export function TestRunResult({
  run,
  title,
  sensitive,
}: {
  run: LiveExecution
  title: (node: string) => string
  sensitive: (node: string, key: string) => boolean
}) {
  const { t } = useTranslation()
  const path = testPath(run)
  return (
    <section className="grid gap-1.5" aria-label={t("runs:test.path")}>
      <h4 className="text-[0.6875rem] font-medium text-muted-foreground uppercase">
        {t("runs:test.path")}
      </h4>
      {path.length === 0 ? (
        <p className="text-xs text-muted-foreground">{t("runs:test.noSteps")}</p>
      ) : (
        <ol className="grid gap-1 text-xs">
          {path.map((report) => {
            const values = shownValues(report, sensitive)
            return (
              <li key={report.node} className="grid gap-0.5 rounded-md border px-2 py-1.5">
                <span className="flex items-center gap-1.5">
                  <span className="flex-1 font-medium">{title(report.node)}</span>
                  <span className="text-muted-foreground">
                    {report.message === MOCKED
                      ? t("runs:test.status.mocked")
                      : report.message === SKIPPED
                        ? t("runs:test.status.skipped")
                        : report.status === "failed"
                          ? t("runs:test.status.failed")
                          : report.status === "succeeded"
                            ? t("runs:test.status.ran")
                            : t("runs:test.status.other")}
                  </span>
                </span>
                {values.length > 0 && (
                  <dl className="grid grid-cols-[auto_minmax(0,1fr)] gap-x-3">
                    {values.map(([key, value]) => (
                      <div key={key} className="contents">
                        <dt className="font-mono text-muted-foreground">{key}</dt>
                        <dd className="font-mono break-all">{value}</dd>
                      </div>
                    ))}
                  </dl>
                )}
              </li>
            )
          })}
        </ol>
      )}
    </section>
  )
}
