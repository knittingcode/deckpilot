import { ArrowLeft, Copy } from "lucide-react"
import { useId, useState } from "react"

import { FieldError } from "@/components/field-error"
import {
  SettingsGroup,
  SettingsNote,
  SettingsRow,
  SettingsSection,
} from "@/components/settings-layout"
import { Badge } from "@/components/ui/badge"
import { Button } from "@/components/ui/button"
import { Input } from "@/components/ui/input"
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select"
import { Switch } from "@/components/ui/switch"
import { type TranslationKey, useTranslation } from "@/i18n"
import { ColorField } from "@/layout-editor/color-field"
import { failureMessage } from "@/lib/failure"
import type { EffectKind, EffectLimits, EffectProfile, EffectSpec, EffectState } from "@/lib/types"

import { EffectPreview } from "./effect-preview"
import { KIND_LABELS, PARAM_LABELS, type Param, problemText } from "./labels"
import {
  EFFECT_KINDS,
  EFFECT_STATES,
  STATE_COLORS,
  type SpecProblem,
  defaultSpec,
  hasEffects,
  isCompletion,
  specProblems,
  withKind,
} from "./model"

const STATE_TITLES = {
  running: "settings:keyEffects.states.running.title",
  succeeded: "settings:keyEffects.states.succeeded.title",
  failed: "settings:keyEffects.states.failed.title",
  cancelled: "settings:keyEffects.states.cancelled.title",
} as const satisfies Record<EffectState, TranslationKey>

const STATE_DESCRIPTIONS = {
  running: "settings:keyEffects.states.running.description",
  succeeded: "settings:keyEffects.states.succeeded.description",
  failed: "settings:keyEffects.states.failed.description",
  cancelled: "settings:keyEffects.states.cancelled.description",
} as const satisfies Record<EffectState, TranslationKey>

/** A whole-number field bounded by `range`; out of range is shown, not clamped. */
function NumberField({
  label,
  value,
  range,
  step = 1,
  disabled,
  invalid,
  onChange,
}: {
  label: string
  value: number
  range: [number, number]
  step?: number
  disabled: boolean
  invalid: boolean
  onChange: (value: number) => void
}) {
  const id = useId()
  return (
    <div className="grid gap-1">
      <label htmlFor={id} className="text-caption text-muted-foreground">
        {label}
      </label>
      <Input
        id={id}
        type="number"
        inputMode="numeric"
        className="w-28"
        min={range[0]}
        max={range[1]}
        step={step}
        value={Number.isFinite(value) ? value : ""}
        disabled={disabled}
        aria-invalid={invalid || undefined}
        onChange={(e) => {
          onChange(e.target.value === "" ? Number.NaN : Number(e.target.value))
        }}
      />
    </div>
  )
}

