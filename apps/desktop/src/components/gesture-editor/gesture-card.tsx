import { useDroppable } from "@dnd-kit/core"
import {
  ArrowLeft,
  CircleHelp,
  Folder,
  HandGrab,
  ListOrdered,
  MousePointerClick,
  Pencil,
  Timer,
  X,
} from "lucide-react"
import { useState } from "react"

import { ActionIcon } from "@/components/action-icon"
import { IncompatibleNote } from "@/components/incompatible-note"
import { MissingActionNote } from "@/components/missing-action-note"
import { missingForUse } from "@/lib/draft-actions"
import { NeedsConfiguration } from "@/components/needs-configuration"
import { Button } from "@/components/ui/button"
import { Input } from "@/components/ui/input"
import { Label } from "@/components/ui/label"
import { Tooltip, TooltipContent, TooltipProvider, TooltipTrigger } from "@/components/ui/tooltip"
import { useTranslation } from "@/i18n"
import type { MissingAction } from "@/lib/action-availability"
import { targetLabel } from "@/lib/layout-model"
import type {
  ActionType,
  BindingTarget,
  ControlBinding,
  DeviceLayout,
  Profile,
  Trigger,
} from "@/lib/types"
import { cn } from "@/lib/utils"

import { TIMING_LIMITS, timingError, type TimingField } from "./model"
import { ContextMigrations, type MigrationOffer } from "@/components/context-migrations"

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

/** A timing of the key shown in a gesture's card. */
export interface CardTiming {
  id: string
  field: TimingField
  value: number | undefined
  fallback: number
  onCommit: (value: number | undefined) => void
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
  /** The key's timing this gesture uses, edited here. */
  timing?: CardTiming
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
   * Opens the assignment's editor (its label, parameter overrides, steps),
   * in place of the device preview; without it the card only chooses.
   */
  onEdit?: () => void
  /** The assignment is the one open in the editor now. */
  editing?: boolean
}

/**
 * One gesture of a key as a card: its name, what it does (or a compact
 * "Add action" when nothing) with a summary of how it is set up, and the
 * buttons that edit and remove the assignment. Its settings are edited in
 * the gesture's action editor, never in the card, so cards stay compact
 * whatever the action. The same card for every gesture, and for the raw
 * release.
 */
