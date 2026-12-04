import { ArrowLeft, ListOrdered, Save } from "lucide-react"
import type { ReactNode } from "react"

import { ParameterField } from "@/components/parameter-field"
import { Button } from "@/components/ui/button"
import { Checkbox } from "@/components/ui/checkbox"
import { Input } from "@/components/ui/input"
import { Label } from "@/components/ui/label"
import { useTranslation } from "@/i18n"
import { controlKey, controlLabel, targetLabel } from "@/lib/layout-model"
import { initialValue, isUnset } from "@/lib/parameters"
import type {
  ActionType,
  ControlBinding,
  DeviceLayout,
  GestureTimings,
  ParameterSpec,
  ParameterValue,
  Profile,
} from "@/lib/types"
import { cn } from "@/lib/utils"
import { setOverride } from "@/lib/workflow-model"

import { type ActionEdit, type ActionEditValues, timingField } from "./action-edit"
import { TargetIcon } from "./gesture-card"
import {
  DEFAULT_TIMINGS,
  GESTURE_LABELS,
  TIMING_LIMITS,
  type TimingField,
  timingError,
} from "./model"

export interface GestureActionEditorProps {
  edit: ActionEdit
  /** The gesture's binding in the draft now (`undefined`: nothing is assigned any more). */
  binding: ControlBinding | undefined
  /** Why the values can no longer be saved to the gesture, if they cannot. */
  stale: "missing" | "changed" | null
  dirty: boolean
  saving: boolean
  /** Why the last save failed, line by line. */
  error: string[] | null
  draft: DeviceLayout
  profile: Pick<Profile, "actions" | "workflows" | "projects">
  types: ActionType[]
  /** The label is the key's visible title, edited in the key header instead. */
  titleInHeader: boolean
  labelPlaceholder?: string
  /** The saved action's own settings (shared with what else uses it). */
  actionSettings?: ReactNode
  /** Why the gesture may not run (`GestureNotes`), in full; the card only marks it. */
  notes?: ReactNode
  /** This computer's default timings, for the key's own timing of the gesture. */
  timingDefaults?: GestureTimings
  onEditWorkflow?: (workflow: string) => void
  /** The values typed; `timingText`: what is in the timing field now, when it was typed. */
  onChange: (values: ActionEditValues, timingText?: string) => void
  onSave: () => void
  onCancel: () => void
  /** Back to the device preview, asking first over unsaved changes. */
  onBack: () => void
}

/** Kinds whose field is one line; others take the form's whole width. */
function compact(spec: ParameterSpec): boolean {
  switch (spec.kind.type) {
    case "text":
      return !spec.kind.multiline
    case "integer":
    case "boolean":
    case "choice":
    case "project":
    case "credential":
      return true
    default:
      return false
  }
}

/**
 * The editor of one gesture's assignment, in the area the device preview
 * takes otherwise: what is edited (the key, the gesture, the action) with
 * the way back to the preview, the assignment's label, its steps or saved
 * action, and the parameters it overrides for this gesture only; Cancel and
 * Save stay below the form, which scrolls on its own.
 */
/** `values` with `unset` (left out when empty, as the values were before). */
function withUnset(values: ActionEditValues, unset: string[]): ActionEditValues {
  const rest: ActionEditValues = { ...values }
  Reflect.deleteProperty(rest, "unset")
  return unset.length > 0 ? { ...rest, unset } : rest
}