/** The fields of one effect, by kind, bounded by the engine's limits. */
function SpecFields({
  spec,
  state,
  limits,
  readOnly,
  problems,
  onChange,
}: {
  spec: EffectSpec
  state: EffectState
  limits: EffectLimits
  readOnly: boolean
  problems: SpecProblem[]
  onChange: (spec: EffectSpec) => void
}) {
  const { t } = useTranslation()
  const wrong = (parameter: string) =>
    problems.some((p) => "parameter" in p && p.parameter === parameter)
  const number = (
    param: Param,
    value: number,
    range: [number, number],
    set: (v: number) => EffectSpec,
    step = 1,
  ) => (
    <NumberField
      key={param}
      label={t(PARAM_LABELS[param])}
      value={value}
      range={range}
      step={step}
      disabled={readOnly}
      invalid={wrong(param)}
      onChange={(v) => {
        onChange(set(v))
      }}
    />
  )
  // An end that a completion needs, optional while running.
  const ending = (
    param: "timeoutMs" | "durationMs",
    value: number | undefined,
    range: [number, number],
    set: (v: number | undefined) => EffectSpec,
  ) => {
    const required = isCompletion(state)
    return (
      <div className="grid gap-1" key={param}>
        {!required && (
          <label className="flex items-center gap-2 text-caption text-muted-foreground">
            <Switch
              checked={value !== undefined}
              disabled={readOnly}
              aria-label={t("settings:keyEffects.params.ends")}
              onCheckedChange={(on) => {
                onChange(set(on ? Math.max(range[0], 3000) : undefined))
              }}
            />
            {t("settings:keyEffects.params.ends")}
          </label>
        )}
        {(required || value !== undefined) &&
          number(param, value ?? Number.NaN, range, (v) => set(v), 100)}
      </div>
    )
  }
  switch (spec.type) {
    case "pulse":
      return (
        <div className="flex flex-wrap items-end gap-3">
          {number("minOpacity", spec.minOpacity, limits.opacity, (v) => ({
            ...spec,
            minOpacity: v,
          }))}
          {number(
            "maxOpacity",
            spec.maxOpacity,
            [limits.minMaxOpacity, limits.opacity[1]],
            (v) => ({ ...spec, maxOpacity: v }),
          )}
          {number("cycleMs", spec.cycleMs, limits.cycleMs, (v) => ({ ...spec, cycleMs: v }), 100)}
          {number("thickness", spec.thickness, limits.thickness, (v) => ({
            ...spec,
            thickness: v,
          }))}
          {number("radius", spec.radius, limits.radius, (v) => ({ ...spec, radius: v }))}
          <div className="grid gap-1">
            <span className="text-caption text-muted-foreground">
              {t("settings:keyEffects.params.easing")}
            </span>
            <Select
              value={spec.easing ?? "sine"}
              disabled={readOnly}
              onValueChange={(easing) => {
                onChange({ ...spec, easing: easing as "sine" | "triangle" })
              }}
            >
              <SelectTrigger className="w-32" aria-label={t("settings:keyEffects.params.easing")}>
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="sine">{t("settings:keyEffects.params.easingSine")}</SelectItem>
                <SelectItem value="triangle">
                  {t("settings:keyEffects.params.easingTriangle")}
                </SelectItem>
              </SelectContent>
            </Select>
          </div>
          {ending("timeoutMs", spec.timeoutMs, limits.pulseTimeoutMs, (v) => {
            const next = { ...spec }
            if (v === undefined) delete next.timeoutMs
            else next.timeoutMs = v
            return next
          })}
        </div>
      )
    case "flash": {
      const hold = spec.restore?.mode === "hold" ? spec.restore.ms : undefined
      return (
        <div className="flex flex-wrap items-end gap-3">
          {number("count", spec.count, limits.flashCount, (v) => ({ ...spec, count: v }))}
          {number("onMs", spec.onMs, limits.flashPhaseMs, (v) => ({ ...spec, onMs: v }), 10)}
          {number("offMs", spec.offMs, limits.flashPhaseMs, (v) => ({ ...spec, offMs: v }), 10)}
          {number("thickness", spec.thickness, limits.flashThickness, (v) => ({
            ...spec,
            thickness: v,
          }))}
          {number("radius", spec.radius, limits.radius, (v) => ({ ...spec, radius: v }))}
          <div className="grid gap-1">
            <span className="text-caption text-muted-foreground">
              {t("settings:keyEffects.params.restore")}
            </span>
            <Select
              value={hold === undefined ? "restore" : "hold"}
              disabled={readOnly}
              onValueChange={(mode) => {
                onChange({
                  ...spec,
                  restore:
                    mode === "hold"
                      ? { mode: "hold", ms: Math.max(limits.holdMs[0], 1000) }
                      : { mode: "restore" },
                })
              }}
            >
              <SelectTrigger className="w-44" aria-label={t("settings:keyEffects.params.restore")}>
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="restore">
                  {t("settings:keyEffects.params.restoreKey")}
                </SelectItem>
                <SelectItem value="hold">{t("settings:keyEffects.params.restoreHold")}</SelectItem>
              </SelectContent>
            </Select>
          </div>
          {hold !== undefined &&
            number(
              "holdMs",
              hold,
              limits.holdMs,
              (v) => ({ ...spec, restore: { mode: "hold", ms: v } }),
              100,
            )}
        </div>
      )
    }
    case "solid":
      return (
        <div className="flex flex-wrap items-end gap-3">
          {number("thickness", spec.thickness, limits.thickness, (v) => ({
            ...spec,
            thickness: v,
          }))}
          {number("radius", spec.radius, limits.radius, (v) => ({ ...spec, radius: v }))}
          {ending("durationMs", spec.durationMs, limits.solidDurationMs, (v) => {
            const next = { ...spec }
            if (v === undefined) delete next.durationMs
            else next.durationMs = v
            return next
          })}
        </div>
      )
  }
}

