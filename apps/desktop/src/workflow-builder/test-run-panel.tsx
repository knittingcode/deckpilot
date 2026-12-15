import { FlaskConical, TriangleAlert } from "lucide-react"
import { useMemo, useState } from "react"

import { Button } from "@/components/ui/button"
import { Input } from "@/components/ui/input"
import { Label } from "@/components/ui/label"
import { Switch } from "@/components/ui/switch"
import { useTranslation } from "@/i18n"
import { api, errorMessage } from "@/lib/api"
import type { LiveExecution } from "@/lib/executions"
import type { ExecutionSummary, Workflow, WorkflowGraph } from "@/lib/types"
import { LITERAL_TEXT } from "@/lib/literal-text"

import type { Lookup } from "./describe"
import { MockEditor } from "./mock-editor"
import {
  MOCKED,
  type MockDraft,
  type RevisionsInfo,
  SKIPPED,
  type Source,
  buildTest,
  defaultSource,
  initialMock,
  mockTargets,
  shownValues,
  testPath,
} from "./test-run-model"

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
  revisions,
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
  /** The workflow's head revision and whether it has a draft; `null` until read. */
  revisions: RevisionsInfo | null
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
  // `null`: the default, the current (head) revision.
  const [chosen, setChosen] = useState<Source | null>(null)
  const [inputs, setInputs] = useState<Record<string, string>>({})
  const [starting, setStarting] = useState(false)
  const [problem, setProblem] = useState<string | null>(null)
  const headRevision = revisions?.head
  const hasDraft = revisions?.draft === true
  // A choice that no longer exists (the draft was published) falls back.
  const source =
    chosen?.type === "draft" && hasDraft ? chosen : revisions ? defaultSource(revisions) : null
  const noSource = source === null ? t("runs:test.noSource") : null
  const start = () => {
    if (!source) return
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
                checked={source?.type === "revision"}
                disabled={headRevision === undefined}
                onChange={() => {
                  setChosen(null)
                }}
              />
              {headRevision === undefined
                ? t("runs:test.sourceHeadUnknown")
                : t("runs:test.sourceHead", { revision: headRevision })}
            </label>
            {hasDraft && (
              <label className="flex items-center gap-2 text-xs">
                <input
                  type="radio"
                  name={`test-source-${workflow.id}`}
                  className="accent-primary"
                  checked={source?.type === "draft"}
                  onChange={() => {
                    setChosen({ type: "draft" })
                  }}
                />
                {t("runs:test.sourceDraft")}
              </label>
            )}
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
                    {...LITERAL_TEXT}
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
            disabled={blocked !== null || noSource !== null || starting}
            title={blocked ?? noSource ?? undefined}
            onClick={start}
          >
            {t("runs:test.start")}
          </Button>
          {(blocked ?? noSource) && (
            <p className="text-xs text-muted-foreground">{blocked ?? noSource}</p>
          )}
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
