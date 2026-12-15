import { useDroppable } from "@dnd-kit/core"
import {
  ArrowLeft,
  CircleHelp,
  Folder,
  HandGrab,
  Info,
  ListOrdered,
  MousePointerClick,
  Pencil,
  Plus,
  SlidersHorizontal,
  Tag,
  Timer,
  TriangleAlert,
  X,
} from "lucide-react"
import { type KeyboardEvent, type MouseEvent, type ReactNode, useState } from "react"

import { ActionIcon } from "@/components/action-icon"
import { ContextMigrations, type MigrationOffer } from "@/components/context-migrations"
import { IncompatibleNote } from "@/components/incompatible-note"
import { MissingActionNote } from "@/components/missing-action-note"
import { NeedsConfiguration } from "@/components/needs-configuration"
import { Button } from "@/components/ui/button"
import { Label } from "@/components/ui/label"
import { Tooltip, TooltipContent, TooltipProvider, TooltipTrigger } from "@/components/ui/tooltip"
import { useTranslation } from "@/i18n"
import type { MissingAction } from "@/lib/action-availability"
import { missingForUse } from "@/lib/draft-actions"
import { targetLabel } from "@/lib/layout-model"
import { actionTypeName } from "@/lib/system-actions"
import type {
  ActionType,
  BindingTarget,
  ControlBinding,
  DeviceLayout,
  Profile,
  Trigger,
} from "@/lib/types"
import { useKeyboardPlacement } from "@/layout-editor/keyboard-place"
import { cn } from "@/lib/utils"

import { TIMING_LIMITS, type TimingField } from "./model"

/** One option of the target selects; the layout editor's `TargetGroup`. */
export interface GestureTargetGroup {
  label: string
  options: {
    value: string
    label: string
    target: BindingTarget
    unavailable?: string
    /** With `unavailable`: it still runs, it only cannot be changed here. */
    readOnly?: boolean
    /** An action's own icon, shown with its name on the card. */
    icon?: string | null
    /** With `unavailable`: why its plugin cannot run it, for the card to explain. */
    missing?: MissingAction
  }[]
}

/** The option of `value` when it cannot be placed now. */
function unavailableIn(
  groups: GestureTargetGroup[],
  value: string,
): { reason: string; readOnly: boolean; missing?: MissingAction } | undefined {
  for (const group of groups) {
    const found = group.options.find((o) => o.value === value)
    if (found?.unavailable !== undefined) {
      return {
        reason: found.unavailable,
        readOnly: found.readOnly === true,
        ...(found.missing ? { missing: found.missing } : {}),
      }
    }
    if (found) return undefined
  }
  return undefined
}

/**
 * Why a target already assigned cannot run now; it stays assigned. A
 * read-only one does run, it only cannot be changed here.
 */
function UnavailableNote({ note }: { note: { reason: string; readOnly: boolean } | undefined }) {
  const { t } = useTranslation()
  if (!note) return null
  return (
    <p
      className={note.readOnly ? "text-xs text-muted-foreground" : "text-xs text-destructive"}
      role="note"
    >
      {note.readOnly
        ? t("editor:gesture.readOnly", { reason: note.reason })
        : t("editor:gesture.unavailable", { reason: note.reason })}
    </p>
  )
}

/** The key's own timing a gesture uses, when it is not this computer's default. */
export interface CustomTiming {
  field: TimingField
  ms: number
  /** This computer's default. */
  fallback: number
}

/** What a gesture's card and its action editor say about why it may not run. */
export interface GestureNotesProps {
  binding: ControlBinding
  groups: GestureTargetGroup[]
  encode: (target: BindingTarget | undefined) => string
  /** Why the binding is kept but not run, if it is. */
  notRun?: string | undefined
  /** What the kept binding can become (its action's contexts), if anything. */
  migrate?: MigrationOffer | undefined
  /** The assigned action only shows something on the key: its press does nothing. */
  displayOnly?: boolean
  details?: GestureCardProps["details"]
  /** Removes the assignment (offered with a missing plugin), if it can be here. */
  onRemove?: () => void
}

/**
 * Why an assigned gesture does not run, or not as it looks, in full: its
 * plugin is missing (and how to get it back), it cannot be run or changed
 * now, it cannot run from this gesture (and what it can become), or it only
 * shows something. In the gesture's action editor; on the card of a
 * gesture without one (the raw release).
 */
