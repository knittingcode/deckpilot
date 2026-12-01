import { Checkbox } from "@/components/ui/checkbox"
import { Input } from "@/components/ui/input"
import { Label } from "@/components/ui/label"
import { Textarea } from "@/components/ui/textarea"
import { useTranslation } from "@/i18n"
import type { ActionEffect, TestMock, WorkflowGraph } from "@/lib/types"

import { type Lookup, actionOf, describeNode } from "./describe"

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

/** The mock of one node: on/off, then its exit code, outputs and an optional failure. */
export function MockEditor({
  target,
  draft,
  onChange,
}: {
  target: MockTarget
  draft: MockDraft
  onChange: (draft: MockDraft) => void
}) {
  const { t } = useTranslation()
  const id = `mock-${target.node}`
  return (
    <fieldset className="grid gap-1.5 rounded-md border px-2.5 py-2">
      <legend className="sr-only">{target.title}</legend>
      <label className="flex items-center gap-2 text-xs font-medium">
        <Checkbox
          checked={draft.enabled}
          onCheckedChange={(checked) => {
            onChange({ ...draft, enabled: checked === true })
          }}
          aria-label={t("runs:test.mockNode", { step: target.title })}
        />
        <span className="flex-1 truncate">{target.title}</span>
        <span className="font-normal text-muted-foreground">
          {target.command
            ? t("runs:test.effect.command")
            : target.effect === "readOnly"
              ? t("runs:test.effect.readOnly")
              : target.effect === "opens"
                ? t("runs:test.effect.opens")
                : t("runs:test.effect.modifies")}
        </span>
      </label>
      {!draft.enabled && (
        <p className="text-[0.6875rem] text-muted-foreground">
          {target.effect === "readOnly" && !target.command
            ? t("runs:test.runsForReal")
            : t("runs:test.skippedWithoutMock")}
        </p>
      )}
      {draft.enabled && (
        <div className="grid gap-1.5">
          {target.command && (
            <div className="flex items-center gap-2">
              <Label htmlFor={`${id}-exit`} className="text-xs">
                {t("runs:test.exitCode")}
              </Label>
              <Input
                id={`${id}-exit`}
                type="number"
                className="h-7 w-20 text-xs"
                value={draft.exitCode}
                onChange={(e) => {
                  onChange({ ...draft, exitCode: e.target.value })
                }}
              />
            </div>
          )}
          {target.outputs.map((output) => (
            <div key={output.key} className="grid gap-0.5">
              <Label htmlFor={`${id}-${output.key}`} className="text-xs">
                {t("runs:test.output", { output: output.label || output.key })}
              </Label>
              {target.command ? (
                <Textarea
                  id={`${id}-${output.key}`}
                  className="min-h-14 font-mono text-xs"
                  value={draft.outputs[output.key] ?? ""}
                  onChange={(e) => {
                    onChange({
                      ...draft,
                      outputs: { ...draft.outputs, [output.key]: e.target.value },
                    })
                  }}
                />
              ) : (
                <Input
                  id={`${id}-${output.key}`}
                  className="h-7 font-mono text-xs"
                  value={draft.outputs[output.key] ?? ""}
                  onChange={(e) => {
                    onChange({
                      ...draft,
                      outputs: { ...draft.outputs, [output.key]: e.target.value },
                    })
                  }}
                />
              )}
            </div>
          ))}
          <div className="grid gap-0.5">
            <Label htmlFor={`${id}-fail`} className="text-xs">
              {t("runs:test.fail")}
            </Label>
            <Input
              id={`${id}-fail`}
              className="h-7 font-mono text-xs"
              placeholder={t("runs:test.failPlaceholder")}
              value={draft.fail}
              onChange={(e) => {
                onChange({ ...draft, fail: e.target.value })
              }}
            />
          </div>
        </div>
      )}
    </fieldset>
  )
}