/** One state of the profile: whether it shows an effect, which, and its live preview. */
function StateSection({
  state,
  spec,
  limits,
  readOnly,
  onChange,
}: {
  state: EffectState
  spec: EffectSpec | undefined
  limits: EffectLimits
  readOnly: boolean
  onChange: (spec: EffectSpec | undefined) => void
}) {
  const { t } = useTranslation()
  const errorId = useId()
  const problems = spec ? specProblems(spec, state, limits) : []
  const valid = problems.length === 0
  const title = t(STATE_TITLES[state])
  return (
    <SettingsSection title={title} description={t(STATE_DESCRIPTIONS[state])}>
      <SettingsGroup>
        <SettingsRow label={t("settings:keyEffects.editor.show")}>
          <Switch
            checked={spec !== undefined}
            disabled={readOnly}
            aria-label={`${title}: ${t("settings:keyEffects.editor.show")}`}
            onCheckedChange={(on) => {
              onChange(
                on
                  ? defaultSpec(isCompletion(state) ? "flash" : "pulse", STATE_COLORS[state], state)
                  : undefined,
              )
            }}
          />
        </SettingsRow>
        {spec && (
          <div className="flex flex-wrap items-start gap-6 py-3">
            <div className="grid min-w-0 flex-1 basis-80 gap-3">
              <div className="flex flex-wrap items-end gap-3">
                <div className="grid gap-1">
                  <span className="text-caption text-muted-foreground">
                    {t("settings:keyEffects.editor.kind")}
                  </span>
                  <Select
                    value={spec.type}
                    disabled={readOnly}
                    onValueChange={(kind) => {
                      onChange(withKind(spec, kind as EffectKind, state))
                    }}
                  >
                    <SelectTrigger
                      className="w-40"
                      aria-label={`${title}: ${t("settings:keyEffects.editor.kind")}`}
                    >
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      {EFFECT_KINDS.map((kind) => (
                        <SelectItem key={kind} value={kind}>
                          {t(KIND_LABELS[kind])}
                        </SelectItem>
                      ))}
                    </SelectContent>
                  </Select>
                </div>
                <div className="w-56">
                  <ColorField
                    label={t("settings:keyEffects.editor.color")}
                    value={spec.color}
                    defaultValue={STATE_COLORS[state]}
                    disabled={readOnly}
                    onChange={(color) => {
                      onChange({ ...spec, color: (color ?? STATE_COLORS[state]).toLowerCase() })
                    }}
                  />
                </div>
              </div>
              <SpecFields
                spec={spec}
                state={state}
                limits={limits}
                readOnly={readOnly}
                problems={problems}
                onChange={onChange}
              />
              <FieldError
                id={errorId}
                message={problems.map((p) => problemText(p, limits)).join(" ") || null}
              />
            </div>
            <EffectPreview
              spec={valid ? spec : null}
              label={t("settings:keyEffects.preview.label", {
                state: title,
                kind: t(KIND_LABELS[spec.type]),
              })}
            />
          </div>
        )}
      </SettingsGroup>
    </SettingsSection>
  )
}