export function GestureNotes(props: GestureNotesProps) {
  const { t } = useTranslation()
  const { binding } = props
  const notes = unavailableIn(props.groups, props.encode(binding.target))
  return (
    <>
      {notes?.missing ? (
        // Its plugin is missing: the gesture says why and how to get it
        // back; its assignment and settings stay as they are.
        <MissingActionNote
          missing={notes.missing}
          target={binding.target}
          actions={props.details?.profile.actions ?? []}
          types={props.details?.types ?? []}
          projects={props.details?.profile.projects ?? []}
          title={binding.label}
          replaceByDrop
          {...(props.onRemove ? { onRemove: props.onRemove } : {})}
        />
      ) : (
        <UnavailableNote note={notes} />
      )}
      <IncompatibleNote reason={props.notRun} />
      <ContextMigrations offer={props.migrate} />
      {props.displayOnly && (
        <p className="text-xs text-muted-foreground" role="note">
          {t("editor:context.displayOnly")}
        </p>
      )}
    </>
  )
}

export interface GestureCardProps {
  /** The base of the card's element ids. */
  id: string
  /** The gesture's name, e.g. "Double click" or "Single press". */
  title: string
  /** What the gesture (or the raw release) is bound as now. */
  trigger: Trigger
  binding: ControlBinding | undefined
  /** Every target the chooser offers. */
  groups: GestureTargetGroup[]
  encode: (target: BindingTarget | undefined) => string
  decode: (value: string) => BindingTarget | null
  /** Assigns the chosen target; `null` removes the assignment. */
  onAssign: (target: BindingTarget | null) => void
  /** Why `target` cannot run from this control for `trigger`; `null` when it can. */
  incompatible?: (target: BindingTarget, trigger: Trigger) => string | null
  /** Why the binding is kept but not run, if it is. */
  notRun?: string | undefined
  /** What the kept binding can become (its action's contexts), if anything. */
  migrate?: MigrationOffer | undefined
  /** The assigned action only shows something on the key: its press does nothing. */
  displayOnly?: boolean
  /**
   * The card's drop target id (gestures in the layout editor's drag and
   * drop); `droppable`: it takes drops now (its card is in view).
   */
  slot?: string
  droppable?: boolean
  /** The page shown, for refusing a drop of a page onto itself. */
  pageId?: string
  /** What the gesture does, behind a help icon next to its name. */
  help?: string
  /** The key's own timing this gesture uses, shown as a status (edited in its action editor). */
  customTiming?: CustomTiming
  /**
   * What the summary of the assignment reads: the names of targets and
   * whether its required settings are filled in.
   */
  details?: {
    draft: DeviceLayout
    profile: Pick<Profile, "actions" | "workflows" | "projects">
    types: ActionType[]
  }
  /**
   * Opens the assignment's editor (its label, parameter overrides, steps,
   * the key's timing), in place of the device preview; without it the card
   * only takes drops and says in full why its assignment may not run.
   */
  onEdit?: () => void
  /** The assignment is the one open in the editor now. */
  editing?: boolean
}

/** Whether a double-click landed on one of the card's own controls (its buttons). */
function onControl(event: MouseEvent<HTMLElement>): boolean {
  const control = (event.target as Element).closest("button, a, input, select, textarea")
  return control !== null && event.currentTarget.contains(control)
}

/**
 * One gesture of a key as a compact card of one size: its name, the
 * action it runs and that action's type, and a row of small status marks
 * (needs configuration, overridden parameters, its own label, the key's
 * own timing, why it may not run). Everything else is edited in the
 * gesture's action editor, which a double-click, Enter or Space on the
 * card, or its pencil (for touch), opens. A click only focuses the card;
 * nothing on it ever runs the action. An empty card is where an action
 * from the Action Library is dropped. The same card for every gesture, and
 * for the raw release.
 */