export function GestureCard(props: GestureCardProps) {
  const { t } = useTranslation()
  const { id, title, binding, slot } = props
  const { setNodeRef, isOver, active } = useDroppable({
    id: slot ?? `${id}-card`,
    disabled: slot === undefined || props.droppable !== true,
  })
  const notes = binding ? unavailableIn(props.groups, props.encode(binding.target)) : undefined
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
  return (
    <div
      ref={setNodeRef}
      role="group"
      aria-labelledby={`${id}-label`}
      data-slot="gesture-card"
      data-gesture-slot={slot === undefined ? undefined : binding ? "filled" : "empty"}
      data-drop={drop}
      data-editing={props.editing ? "" : undefined}
      aria-current={props.editing ? "true" : undefined}
      className={cn(
        // The state is the border's colour and style, never its width.
        "flex min-w-0 flex-1 flex-col gap-2 rounded-lg border bg-card p-3 text-card-foreground transition-[border-color,background-color,box-shadow]",
        !binding && "border-dashed",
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
        {binding && props.onEdit && (
          <Button
            variant="ghost"
            size="icon-xs"
            aria-label={t("editor:gesture.edit", { gesture: title })}
            title={t("editor:gesture.editTitle", { gesture: title.toLowerCase() })}
            aria-pressed={props.editing === true}
            onClick={props.onEdit}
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
        <EmptySlot id={id} title={title} droppable={slot !== undefined} />
      )}
      {binding && notes?.missing ? (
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
          onRemove={() => {
            props.onAssign(null)
          }}
        />
      ) : (
        <UnavailableNote note={notes} />
      )}
      <IncompatibleNote reason={binding ? props.notRun : undefined} />
      {binding && <ContextMigrations offer={props.migrate} />}
      {binding && props.displayOnly && (
        <p className="text-xs text-muted-foreground" role="note">
          {t("editor:context.displayOnly")}
        </p>
      )}
      {binding && props.details && <AssignmentSummary binding={binding} details={props.details} />}
      {props.timing && <TimingInput key={props.timing.id} {...props.timing} />}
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
 * What an assigned gesture does: its icon and name, for information only.
 * It never opens a menu; the Action Library is the one way to choose:
 * another action dragged onto the card replaces it, its X removes it.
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
  // A draft: its required settings are not all filled in yet.
  const incomplete =
    target.type === "action" && details
      ? missingForUse(target.action, target.overrides, details.profile.actions, (id) =>
          details.types.find((type) => type.id === id),
        ).length > 0
      : false
  return (
    <div
      id={id}
      data-slot="gesture-card-action"
      className="flex min-w-0 items-center gap-2 rounded-md bg-muted/40 px-2 py-1.5 text-sm"
    >
      <TargetIcon
        target={target}
        icon={action?.icon ?? option?.icon}
        className="size-4 shrink-0 text-muted-foreground"
      />
      <span className="min-w-0 flex-1 truncate" title={name}>
        {name}
      </span>
      {incomplete && <NeedsConfiguration name={name} className="shrink-0" />}
    </div>
  )
}

/**
 * The body of a gesture with nothing assigned: where an action from the
 * Action Library is dropped. Not a control of its own: nothing opens.
 */
function EmptySlot({ id, title, droppable }: { id: string; title: string; droppable: boolean }) {
  const { t } = useTranslation()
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
    </div>
  )
}

/**
 * How an assigned gesture is set up, in a line: its own label and how many
 * of its action's parameters it overrides. Edited in the action editor.
 */
function AssignmentSummary({
  binding,
  details,
}: {
  binding: ControlBinding
  details: NonNullable<GestureCardProps["details"]>
}) {
  const { t } = useTranslation()
  const target = binding.target
  const action =
    target.type === "action"
      ? details.profile.actions.find((a) => a.id === target.action)
      : undefined
  const type = action ? details.types.find((c) => c.id === action.actionType) : undefined
  const count = target.type === "action" ? Object.keys(target.overrides ?? {}).length : 0
  const parts: string[] = []
  if (binding.label) parts.push(t("editor:gesture.summary.label", { label: binding.label }))
  if (type && type.parameters.length > 0) {
    parts.push(
      count > 0
        ? t("editor:gesture.summary.overrides", { count })
        : t("editor:gesture.summary.inherits"),
    )
  }
  if (parts.length === 0) return null
  return (
    <p
      data-slot="gesture-card-summary"
      className="min-w-0 truncate text-xs text-muted-foreground"
      title={parts.join(" · ")}
    >
      {parts.join(" · ")}
    </p>
  )
}

/**
 * A timing of the key in milliseconds. Empty uses the default. Values out of
 * range are explained and not applied.
 */
function TimingInput({ id, field, value, fallback, onCommit }: CardTiming) {
  const { t } = useTranslation()
  const { min, max, label } = TIMING_LIMITS[field]
  const [text, setText] = useState(value === undefined ? "" : String(value))
  // Follow changes made elsewhere (undo, "Use default"), not the typing.
  const [shown, setShown] = useState(value)
  if (shown !== value) {
    setShown(value)
    setText(value === undefined ? "" : String(value))
  }
  const error = timingError(field, text)
  return (
    <div className="mt-auto grid gap-1 border-t pt-2">
      <Label htmlFor={id} className="leading-snug">
        {t("editor:gesture.timing.label", { label })}
      </Label>
      <div className="flex flex-wrap items-center gap-2">
        <Input
          id={id}
          type="number"
          inputMode="numeric"
          min={min}
          max={max}
          step={10}
          className="w-28"
          placeholder={t("editor:gesture.timing.placeholder", { ms: fallback })}
          value={text}
          aria-invalid={error ? true : undefined}
          aria-describedby={`${id}-hint${error ? ` ${id}-error` : ""}`}
          onChange={(e) => {
            const next = e.target.value
            setText(next)
            if (timingError(field, next) === null) {
              onCommit(next.trim() === "" ? undefined : Number(next))
            }
          }}
        />
        {value !== undefined && (
          <Button
            variant="ghost"
            size="sm"
            aria-label={t("editor:gesture.timing.useDefaultLabel", { label: label.toLowerCase() })}
            onClick={() => {
              setText("")
              onCommit(undefined)
            }}
          >
            {t("editor:gesture.timing.useDefault")}
          </Button>
        )}
      </div>
      <p id={`${id}-hint`} className="text-xs text-muted-foreground">
        {value === undefined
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
