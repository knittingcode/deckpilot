// What a gesture's action editor edits, apart from the layout draft: the
// assignment of one gesture of one control, identified by everything it
// belongs to, and the values typed into it until they are saved or
// discarded. Pure logic; the editor area (layout-editor/editor.tsx) holds
// the one `ActionEdit` there is.

import type {
  ActionParameters,
  BindingTarget,
  ControlBinding,
  ControlId,
  DeviceLayout,
  Gesture,
} from "@/lib/types"

import {
  type TimingField,
  gestureBinding,
  keyTimings,
  sameTarget,
  setKeyTiming,
  timingError,
  updateBinding,
} from "./model"

/**
 * Whose assignment is edited: the profile, the device model and layout,
 * the page, the control and the gesture. A gesture is found again by these
 * (a single click is the raw press until the key has gestures), never by
 * the position of its binding.
 */
export interface ActionEditContext {
  profileId: string
  modelId: string
  layoutId: string
  pageId: string
  control: ControlId
  gesture: Gesture
}

/**
 * What the editor changes of an assignment: its label, its parameter
 * overrides and the key's timing the gesture uses.
 */
export interface ActionEditValues {
  label: string | null
  /** Only for an action; empty means none. */
  overrides: ActionParameters
  /**
   * Overrides being edited that are unset (an emptied number, or Default):
   * kept in `overrides` so the field stays while the user types, and
   * removed when the edit is saved. Left out: none.
   */
  unset?: string[]
  /**
   * The key's own timing of the gesture in milliseconds (the double-click
   * window of a double click, the long-press time of a long press);
   * `null`: this computer's default. Always `null` for a single press.
   * Stored where it always was, with the key (`LayoutPage.gestures`).
   * Left out: `null`.
   */
  timing?: number | null
}

/** The key's timing a gesture uses, if it has one of its own. */
export function timingField(gesture: Gesture): TimingField | null {
  return gesture === "doubleClick"
    ? "doubleClickMs"
    : gesture === "longPress"
      ? "longPressMs"
      : null
}

/** The key's own value of the timing `gesture` uses; `null`: the default. */
function timingOf(
  layout: DeviceLayout,
  context: Pick<ActionEditContext, "pageId" | "control" | "gesture">,
): number | null {
  const field = timingField(context.gesture)
  if (!field) return null
  return keyTimings(layout, context.pageId, context.control)?.[field] ?? null
}

export interface ActionEdit {
  context: ActionEditContext
  /** What the gesture ran when the editor opened (an action without its overrides). */
  target: BindingTarget
  /** The values as they were then. */
  initial: ActionEditValues
  /** The values as typed now. */
  values: ActionEditValues
  /**
   * What is typed in the timing field, once something is: it only reaches
   * `values.timing` while it is valid, so an invalid entry is kept here,
   * counts as unsaved and keeps the edit from being saved.
   */
  timingText?: string
}

/** The values of a binding (and the key's timing for it), as the editor shows them. */
export function valuesOf(binding: ControlBinding, timing: number | null = null): ActionEditValues {
  return {
    label: binding.label ?? null,
    overrides: binding.target.type === "action" ? { ...(binding.target.overrides ?? {}) } : {},
    timing,
  }
}

/** The values of the gesture `context` names in `layout`; `null` if it has no binding. */
export function valuesAt(
  layout: DeviceLayout,
  context: Pick<ActionEditContext, "pageId" | "control" | "gesture">,
): ActionEditValues | null {
  const binding = bindingOf(layout, context)
  return binding ? valuesOf(binding, timingOf(layout, context)) : null
}

/** The edit of the gesture `context` names, from its binding now; `null` if it has none. */
export function openEdit(layout: DeviceLayout, context: ActionEditContext): ActionEdit | null {
  const binding = bindingOf(layout, context)
  if (!binding) return null
  const values = valuesOf(binding, timingOf(layout, context))
  return { context, target: binding.target, initial: values, values }
}