export function GestureCard(props: GestureCardProps) {
  const { t } = useTranslation()
  const { id, title, binding, slot } = props
  const { setNodeRef, isOver, active } = useDroppable({
    id: slot ?? `${id}-card`,
    disabled: slot === undefined || props.droppable !== true,
  })
  const refused =
    active !== null &&
    dropRefused(active.data.current, props.trigger, props.incompatible, props.pageId)
  // While something is dragged, a card that takes it says so (an assigned
  // one too: a drop replaces what it does), and the one under the pointer
  // says whether the drop is taken.
  const drop =
    slot === undefined || props.droppable !== true || active === null
      ? undefined
      : isOver
        ? refused
          ? "rejected"
          : "accepted"
        : refused
          ? undefined
          : "available"
  const onEdit = binding ? props.onEdit : undefined
  // Never while something is dragged: a drop is not an edit.
  const openEditor = () => {
    if (active === null) onEdit?.()
  }
  return (
    <div
      ref={setNodeRef}
      role="group"
      aria-labelledby={`${id}-label`}
      aria-describedby={onEdit ? `${id}-hint` : undefined}
      data-slot="gesture-card"
      data-gesture-slot={slot === undefined ? undefined : binding ? "filled" : "empty"}
      data-drop={drop}
      data-editing={props.editing ? "" : undefined}
      aria-current={props.editing ? "true" : undefined}
      tabIndex={onEdit ? 0 : undefined}
      onDoubleClick={
        onEdit
          ? (event) => {
              if (onControl(event)) return
              event.preventDefault()
              openEditor()
            }
          : undefined
      }
      onKeyDown={
        onEdit
          ? (event: KeyboardEvent<HTMLDivElement>) => {
              // The card itself, not one of its buttons.
              if (event.target !== event.currentTarget) return
              if (event.key !== "Enter" && event.key !== " ") return
              event.preventDefault()
              openEditor()
            }
          : undefined
      }
      className={cn(
        // The state is the border's colour and style, never its width.
        "flex min-w-0 flex-1 flex-col gap-2 rounded-lg border bg-card p-3 text-card-foreground transition-[border-color,background-color,box-shadow]",
        !binding && "border-dashed",
        onEdit &&
          "cursor-default outline-none select-none focus-visible:border-ring focus-visible:ring-[3px] focus-visible:ring-ring/50",
        props.editing && drop === undefined && "border-workspace-selection",
        drop === "available" && "border-workspace-selection/50",
        drop === "accepted" && "border-workspace-selection bg-workspace-selection/5",
        drop === "rejected" && "border-destructive",
      )}
    >
      <div className="flex min-h-6 items-start gap-2">
        <div className="flex min-w-0 flex-1 items-start gap-1.5">
          <Label
            id={`${id}-label`}
            // Long names (Polish) wrap within the header.
            className="min-w-0 pt-0.5 leading-snug break-words"
          >
            {title}
          </Label>
          {props.help && <HelpTip title={title} text={props.help} />}
        </div>
        {onEdit && (
          // Visible, for touch: no double tap needed.
          <Button
            variant="ghost"
            size="icon-xs"
            aria-label={t("editor:gesture.edit", { gesture: title })}
            title={t("editor:gesture.editTitle", { gesture: title.toLowerCase() })}
            onClick={openEditor}
          >
            <Pencil />
          </Button>
        )}
        {binding && (
          <Button
            variant="ghost"
            size="icon-xs"
            className="-mr-1"
            aria-label={t("editor:gesture.remove", { gesture: title })}
            title={t("editor:gesture.removeTitle", { gesture: title.toLowerCase() })}
            onClick={() => {
              props.onAssign(null)
            }}
          >
            <X />
          </Button>
        )}
      </div>
      {binding ? (
        <AssignedTarget
          id={id}
          binding={binding}
          value={props.encode(binding.target)}
          groups={props.groups}
          details={props.details}
        />
      ) : (
        <EmptySlot id={id} title={title} slot={slot} />
      )}
      {binding && (
        <StatusMarks
          binding={binding}
          groups={props.groups}
          encode={props.encode}
          details={props.details}
          customTiming={props.customTiming}
          // Without an editor (the raw release) the card says it in full.
          problems={onEdit !== undefined}
          notRun={props.notRun}
          displayOnly={props.displayOnly}
        />
      )}
      {binding && !onEdit && (
        <GestureNotes
          binding={binding}
          groups={props.groups}
          encode={props.encode}
          notRun={props.notRun}
          migrate={props.migrate}
          displayOnly={props.displayOnly}
          details={props.details}
          onRemove={() => {
            props.onAssign(null)
          }}
        />
      )}
      {onEdit && (
        <span id={`${id}-hint`} className="sr-only">
          {t("editor:gesture.card.hint")}
        </span>
      )}
    </div>
  )
}

