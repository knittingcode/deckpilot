import { useContext, useState } from "react"
import { toast } from "sonner"

import { DialogsContext } from "@/components/dialogs/use-dialogs"
import {
  type ActionEdit,
  type ActionEditContext,
  type ActionEditValues,
  bindingOf,
  isDirty,
  openEdit,
  sameValues,
  staleness,
  valuesAt,
} from "@/components/gesture-editor/action-edit"
import { GESTURE_LABELS } from "@/components/gesture-editor/model"
import { i18n } from "@/i18n"
import { controlLabel, sameControl } from "@/lib/layout-model"
import type { ControlId, DeviceLayout, Gesture } from "@/lib/types"

/**
 * The gesture action editor of the Device Editor:
 * which gesture's assignment is open in place of the device preview, and
 * the values typed into it. The one copy of that state; the cards, the
 * editor and the guards read it from here.
 *
 * Unsaved values are never dropped without asking, as unsaved layout
 * changes are not (`editor:editing.discard`): opening another gesture,
 * going back to the preview and removing or replacing the open gesture's
 * action ask first; the shell's guard (profile, device, layout, leaving
 * the editor, quitting) counts them as unsaved changes of the editor.
 *
 * While nothing is typed the editor follows the draft: an undo shows the
 * values it restores, another action put on the gesture opens instead, and
 * the editor closes once the gesture has no action or another key or page
 * is shown. With values typed it stays as it is, and says when they can no
 * longer be saved to the gesture.
 */
export function useActionEdit({
  draft,
  profileId,
  modelId,
  pageId,
  focus,
}: {
  draft: DeviceLayout
  profileId: string
  modelId: string
  pageId: string
  /** The control the Inspector shows. */
  focus: ControlId | null
}) {
  const dialogs = useContext(DialogsContext)
  const [edit, setEdit] = useState<ActionEdit | null>(null)
  const [saving, setSaving] = useState(false)
  const [error, setError] = useState<string[] | null>(null)

  // Follow the draft and the selection while nothing is typed.
  if (edit && !isDirty(edit) && !saving) {
    const binding = bindingOf(draft, edit.context)
    const elsewhere =
      edit.context.pageId !== pageId ||
      edit.context.layoutId !== draft.id ||
      focus === null ||
      !sameControl(focus, edit.context.control)
    if (elsewhere || !binding) {
      setEdit(null)
      setError(null)
    } else {
      const now = valuesAt(draft, edit.context)
      if (staleness(draft, edit) !== null || !now || !sameValues(now, edit.initial)) {
        setEdit(openEdit(draft, edit.context))
      }
    }
  }

  const dirty = isDirty(edit)

  /**
   * Whether the open values may be dropped: `true` when there are none or
   * the user discards them (they are then dropped).
   */
  const confirmDiscard = async (): Promise<boolean> => {
    if (!edit || !isDirty(edit)) return true
    const names = {
      control: controlLabel(edit.context.control),
      gesture: GESTURE_LABELS[edit.context.gesture].toLowerCase(),
    }
    if (!dialogs) {
      toast.warning(i18n.t("editor:gesture.actionEditor.unsavedWarning", names))
      return false
    }
    const discard = await dialogs.destructive({
      title: i18n.t("editor:gesture.actionEditor.discard.title", names),
      description: i18n.t("editor:gesture.actionEditor.discard.description", names),
      confirmLabel: i18n.t("editor:editing.discard.confirm"),
    })
    if (discard) {
      // Back to what the gesture has; following the draft takes it from there.
      setEdit((current) => {
        if (!current) return current
        const { context, target, initial } = current
        return { context, target, initial, values: initial }
      })
      setError(null)
    }
    return discard
  }

  const contextOf = (control: ControlId, gesture: Gesture): ActionEditContext => ({
    profileId,
    modelId,
    layoutId: draft.id,
    pageId,
    control,
    gesture,
  })

  return {
    edit,
    dirty,
    saving,
    error,
    /** Why the values can no longer be saved to their gesture, if they cannot. */
    stale: edit ? staleness(draft, edit) : null,
    /** The open gesture, if it is one of `control`'s on the page shown. */
    editingOf: (control: ControlId): Gesture | null =>
      edit && edit.context.pageId === pageId && sameControl(edit.context.control, control)
        ? edit.context.gesture
        : null,
    /**
     * Opens the editor of `gesture` of `control` (on the page shown),
     * asking first when another gesture has unsaved values.
     */
    open: async (control: ControlId, gesture: Gesture) => {
      if (edit && edit.context.pageId === pageId && sameControl(edit.context.control, control)) {
        if (edit.context.gesture === gesture) return
      }
      if (!(await confirmDiscard())) return
      const next = openEdit(draft, contextOf(control, gesture))
      setEdit(next)
      setError(null)
    },
    /** Opens it without asking, when nothing is typed (after a drop of a draft). */
    openUnasked: (control: ControlId, gesture: Gesture) => {
      if (isDirty(edit)) return
      setEdit(openEdit(draft, contextOf(control, gesture)))
      setError(null)
    },
    /** The values typed; `timingText`: what is in the timing field now, when it was typed. */
    setValues: (values: ActionEditValues, timingText?: string) => {
      setEdit((current) =>
        current
          ? {
              ...current,
              values,
              ...(timingText === undefined ? {} : { timingText }),
            }
          : current,
      )
    },
    /** Back to the device preview, asking first over unsaved values. */
    close: async () => {
      if (!(await confirmDiscard())) return false
      setEdit(null)
      setError(null)
      return true
    },
    /** Cancel: drops the values without asking and shows the preview again. */
    cancel: () => {
      setEdit(null)
      setError(null)
    },
    confirmDiscard,
    setSaving,
    setError,
    /** After a save: the editor closes. */
    saved: () => {
      setEdit(null)
      setError(null)
    },
  }
}

export type ActionEditState = ReturnType<typeof useActionEdit>