/** The binding of the gesture `context` names in `layout`, if any. */
export function bindingOf(
  layout: DeviceLayout,
  context: Pick<ActionEditContext, "pageId" | "control" | "gesture">,
): ControlBinding | undefined {
  return gestureBinding(layout, context.pageId, context.control, context.gesture)
}

function sameParameters(a: ActionParameters, b: ActionParameters): boolean {
  const keys = Object.keys(a)
  if (keys.length !== Object.keys(b).length) return false
  return keys.every((key) => key in b && JSON.stringify(a[key]) === JSON.stringify(b[key]))
}

/** The values as saved: unset overrides ({@link ActionEditValues.unset}) removed. */
export function effectiveValues(values: ActionEditValues): ActionEditValues {
  const unset = values.unset ?? []
  if (unset.length === 0) return values
  return {
    ...values,
    overrides: Object.fromEntries(
      Object.entries(values.overrides).filter(([key]) => !unset.includes(key)),
    ),
    unset: [],
  }
}

/** Whether two sets of values are the same (an empty label is none). */
export function sameValues(a: ActionEditValues, b: ActionEditValues): boolean {
  return (
    (a.label || null) === (b.label || null) &&
    sameParameters(a.overrides, b.overrides) &&
    (a.timing ?? null) === (b.timing ?? null)
  )
}

/** Why the timing typed into the edit cannot be used; `null` when it can (or none is typed). */
export function timingProblem(edit: ActionEdit | null): string | null {
  const field = edit ? timingField(edit.context.gesture) : null
  if (!edit || !field || edit.timingText === undefined) return null
  return timingError(field, edit.timingText)
}

/** Whether the edit has values that are not saved (an invalid timing typed too). */
export function isDirty(edit: ActionEdit | null): boolean {
  return edit !== null && (!sameValues(edit.initial, edit.values) || timingProblem(edit) !== null)
}

/**
 * Why the edit can no longer be applied to its gesture in `layout`:
 * `missing` (nothing is assigned to it now), `changed` (it runs something
 * else now); `null` when it can.
 */
export function staleness(layout: DeviceLayout, edit: ActionEdit): "missing" | "changed" | null {
  const binding = bindingOf(layout, edit.context)
  if (!binding) return "missing"
  return sameTarget(binding.target, edit.target) ? null : "changed"
}

/**
 * `layout` with what the edit changed on its gesture, and only there: the
 * binding the gesture has now keeps its trigger, look and target; the
 * label, each override and the key's timing are replaced only where the
 * editor changed them, so a change made meanwhile elsewhere (the key's
 * title in its header, an undo) stays. Refused, with why, when the gesture no longer runs what was
 * edited.
 */
export function applyEdit(
  layout: DeviceLayout,
  edit: ActionEdit,
): { layout: DeviceLayout } | { error: "missing" | "changed" } {
  const stale = staleness(layout, edit)
  const binding = bindingOf(layout, edit.context)
  if (stale || !binding) return { error: stale ?? "missing" }
  const { initial } = edit
  const values = effectiveValues(edit.values)
  let target: BindingTarget = binding.target
  if (binding.target.type === "action") {
    const overrides: ActionParameters = { ...(binding.target.overrides ?? {}) }
    for (const key of new Set([
      ...Object.keys(initial.overrides),
      ...Object.keys(values.overrides),
    ])) {
      const before = initial.overrides[key]
      const after = values.overrides[key]
      if (JSON.stringify(before) === JSON.stringify(after)) continue
      if (after === undefined) Reflect.deleteProperty(overrides, key)
      else overrides[key] = after
    }
    target = {
      type: "action",
      action: binding.target.action,
      ...(Object.keys(overrides).length > 0 ? { overrides } : {}),
    }
  }
  const label =
    (values.label || null) === (initial.label || null)
      ? (binding.label ?? null)
      : values.label || null
  let next = updateBinding(layout, edit.context.pageId, { ...binding, label, target })
  const field = timingField(edit.context.gesture)
  if (field && (values.timing ?? null) !== (initial.timing ?? null)) {
    next = setKeyTiming(
      next,
      edit.context.pageId,
      edit.context.control,
      field,
      values.timing ?? undefined,
    )
  }
  return { layout: next }
}