/**
 * A help icon next to a gesture's name: its tooltip (in a portal, so the
 * cards' clipping never cuts it) opens on hover and on keyboard focus, and
 * a click or tap toggles it.
 */
function HelpTip({ title, text }: { title: string; text: string }) {
  const { t } = useTranslation()
  const [open, setOpen] = useState(false)
  return (
    <TooltipProvider delayDuration={200}>
      <Tooltip open={open} onOpenChange={setOpen}>
        <TooltipTrigger asChild>
          <button
            type="button"
            data-slot="gesture-card-help"
            aria-label={t("editor:gesture.help", { gesture: title })}
            className="mt-0.5 inline-flex size-5 shrink-0 items-center justify-center rounded-sm text-muted-foreground outline-none hover:text-foreground focus-visible:ring-[3px] focus-visible:ring-ring/50"
            onClick={(event) => {
              // A click (or a tap, which opens no tooltip) toggles it.
              event.preventDefault()
              setOpen(!open)
            }}
          >
            <CircleHelp aria-hidden className="size-3.5" />
          </button>
        </TooltipTrigger>
        <TooltipContent side="top" className="max-w-72">
          {text}
        </TooltipContent>
      </Tooltip>
    </TooltipProvider>
  )
}

/**
 * Whether what is dragged over a card is refused there: anything but an
 * action type, a new Multi Action or a target (an action, a workflow, a
 * page other than this one), or a target that cannot run from this
 * gesture. Dropping it is refused by the editor's drop path, as before.
 */
function dropRefused(
  dragged: unknown,
  trigger: Trigger,
  incompatible: GestureCardProps["incompatible"],
  pageId: string | undefined,
): boolean {
  const source = dragged as { type?: string; target?: BindingTarget } | undefined
  if (source?.type === "actionType" || source?.type === "newMultiAction") return false
  if (source?.type !== "target" || !source.target) return true
  if (source.target.type === "openPage" && source.target.page === pageId) return true
  // A stateful key needs gestures: never on the raw release.
  if (source.target.type === "stateful" && trigger.type === "release") return true
  return Boolean(incompatible?.(source.target, trigger))
}

/** The option of the target `value` among `groups`, if it is offered. */
function optionOf(groups: GestureTargetGroup[], value: string) {
  for (const group of groups) {
    const found = group.options.find((o) => o.value === value)
    if (found) return found
  }
  return undefined
}

/** The icon of an assigned target: the action's own, else its kind's. */
export function TargetIcon({
  target,
  icon,
  className,
}: {
  target: BindingTarget
  icon: string | null | undefined
  className: string
}) {
  switch (target.type) {
    case "action":
      return <ActionIcon name={icon} className={className} />
    case "workflow":
      return <ListOrdered aria-hidden className={className} />
    case "openPage":
      return <Folder aria-hidden className={className} />
    case "back":
      return <ArrowLeft aria-hidden className={className} />
    case "stateful":
      return <Timer aria-hidden className={className} />
  }
}

/**
 * What kind of thing a gesture runs, in words: an action's type (in the
 * window's language for built-in ones), a Multi Action or a workflow,
 * navigation, the Work Session controller.
 */
function useKindOf() {
  const { t } = useTranslation()
  return (target: BindingTarget, details: GestureCardProps["details"]): string => {
    switch (target.type) {
      case "action": {
        const action = details?.profile.actions.find((a) => a.id === target.action)
        const type = action ? details?.types.find((c) => c.id === action.actionType) : undefined
        return type ? actionTypeName(type) : t("editor:drag.action")
      }
      case "workflow": {
        const workflow = details?.profile.workflows.find((w) => w.id === target.workflow)
        return workflow && !workflow.graph
          ? t("editor:library.multiAction")
          : t("editor:drag.workflow")
      }
      case "openPage":
      case "back":
        return t("editor:targets.navigation")
      case "stateful":
        return t("editor:targets.workSessionController")
    }
  }
}