export function GestureActionEditor(props: GestureActionEditorProps) {
  const { t } = useTranslation()
  const { edit, draft, profile } = props
  const values = edit.values
  const { control, gesture } = edit.context
  const gestureName = GESTURE_LABELS[gesture]
  // What was edited, also once the gesture runs something else (then the
  // form only shows what was typed for it, read-only).
  const target = edit.target
  const locked = props.saving || props.stale !== null
  const action =
    target.type === "action" ? profile.actions.find((a) => a.id === target.action) : undefined
  const type = action ? props.types.find((c) => c.id === action.actionType) : undefined
  const name = targetLabel(target, profile.actions, profile.workflows, draft)
  const steps =
    target.type === "workflow"
      ? profile.workflows.find((w) => w.id === target.workflow && !w.graph)
      : undefined
  const base = `gesture-action-${controlKey(control)}-${gesture}`
  const overrides = values.overrides

  const setOverrides = (next: ActionEditValues["overrides"]) => {
    // An override that changes (removed, or set again) is no longer an
    // unset draft.
    const unset = (values.unset ?? []).filter(
      (key) =>
        next[key] !== undefined && JSON.stringify(next[key]) === JSON.stringify(overrides[key]),
    )
    props.onChange(withUnset({ ...values, overrides: next }, unset))
  }
  // The key's timing this gesture uses (a double click's window, a long
  // press's time): what was typed, kept in the edit; only a valid value
  // reaches the values.
  const field = timingField(gesture)
  const timingText = edit.timingText ?? textOf(values.timing)
  const timingInvalid = field !== null && timingError(field, timingText) !== null

  return (
    <section
      data-slot="gesture-action-editor"
      data-control={controlKey(control)}
      data-gesture={gesture}
      aria-labelledby={`${base}--heading`}
      aria-describedby={`${base}--context`}
      // The device preview's place and size: the cards below stay where they were.
      className="relative flex h-[clamp(220px,45%,520px)] min-h-[220px] w-full flex-none flex-col overflow-hidden border-b"
    >
      <header className="flex min-w-0 flex-none items-center gap-2 border-b px-3 py-2">
        <Button
          variant="ghost"
          size="icon-sm"
          aria-label={t("editor:gesture.actionEditor.back")}
          title={t("editor:gesture.actionEditor.back")}
          onClick={props.onBack}
        >
          <ArrowLeft />
        </Button>
        <TargetIcon
          target={target}
          icon={action?.icon}
          className="size-4 shrink-0 text-muted-foreground"
        />
        <div className="grid min-w-0 flex-1">
          <h2 id={`${base}--heading`} className="truncate text-sm font-medium" title={name}>
            {name}
          </h2>
          <p id={`${base}--context`} className="truncate text-xs text-muted-foreground">
            {t("editor:gesture.actionEditor.context", {
              control: controlLabel(control),
              gesture: gestureName,
            })}
          </p>
        </div>
      </header>

      <div
        data-slot="gesture-action-form"
        className="@container relative min-h-0 flex-1 [scrollbar-gutter:stable] overflow-x-hidden overflow-y-auto overscroll-contain px-4 py-3"
      >
        <fieldset disabled={locked} className="mx-auto grid w-full max-w-3xl min-w-0 gap-4">
          {props.stale && (
            <p className="text-xs text-destructive" role="alert">
              {props.stale === "missing"
                ? t("editor:gesture.actionEditor.missing")
                : t("editor:gesture.actionEditor.changed")}
            </p>
          )}
          {!props.titleInHeader && (
            <div className="grid gap-1.5 @2xl:max-w-sm">
              <Label htmlFor={`${base}--label`}>
                {t("editor:gesture.labelFor", { gesture: gestureName })}
              </Label>
              <Input
                id={`${base}--label`}
                placeholder={props.labelPlaceholder ?? t("editor:gesture.labelPlaceholder")}
                maxLength={32}
                value={values.label ?? ""}
                onChange={(e) => {
                  props.onChange({ ...values, label: e.target.value || null })
                }}
              />
            </div>
          )}
          {props.notes}
          {field && (
            <TimingField
              id={`${base}--timing`}
              field={field}
              text={timingText}
              value={values.timing ?? null}
              fallback={(props.timingDefaults ?? DEFAULT_TIMINGS)[field]}
              onText={(next) => {
                const timing =
                  timingError(field, next) === null
                    ? next.trim() === ""
                      ? null
                      : Number(next)
                    : (values.timing ?? null)
                props.onChange({ ...values, timing }, next)
              }}
            />
          )}
          {steps && props.onEditWorkflow && (
            <Button
              variant="outline"
              size="sm"
              className="w-fit max-w-full"
              onClick={() => {
                props.onEditWorkflow?.(steps.id)
              }}
            >
              <ListOrdered /> {t("editor:gesture.editSteps", { count: steps.steps.length })}
            </Button>
          )}
          {props.actionSettings}
          {action && type && type.parameters.length > 0 && (
            <div
              role="group"
              aria-labelledby={`${base}--overrides`}
              data-slot="gesture-action-overrides"
              className="grid min-w-0 gap-2"
            >
              <h3 id={`${base}--overrides`} className="text-sm font-medium">
                {t("editor:gesture.actionEditor.parameters", {
                  gesture: gestureName.toLowerCase(),
                })}
              </h3>
              <p className="text-xs text-muted-foreground">
                {t("editor:gesture.overrides.hint", {
                  gesture: gestureName.toLowerCase(),
                  action: action.name,
                })}
              </p>
              <div className="grid min-w-0 grid-cols-1 gap-2 @2xl:grid-cols-2">
                {type.parameters.map((spec) => {
                  const value: ParameterValue | undefined = overrides[spec.key]
                  return (
                    <div
                      key={spec.key}
                      data-slot="gesture-action-parameter"
                      className={cn(
                        "grid min-w-0 content-start gap-2 rounded-md bg-muted/40 p-2",
                        !compact(spec) && "@2xl:col-span-2",
                      )}
                    >
                      <label className="flex items-center gap-2 text-sm">
                        <Checkbox
                          checked={value !== undefined}
                          onCheckedChange={(checked) => {
                            setOverrides(
                              setOverride(
                                overrides,
                                spec.key,
                                checked === true
                                  ? (action.parameters[spec.key] ?? initialValue(spec))
                                  : undefined,
                              ),
                            )
                          }}
                        />
                        {t("editor:gesture.overrides.override", { label: spec.label })}
                      </label>
                      {value !== undefined && (
                        <ParameterField
                          spec={spec}
                          value={value}
                          projects={profile.projects}
                          actionType={action.actionType}
                          targets={{ actions: profile.actions, workflows: profile.workflows }}
                          idPrefix={`${base}-parameter`}
                          onChange={(next) => {
                            // Emptied, or back on Default: the field stays
                            // while the user types; saved, it is no override.
                            const unset = (values.unset ?? []).filter((key) => key !== spec.key)
                            props.onChange(
                              withUnset(
                                { ...values, overrides: setOverride(overrides, spec.key, next) },
                                isUnset(spec, next) ? [...unset, spec.key] : unset,
                              ),
                            )
                          }}
                        />
                      )}
                    </div>
                  )
                })}
              </div>
            </div>
          )}
        </fieldset>
      </div>

      <footer
        data-slot="gesture-action-footer"
        className="flex min-w-0 flex-none flex-wrap items-center justify-end gap-2 border-t px-4 py-2"
      >
        {props.error && props.error.length > 0 && (
          <p className="min-w-0 flex-1 text-xs break-words text-destructive" role="alert">
            {t("editor:gesture.actionEditor.saveFailed", { reason: props.error.join(" ") })}
          </p>
        )}
        <Button variant="outline" size="sm" disabled={props.saving} onClick={props.onCancel}>
          {t("common:actions.cancel")}
        </Button>
        <Button
          size="sm"
          disabled={!props.dirty || props.saving || props.stale !== null || timingInvalid}
          onClick={props.onSave}
        >
          <Save /> {props.saving ? t("editor:gesture.actionEditor.saving") : t("editor:bar.save")}
        </Button>
      </footer>
    </section>
  )
}