/**
 * A profile's editor: its name and the effect of each state, every one
 * with a live preview drawn by the device's own timing and compositor.
 * A built-in profile is shown read-only, with a way to duplicate it.
 */
export function ProfileEditor({
  initial,
  builtin,
  limits,
  onBack,
  onSave,
  onDuplicate,
}: {
  initial: EffectProfile
  builtin: boolean
  limits: EffectLimits
  onBack: () => void
  /** Resolves when saved; throws with the backend's error otherwise. */
  onSave: (profile: EffectProfile) => Promise<void>
  onDuplicate: () => void
}) {
  const { t } = useTranslation()
  const nameId = useId()
  const errorId = useId()
  const [draft, setDraft] = useState(initial)
  const [saving, setSaving] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const dirty = JSON.stringify(draft) !== JSON.stringify(initial)
  const nameOk =
    draft.name.trim().length > 0 && Array.from(draft.name.trim()).length <= limits.nameChars
  const effectsOk =
    hasEffects(draft) &&
    EFFECT_STATES.every((state) => {
      const spec = draft[state]
      return !spec || specProblems(spec, state, limits).length === 0
    })
  const canSave = !builtin && dirty && nameOk && effectsOk && !saving
  const save = () => {
    setSaving(true)
    setError(null)
    onSave({ ...draft, name: draft.name.trim() }).then(
      () => {
        setSaving(false)
      },
      (e: unknown) => {
        setSaving(false)
        setError(failureMessage(t("settings:keyEffects.editor.saveFailed"), e))
      },
    )
  }
  return (
    <div className="grid gap-6" data-slot="effect-profile-editor">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <Button variant="ghost" size="sm" onClick={onBack}>
          <ArrowLeft /> {t("settings:keyEffects.editor.back")}
        </Button>
        <div className="flex flex-wrap items-center gap-2">
          {dirty && !builtin && (
            <span className="text-caption text-muted-foreground">
              {t("settings:keyEffects.editor.unsaved")}
            </span>
          )}
          {builtin ? (
            <Button size="sm" onClick={onDuplicate}>
              <Copy /> {t("settings:keyEffects.editor.duplicateToChange")}
            </Button>
          ) : (
            <>
              <Button variant="outline" size="sm" onClick={onBack} disabled={saving}>
                {t("settings:keyEffects.editor.cancel")}
              </Button>
              <Button size="sm" onClick={save} disabled={!canSave}>
                {t("settings:keyEffects.editor.save")}
              </Button>
            </>
          )}
        </div>
      </div>
      {builtin && <SettingsNote>{t("settings:keyEffects.editor.builtinNote")}</SettingsNote>}
      <SettingsSection>
        <SettingsGroup>
          <SettingsRow label={t("settings:keyEffects.editor.name")} htmlFor={nameId}>
            {builtin && (
              <Badge variant="secondary">{t("settings:keyEffects.profiles.builtin")}</Badge>
            )}
            <Input
              id={nameId}
              className="w-72"
              value={draft.name}
              maxLength={limits.nameChars}
              readOnly={builtin}
              aria-invalid={!nameOk || undefined}
              onChange={(e) => {
                setDraft({ ...draft, name: e.target.value })
              }}
            />
          </SettingsRow>
        </SettingsGroup>
        {!hasEffects(draft) && (
          <SettingsNote role="note">{t("settings:keyEffects.editor.needsEffect")}</SettingsNote>
        )}
        <FieldError id={errorId} message={error} />
      </SettingsSection>
      {EFFECT_STATES.map((state) => (
        <StateSection
          key={state}
          state={state}
          spec={draft[state]}
          limits={limits}
          readOnly={builtin}
          onChange={(spec) => {
            setDraft({ ...draft, [state]: spec })
          }}
        />
      ))}
      <SettingsNote>{t("settings:keyEffects.params.unitsNote")}</SettingsNote>
    </div>
  )
}