/**
 * What an assigned gesture does: its icon, its name and its kind, for
 * information only. It never opens a menu; the Action Library is the one
 * way to choose: another action dragged onto the card replaces it, its X
 * removes it.
 */
function AssignedTarget({
  id,
  binding,
  value,
  groups,
  details,
}: {
  id: string
  binding: ControlBinding
  /** The target encoded as the groups' option values. */
  value: string
  groups: GestureTargetGroup[]
  details: GestureCardProps["details"]
}) {
  const { t } = useTranslation()
  const kindOf = useKindOf()
  const target = binding.target
  const option = optionOf(groups, value)
  const action =
    target.type === "action"
      ? details?.profile.actions.find((a) => a.id === target.action)
      : undefined
  const name =
    option?.label ??
    (details
      ? targetLabel(target, details.profile.actions, details.profile.workflows, details.draft)
      : t("editor:drag.missingAction"))
  const kind = kindOf(target, details)
  return (
    <div
      id={id}
      data-slot="gesture-card-action"
      className="flex min-w-0 items-center gap-2 rounded-md bg-muted/40 px-2 py-1.5"
    >
      <TargetIcon
        target={target}
        icon={action?.icon ?? option?.icon}
        className="size-4 shrink-0 text-muted-foreground"
      />
      <div className="grid min-w-0 flex-1">
        <span data-slot="gesture-card-name" className="truncate text-sm" title={name}>
          {name}
        </span>
        <span
          data-slot="gesture-card-type"
          className="truncate text-xs text-muted-foreground"
          title={kind}
        >
          {kind}
        </span>
      </div>
    </div>
  )
}

/**
 * The body of a gesture with nothing assigned: where an action from the
 * Action Library is dropped, and (in the layout editor) "Add action",
 * which takes the focus to the library's search to pick one: dragged here,
 * or Enter on it (layout-editor/keyboard-place.ts).
 */
function EmptySlot({ id, title, slot }: { id: string; title: string; slot?: string }) {
  const { t } = useTranslation()
  const placement = useKeyboardPlacement()
  const droppable = slot !== undefined
  return (
    <div
      id={id}
      data-slot="gesture-card-empty"
      aria-label={t("editor:gesture.empty.label", { gesture: title })}
      aria-description={t("editor:gesture.empty.description")}
      className="flex min-h-16 w-full flex-1 flex-col items-center justify-center gap-1.5 rounded-md p-2 text-center text-xs text-muted-foreground"
    >
      {droppable ? (
        <HandGrab aria-hidden className="size-5 opacity-70" />
      ) : (
        <MousePointerClick aria-hidden className="size-5 opacity-70" />
      )}
      {t("editor:gesture.empty.drop")}
      {droppable && (
        <Button
          variant="outline"
          size="xs"
          data-slot="gesture-card-add"
          aria-label={t("editor:gesture.empty.addLabel", { gesture: title })}
          title={t("editor:gesture.empty.addTitle")}
          onClick={() => {
            // Enter on an entry of the library then assigns it to this card.
            placement?.chooseSlot(slot, title)
            focusLibrary()
          }}
        >
          <Plus /> {t("editor:gesture.empty.add")}
        </Button>
      )}
    </div>
  )
}

/** Takes the focus to the Action Library's search, where an action is picked to drag. */
function focusLibrary() {
  const search = document.querySelector<HTMLInputElement>(
    '[data-slot="library-dock"] input[type="search"]',
  )
  if (!search) return
  search.scrollIntoView({ block: "nearest" })
  search.focus()
  search.select()
}

/** One line of one height, whatever is set: cards keep their size. */
const STATUS_ROW = "flex h-5 min-w-0 items-center gap-1 overflow-hidden"

interface Mark {
  key: string
  icon: ReactNode
  /** What the mark shows next to its icon, if anything. */
  short?: string
  /** What it says in full: its tooltip and its accessible text. */
  full: string
  destructive?: boolean
}

/**
 * A row of small marks of one height under what a gesture runs: needs
 * configuration, how many parameters it overrides, its own label, the
 * key's own timing and (with an editor to explain them) why it may not
 * run. Each says in full what it means in its tooltip and to assistive
 * technology.
 */
