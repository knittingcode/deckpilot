import { Checkbox } from "@/components/ui/checkbox"
import { Input } from "@/components/ui/input"
import { Label } from "@/components/ui/label"
import { Textarea } from "@/components/ui/textarea"
import { useTranslation } from "@/i18n"
import { LITERAL_TEXT } from "@/lib/literal-text"

import type { MockDraft, MockTarget } from "./test-run-model"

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
                  {...LITERAL_TEXT}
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
                  {...LITERAL_TEXT}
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
              {...LITERAL_TEXT}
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