function textOf(timing: number | null | undefined): string {
  return timing === null || timing === undefined ? "" : String(timing)
}

/**
 * The key's timing a gesture uses, in milliseconds: empty uses this
 * computer's default. A value out of range is explained and not taken
 * (Save stays off while it is typed).
 */
function TimingField({
  id,
  field,
  text,
  value,
  fallback,
  onText,
}: {
  id: string
  field: TimingField
  text: string
  /** The value taken now; `null`: the default. */
  value: number | null
  fallback: number
  onText: (text: string) => void
}) {
  const { t } = useTranslation()
  const { min, max, label } = TIMING_LIMITS[field]
  const error = timingError(field, text)
  return (
    <div data-slot="gesture-action-timing" className="grid gap-1.5 @2xl:max-w-sm">
      <Label htmlFor={id}>{t("editor:gesture.timing.label", { label })}</Label>
      <div className="flex flex-wrap items-center gap-2">
        <Input
          id={id}
          // Text, not a number field: what is typed stays as typed, and
          // a partial entry is explained instead of read as empty.
          type="text"
          inputMode="numeric"
          autoComplete="off"
          className="w-28"
          placeholder={t("editor:gesture.timing.placeholder", { ms: fallback })}
          value={text}
          aria-invalid={error ? true : undefined}
          aria-describedby={`${id}-hint${error ? ` ${id}-error` : ""}`}
          onChange={(e) => {
            onText(e.target.value)
          }}
        />
        {(value !== null || text !== "") && (
          <Button
            variant="ghost"
            size="sm"
            aria-label={t("editor:gesture.timing.useDefaultLabel", { label: label.toLowerCase() })}
            onClick={() => {
              onText("")
            }}
          >
            {t("editor:gesture.timing.useDefault")}
          </Button>
        )}
      </div>
      <p id={`${id}-hint`} className="text-xs text-muted-foreground">
        {value === null
          ? t("editor:gesture.timing.usingDefault", { min, max, ms: fallback })
          : t("editor:gesture.timing.default", { min, max, ms: fallback })}
      </p>
      {error && (
        <p id={`${id}-error`} className="text-xs text-destructive" role="alert">
          {error}
        </p>
      )}
    </div>
  )
}