function StatusMarks({
  binding,
  groups,
  encode,
  details,
  customTiming,
  problems,
  notRun,
  displayOnly,
}: {
  binding: ControlBinding | undefined
  groups: GestureTargetGroup[]
  encode: GestureCardProps["encode"]
  details: GestureCardProps["details"]
  customTiming: CustomTiming | undefined
  problems: boolean
  notRun: string | undefined
  displayOnly: boolean | undefined
}) {
  const { t } = useTranslation()
  const target = binding?.target
  const marks: Mark[] = []
  if (binding && target && problems) {
    const notes = unavailableIn(groups, encode(target))
    if (notes?.missing) {
      marks.push({
        key: "missing",
        icon: <TriangleAlert />,
        short: t("editor:gesture.status.missing"),
        full: t("editor:gesture.unavailable", { reason: notes.reason }),
        destructive: true,
      })
    } else if (notes) {
      marks.push({
        key: notes.readOnly ? "readOnly" : "unavailable",
        icon: notes.readOnly ? <Info /> : <TriangleAlert />,
        short: notes.readOnly
          ? t("editor:gesture.status.readOnly")
          : t("editor:gesture.status.unavailable"),
        full: notes.readOnly
          ? t("editor:gesture.readOnly", { reason: notes.reason })
          : t("editor:gesture.unavailable", { reason: notes.reason }),
        destructive: !notes.readOnly,
      })
    }
    if (notRun) {
      marks.push({
        key: "notRun",
        icon: <TriangleAlert />,
        short: t("editor:gesture.status.notRun"),
        full: notRun,
        destructive: true,
      })
    }
    if (displayOnly) {
      marks.push({
        key: "displayOnly",
        icon: <Info />,
        short: t("editor:gesture.status.displayOnly"),
        full: t("editor:context.displayOnly"),
      })
    }
  }
  if (target?.type === "action") {
    const count = Object.keys(target.overrides ?? {}).length
    if (count > 0) {
      marks.push({
        key: "overrides",
        icon: <SlidersHorizontal />,
        short: String(count),
        full: t("editor:gesture.summary.overrides", { count }),
      })
    }
  }
  if (binding?.label) {
    marks.push({
      key: "label",
      icon: <Tag />,
      full: t("editor:gesture.summary.label", { label: binding.label }),
    })
  }
  if (customTiming) {
    marks.push({
      key: "timing",
      icon: <Timer />,
      short: t("editor:gesture.status.ms", { ms: customTiming.ms }),
      full: t("editor:gesture.status.timing", {
        label: TIMING_LIMITS[customTiming.field].label,
        ms: customTiming.ms,
        fallback: customTiming.fallback,
      }),
    })
  }
  // A draft: its required settings are not all filled in yet.
  const incomplete =
    target?.type === "action" && details
      ? missingForUse(target.action, target.overrides, details.profile.actions, (id) =>
          details.types.find((type) => type.id === id),
        ).length > 0
      : false
  const name =
    target && details
      ? targetLabel(target, details.profile.actions, details.profile.workflows, details.draft)
      : undefined
  if (!incomplete && marks.length === 0) {
    // Nothing to mark: the same height all the same.
    return <div data-slot="gesture-card-status" aria-hidden className={STATUS_ROW} />
  }
  return (
    <ul
      data-slot="gesture-card-status"
      aria-label={t("editor:gesture.status.label")}
      className={STATUS_ROW}
    >
      {incomplete && (
        <li className="flex shrink-0">
          <NeedsConfiguration name={name} />
        </li>
      )}
      {marks.map((mark) => (
        <li
          key={mark.key}
          data-status={mark.key}
          title={mark.full}
          className={cn(
            "inline-flex h-5 min-w-0 shrink-0 items-center gap-1 rounded-sm border px-1.5 text-[11px] text-muted-foreground tabular-nums [&_svg]:size-3 [&_svg]:shrink-0",
            mark.destructive && "border-destructive/60 text-destructive",
          )}
        >
          <span aria-hidden className="inline-flex min-w-0 items-center gap-1">
            {mark.icon}
            {mark.short && <span className="truncate">{mark.short}</span>}
          </span>
          <span className="sr-only">{mark.full}</span>
        </li>
      ))}
    </ul>
  )
}
