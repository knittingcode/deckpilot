// A project's own values of the project variables, in the project form
// (docs/variables.md, "Project variables"). Each variable either inherits
// its default or, with **Own value** on, has this project's value — an
// empty text is a value too. What the project's value is now is shown
// beside it; the values are written when the project is saved
// (`set_project_variable_value`, one per variable changed).

import { Switch } from "@/components/ui/switch"
import { InlineStatus, type StatusTone } from "@/components/settings-layout"
import { useTranslation } from "@/i18n"
import type { CredentialInfo, ProjectVariableDefinition, ProjectVariableState } from "@/lib/types"

import {
  ISSUE_TEXT,
  type OverrideDraft,
  type OverrideState,
  type Effective,
  effectiveOf,
  patternPreview,
  referenceOf,
  shownValue,
  textOf,
  usePatternNote,
} from "./project-variables"
import { ValueInput } from "./project-variables-editor"

const TONE: Record<OverrideState, StatusTone> = {
  overridden: "positive",
  inherited: "neutral",
  missing: "warning",
  invalid: "negative",
}

export function ProjectVariableOverrides({
  definitions,
  credentials,
  drafts,
  stored,
  changed,
  onChange,
  onManage,
}: {
  definitions: ProjectVariableDefinition[]
  credentials: CredentialInfo[]
  drafts: Record<string, OverrideDraft>
  /** The core's verdict on each variable as saved (`project_variable_values`). */
  stored: Record<string, ProjectVariableState>
  /** The keys the form changed: their state is computed from the form. */
  changed: Set<string>
  onChange: (key: string, draft: OverrideDraft) => void
  /** Opens Projects › Variables (the definitions). */
  onManage?: () => void
}) {
  const { t } = useTranslation()
  return (
    <section className="grid gap-2" aria-labelledby="project-variables-title">
      <h3 id="project-variables-title" className="text-sm leading-none font-medium">
        {t("workspace:projects.overrides.title")}
      </h3>
      <p className="text-xs text-muted-foreground">
        {t("workspace:projects.overrides.description")}
      </p>
      {definitions.length === 0 ? (
        <p className="text-sm text-muted-foreground">
          {t("workspace:projects.overrides.none")}
          {onManage && (
            <>
              {" "}
              <button
                type="button"
                className="text-primary underline-offset-4 hover:underline"
                onClick={onManage}
              >
                {t("workspace:projects.overrides.manage")}
              </button>
            </>
          )}
        </p>
      ) : (
        <ul className="grid gap-2">
          {definitions.map((definition) => (
            <OverrideItem
              key={definition.key}
              definition={definition}
              credentials={credentials}
              draft={drafts[definition.key] ?? { on: false, text: "" }}
              stored={changed.has(definition.key) ? undefined : stored[definition.key]}
              onChange={(draft) => {
                onChange(definition.key, draft)
              }}
            />
          ))}
        </ul>
      )}
    </section>
  )
}

function OverrideItem({
  definition,
  credentials,
  draft,
  stored,
  onChange,
}: {
  definition: ProjectVariableDefinition
  credentials: CredentialInfo[]
  draft: OverrideDraft
  /** As saved, when the form did not change it: the core decides its state. */
  stored: ProjectVariableState | undefined
  onChange: (draft: OverrideDraft) => void
}) {
  const { t } = useTranslation()
  const patternNote = usePatternNote()
  const id = `override-${definition.key}`
  const effective: Effective = stored
    ? {
        state: stored.state,
        value: stored.effective,
        source: stored.source,
        issue: stored.issue,
        requiredWithoutValue: Boolean(stored.requiredWithoutValue),
      }
    : effectiveOf(definition, draft)
  const kind = definition.valueType.type
  const stateText = {
    overridden: t("workspace:projects.overrides.state.overridden"),
    inherited: t("workspace:projects.overrides.state.inherited"),
    missing: t("workspace:projects.overrides.state.missing"),
    invalid: t("workspace:projects.overrides.state.invalid"),
  }[effective.state]
  const preview = (() => {
    if (effective.state === "invalid") {
      return t("workspace:projects.overrides.invalid", {
        reason: effective.issue ? t(ISSUE_TEXT[effective.issue]) : "",
      })
    }
    if (!effective.value) {
      return effective.requiredWithoutValue
        ? t("workspace:projects.overrides.requiredMissing")
        : t("workspace:projects.overrides.noValue")
    }
    if (effective.value.type === "string" && effective.value.value === "") {
      return effective.source === "override"
        ? t("workspace:projects.overrides.emptyOwn")
        : t("workspace:projects.overrides.emptyDefault")
    }
    if (effective.value.type === "secretRef") {
      return t("workspace:projects.overrides.credential", { name: effective.value.value })
    }
    return shownValue(effective.value)
  })()
  return (
    <li
      className="grid gap-2 rounded-md border bg-background p-2"
      aria-label={t("workspace:projects.overrides.item", { label: definition.label })}
    >
      <div className="flex flex-wrap items-center gap-2">
        <span className="text-sm font-medium">{definition.label}</span>
        <code className="font-mono text-xs text-muted-foreground">
          {referenceOf(definition.key)}
        </code>
        <InlineStatus tone={TONE[effective.state]}>{stateText}</InlineStatus>
        <label className="ml-auto flex items-center gap-2 text-sm">
          <Switch
            checked={draft.on}
            aria-label={t("workspace:projects.overrides.toggle", { label: definition.label })}
            onCheckedChange={(on) => {
              // Turned on, the value starts as the default (or empty).
              onChange({
                on,
                text:
                  on && !draft.text && definition.default ? textOf(definition.default) : draft.text,
              })
            }}
          />
          {t("workspace:projects.overrides.own")}
        </label>
      </div>
      {draft.on && (
        <ValueInput
          id={id}
          label={t("workspace:projects.overrides.value", { label: definition.label })}
          kind={kind}
          text={draft.text}
          choices={definition.validation?.choices ?? []}
          credentials={credentials}
          error={
            effective.state === "invalid" && effective.issue ? t(ISSUE_TEXT[effective.issue]) : null
          }
          hint={kind === "string" ? patternNote(patternPreview(definition, draft.text)) : null}
          onChange={(text) => {
            onChange({ on: true, text })
          }}
        />
      )}
      <p className="text-xs text-muted-foreground" role="status">
        <span className="font-medium">{t("workspace:projects.overrides.effective")}</span>{" "}
        <span className={effective.value ? "font-mono" : undefined}>{preview}</span>
        {effective.source === "default" && (
          <span> {t("workspace:projects.overrides.fromDefault")}</span>
        )}
      </p>
    </li>
  )
}
