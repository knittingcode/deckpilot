import { CircleAlert, Info } from "lucide-react"

import { Button } from "@/components/ui/button"
import { Trans, useTranslation } from "@/i18n"
import type { ParameterKind } from "@/lib/types"
import { cn } from "@/lib/utils"
import {
  describeContext,
  describeStatus,
  effectiveValue,
  formatReference,
  formatValue,
} from "@/lib/variables"

import { useVariableScope } from "./scope"
import { useReferencePreviews } from "./use-variables"

/**
 * The live state of the references a field uses: the current value, or
 * why it cannot be resolved (missing, wrong type, denied, invalid), in the
 * scope's context. Sensitive values only ever appear as "redacted".
 */
export function ReferenceDiagnostics({
  references,
  kind,
  unclosed = false,
  literalBraces = false,
  onUseAsVariables,
  onUseAsText,
  effective,
}: {
  references: string[]
  /** What each reference must fill: the field's kind, or text in a template. */
  kind: ParameterKind
  /** A `{{` without `}}`. */
  unclosed?: boolean
  /** Plain text that contains `{{`, which stays literal text. */
  literalBraces?: boolean
  /**
   * The plain text holds well-formed references: offered to save it as
   * variables in one click (what was typed before 0.19.1, or chosen as
   * literal text).
   */
  onUseAsVariables?: (() => void) | undefined
  /** The value is saved as variables: offered to keep it as typed instead. */
  onUseAsText?: (() => void) | undefined
  /**
   * The template whose value is shown for the scope's context once every
   * reference resolves (sensitive values redacted); `lines` shows a
   * one-per-line value as the items it becomes.
   */
  effective?: { template: string; lines: boolean } | undefined
}) {
  const { t } = useTranslation()
  const scope = useVariableScope()
  const previews = useReferencePreviews(
    scope ?? FALLBACK,
    references.map((reference) => ({ reference, expected: kind })),
    Boolean(scope),
  )
  if (!scope || (references.length === 0 && !unclosed && !literalBraces)) return null
  const value =
    effective && scope.live && !previews.error && !unclosed
      ? effectiveValue(effective, (reference) => previews.status(reference), {
          redacted: t("editor:variables.redactedValue"),
        })
      : null
  return (
    <ul className="grid gap-0.5 text-xs" aria-label={t("editor:variables.references")}>
      {unclosed && <Line tone="error">{t("editor:variables.unclosed", { braces: "}}" })}</Line>}
      {literalBraces && !onUseAsVariables && (
        <Line tone="info">{t("editor:variables.literalBraces", { braces: "{{" })}</Line>
      )}
      {literalBraces && onUseAsVariables && (
        <Line tone="error">
          {t("editor:variables.literalReferences", { braces: "{{ … }}" })}{" "}
          <Button
            type="button"
            variant="link"
            size="sm"
            className="h-auto p-0 text-xs"
            onClick={onUseAsVariables}
          >
            {t("editor:variables.useAsVariables")}
          </Button>
        </Line>
      )}
      {onUseAsText && references.length > 0 && (
        <Line tone="info">
          {t("editor:variables.usesVariables")}{" "}
          <Button
            type="button"
            variant="link"
            size="sm"
            className="h-auto p-0 text-xs"
            onClick={onUseAsText}
          >
            {t("editor:variables.useAsText")}
          </Button>
        </Line>
      )}
      {references.map((reference) => {
        const status = previews.status(reference)
        const label = <code className="font-mono">{formatReference(reference)}</code>
        if (!scope.live) {
          return (
            <Line key={reference} tone="error">
              <Trans
                i18nKey="editor:variables.notLive"
                values={{ reference: formatReference(reference) }}
                components={{ reference: <code className="font-mono" /> }}
              />
            </Line>
          )
        }
        if (previews.error) {
          return (
            <Line key={reference} tone="error">
              {label}: {previews.error}
            </Line>
          )
        }
        if (!status) {
          return (
            <Line key={reference} tone="info">
              {label}: {t("editor:variables.resolving")}
            </Line>
          )
        }
        if (status.status === "resolved") {
          return (
            <Line key={reference} tone="info">
              <Trans
                i18nKey="editor:variables.isNow"
                values={{ reference: formatReference(reference), value: formatValue(status.value) }}
                components={{
                  reference: <code className="font-mono" />,
                  value: <span className="font-mono" />,
                }}
              />
            </Line>
          )
        }
        const description = describeStatus(status, reference)
        return (
          <Line key={reference} tone={description.tone === "error" ? "error" : "info"}>
            {label}: {description.label}
            {description.detail && ` — ${description.detail}`}
          </Line>
        )
      })}
      {value !== null && (
        <Line tone="info">
          <Trans
            i18nKey="editor:variables.effective"
            values={{ value }}
            components={{ value: <span className="font-mono" /> }}
          />
        </Line>
      )}
      {scope.live && references.length > 0 && (
        <li className="text-muted-foreground">
          {t("editor:variables.valuesFor", {
            scope: describeContext(scope.context, scope.names),
          })}
        </li>
      )}
    </ul>
  )
}

const FALLBACK = {
  context: { profile: "" },
  names: {},
  live: false,
  stepOutputs: [],
}

function Line({ tone, children }: { tone: "info" | "error"; children: React.ReactNode }) {
  const Icon = tone === "error" ? CircleAlert : Info
  return (
    <li
      className={cn(
        "flex gap-1 break-words",
        tone === "error" ? "text-destructive" : "text-muted-foreground",
      )}
    >
      <Icon className="mt-0.5 size-3.5 shrink-0" aria-hidden />
      <span className="min-w-0">{children}</span>
    </li>
  )
}
