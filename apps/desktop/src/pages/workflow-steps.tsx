import { NeedsConfiguration } from "@/components/needs-configuration"
import { missingParameters } from "@/lib/action-completeness"
import {
  DndContext,
  KeyboardSensor,
  PointerSensor,
  closestCenter,
  useSensor,
  useSensors,
  type DragEndEvent,
} from "@dnd-kit/core"
import {
  SortableContext,
  sortableKeyboardCoordinates,
  useSortable,
  verticalListSortingStrategy,
} from "@dnd-kit/sortable"
import { CSS } from "@dnd-kit/utilities"
import {
  ArrowDown,
  ArrowUp,
  Copy,
  GripVertical,
  Play,
  Plus,
  Save,
  Timer,
  Trash2,
  X,
} from "lucide-react"
import { useState } from "react"
import { toast } from "sonner"

import { ErrorNotice } from "@/components/page"
import { ParameterField } from "@/components/parameter-field"
import { UsageList } from "@/components/usage-list"
import { WorkflowDeleteDialog } from "@/components/workflow-delete-dialog"
import { Button } from "@/components/ui/button"
import { Panel } from "@/components/settings-layout"
import { Checkbox } from "@/components/ui/checkbox"
import { Input } from "@/components/ui/input"
import { Label } from "@/components/ui/label"
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select"
import { useExecutions } from "@/hooks/use-executions"
import { api, errorMessage } from "@/lib/api"
import { toastSaved } from "@/lib/agent-reload"
import { toastFailure } from "@/lib/failure"
import { workflowReferences } from "@/lib/workflow-references"
import { useSnapshot } from "@/hooks/use-status"
import { EXECUTION_STATE_LABEL, ExecutionStore } from "@/lib/executions"
import { useTitlebar } from "@/hooks/use-titlebar"
import { type TranslationKey, useTranslation } from "@/i18n"
import { useActionModules, useAppContext } from "@/lib/app-context"
import { unavailableText } from "@/components/missing-action-text"
import { PROJECTS_PLUGIN, useIsPluginActive } from "@/lib/plugin-features"
import { ActionIcon } from "@/components/action-icon"
import { initialValue, isUnset } from "@/lib/parameters"
import type {
  ActionInstance,
  ActionType,
  ProfileView,
  StepCondition,
  Workflow,
  WorkflowStep,
} from "@/lib/types"
import { existingDefault, newAction } from "@/layout-editor/catalog"
import {
  DELAY_TYPE,
  MAX_DELAY_MS,
  MIN_DELAY_MS,
  delayAction,
  delayMilliseconds,
  delayStep,
  withDelay,
} from "@/lib/multi-action"

const NO_EXECUTIONS = new ExecutionStore()
import { cn } from "@/lib/utils"
import { supportsContext } from "@/lib/action-context"
import { contextReason } from "@/lib/action-context-text"
import { ContextMigrations } from "@/components/context-migrations"
import {
  conditionAllowed,
  moveStep,
  newStep,
  removeStep,
  setOverride,
  updateStep,
  validateWorkflow,
} from "@/lib/workflow-model"
import { runBlockedReason } from "@/workflow-builder/run-model"
import { shownActionIcon } from "@/lib/system-actions"

const CONDITIONS: { value: string; label: TranslationKey }[] = [
  { value: "always", label: "workflows:steps.condition.always" },
  { value: "previousSucceeded", label: "workflows:steps.condition.previousSucceeded" },
  { value: "previousFailed", label: "workflows:steps.condition.previousFailed" },
]

function conditionValue(condition: StepCondition | undefined): string {
  if (!condition) return "always"
  return condition.type === "activeProject" ? `project:${condition.project}` : condition.type
}

function parseCondition(value: string): StepCondition {
  if (value.startsWith("project:")) return { type: "activeProject", project: value.slice(8) }
  if (value === "previousSucceeded" || value === "previousFailed") return { type: value }
  return { type: "always" }
}

/**
 * The step list of a workflow without a graph. `embedded`: opened from a
 * key in the layout editor (a Multi Action), with its own Run button
 * instead of the titlebar's, and without duplicate, delete and the usage
 * list, which belong to the Workflows page.
 */
/**
 * Whether an action works as a Multi Action step (its type's contexts;
 * without a declaration it works everywhere). An action whose type is not
 * known here stays listed: the other checks say why it cannot run.
 */
function asStep(types: ActionType[]) {
  return (action: ActionInstance) => {
    const type = types.find((t) => t.id === action.actionType)
    return !type || supportsContext(type, "sequence") === true
  }
}

/**
 * `workflow` as saved: a step's override left unset (an emptied number,
 * or Default) is no override, as the action editor leaves such a value out.
 */
function withoutUnsetOverrides(
  workflow: Workflow,
  actions: ActionInstance[],
  types: ActionType[],
): Workflow {
  return {
    ...workflow,
    steps: workflow.steps.map((step) => {
      if (!step.overrides) return step
      const action = actions.find((a) => a.id === step.action)
      const specs = types.find((t) => t.id === action?.actionType)?.parameters ?? []
      const overrides = Object.fromEntries(
        Object.entries(step.overrides).filter(([key, value]) => {
          const spec = specs.find((s) => s.key === key)
          return !spec || !isUnset(spec, value)
        }),
      )
      // Only a step that had an unset override changes.
      return Object.keys(overrides).length === Object.keys(step.overrides).length
        ? step
        : { ...step, overrides }
    }),
  }
}

export function StepEditor({
  view,
  types,
  profileId,
  initial,
  isNew,
  onChanged,
  embedded = false,
}: {
  view: ProfileView
  types: ActionType[]
  profileId: string
  initial: Workflow
  isNew: boolean
  onChanged: (id?: string) => void
  embedded?: boolean
}) {
  const { t } = useTranslation()
  const { profiles, agent, refresh } = useAppContext()
  const [workflow, setWorkflow] = useState<Workflow>(initial)
  const [addAction, setAddAction] = useState("")
  const [backendErrors, setBackendErrors] = useState<string[]>([])
  // The workflow as it was saved when the local checks refused it: its
  // messages are made while rendering, so they follow a change of the language.
  const [refused, setRefused] = useState<Workflow | null>(null)
  // The delay action "Add delay" created, until the reloaded profile has it.
  const [created, setCreated] = useState<ActionInstance[]>([])
  const executions = useExecutions()
  const runs = useSnapshot(executions ?? NO_EXECUTIONS)
  // The newest run of this workflow, wherever it was started.
  const lastRun = ExecutionStore.ofProfile(runs, profileId).find((r) => r.workflow === workflow.id)
  const running = lastRun?.state === "running"
  const [starting, setStarting] = useState(false)
  const actions = [
    ...view.profile.actions,
    ...created.filter((c) => !view.profile.actions.some((a) => a.id === c.id)),
  ]
  const delayType = types.find((t) => t.id === DELAY_TYPE)
  const modules = useActionModules()
  const actionIds = new Set(actions.map((a) => a.id))
  const dirty = JSON.stringify(workflow) !== JSON.stringify(initial)
  const runBlocked = runBlockedReason({
    isNew,
    dirty,
    agentRunning: Boolean(agent?.running),
    activeProfileId: profiles.activeProfileId,
    profileId,
    profileName: view.profile.name,
  })
  const canRun = runBlocked === null
  const usages = workflowReferences(view, workflow.id)
  // Runs in the agent in the background; progress and the result arrive as
  // execution events (status bar, below).
  const run = () => {
    setStarting(true)
    api
      .startWorkflow(profileId, workflow.id)
      .then((execution) => executions?.apply({ type: "executionStarted", execution }))
      .catch((e: unknown) => {
        toast.error(errorMessage(e))
      })
      .finally(() => {
        setStarting(false)
      })
  }
  // Runs the saved workflow of the editor; shown in the titlebar.
  useTitlebar({
    actions:
      isNew || embedded
        ? []
        : [
            {
              id: "workflows.run",
              label: t("workflows:steps.run"),
              icon: Play,
              placement: "primary",
              disabled: !canRun || running || starting,
              busy: running || starting,
              hint: runBlocked ?? t("workflows:steps.runNamed", { name: initial.name }),
              onSelect: run,
            },
          ],
  })

  /** Adds a delay row, with the profile's default delay action or a new one. */
  const addDelay = async () => {
    if (!delayType) return
    try {
      let action = existingDefault(actions, delayType)
      if (!action) {
        action = await api.createAction(profileId, newAction(actions, delayType))
        const made = action
        setCreated((current) => [...current, made])
        refresh()
      }
      const id = action.id
      setWorkflow((w) => ({ ...w, steps: [...w.steps, delayStep(id)] }))
    } catch (e) {
      toastFailure(t("workflows:steps.toast.delayFailed"), e)
    }
  }
  const sensors = useSensors(
    useSensor(PointerSensor, { activationConstraint: { distance: 4 } }),
    useSensor(KeyboardSensor, { coordinateGetter: sortableKeyboardCoordinates }),
  )
  const ids = workflow.steps.map((_, index) => `step-${index}`)

  const onDragEnd = (event: DragEndEvent) => {
    const from = ids.indexOf(String(event.active.id))
    const to = event.over ? ids.indexOf(String(event.over.id)) : -1
    if (from >= 0 && to >= 0) setWorkflow((w) => moveStep(w, from, to))
  }

  const save = async () => {
    const local = validateWorkflow(workflow, actionIds)
    setRefused(local.length > 0 ? workflow : null)
    setBackendErrors([])
    if (local.length > 0) return
    try {
      const saved = await api.saveWorkflow(
        profileId,
        withoutUnsetOverrides(workflow, actions, types),
      )
      toastSaved(t("workflows:steps.toast.saved"), saved.agentReload)
      onChanged(saved.id)
    } catch (e) {
      setBackendErrors(errorMessage(e).split("\n"))
    }
  }

  const errors = refused ? validateWorkflow(refused, actionIds) : backendErrors

  return (
    <Panel
      title={isNew ? t("workflows:page.new") : initial.name}
      description={t("workflows:steps.description")}
    >
      {errors.length > 0 && <ErrorNotice error={errors.join(" ")} />}
      <div className="grid gap-4 sm:grid-cols-2">
        <div className="grid gap-2">
          <Label htmlFor="workflow-name">{t("workflows:steps.name")}</Label>
          <Input
            id="workflow-name"
            value={workflow.name}
            placeholder={t("workflows:steps.namePlaceholder")}
            onChange={(e) => {
              setWorkflow({ ...workflow, name: e.target.value })
            }}
          />
        </div>
        <div className="grid gap-2">
          <Label htmlFor="workflow-description">{t("workflows:steps.descriptionLabel")}</Label>
          <Input
            id="workflow-description"
            value={workflow.description ?? ""}
            placeholder={t("workflows:steps.optional")}
            onChange={(e) => {
              setWorkflow({ ...workflow, description: e.target.value })
            }}
          />
        </div>
      </div>

      <div className="grid gap-2">
        <Label id="workflow-steps-label">{t("workflows:steps.steps")}</Label>
        {workflow.steps.length === 0 && (
          <p className="text-sm text-muted-foreground">{t("workflows:steps.empty")}</p>
        )}
        <DndContext sensors={sensors} collisionDetection={closestCenter} onDragEnd={onDragEnd}>
          <SortableContext items={ids} strategy={verticalListSortingStrategy}>
            <ol className="grid divide-y border-y" aria-labelledby="workflow-steps-label">
              {workflow.steps.map((step, index) => (
                <SortableStep
                  key={ids[index]}
                  id={ids[index] ?? ""}
                  index={index}
                  count={workflow.steps.length}
                  step={step}
                  view={view}
                  actions={actions}
                  types={types}
                  onChange={(change) => {
                    setWorkflow(updateStep(workflow, index, change))
                  }}
                  onMove={(to) => {
                    setWorkflow(moveStep(workflow, index, to))
                  }}
                  onRemove={() => {
                    setWorkflow(removeStep(workflow, index))
                  }}
                />
              ))}
            </ol>
          </SortableContext>
        </DndContext>
        <div className="flex flex-wrap items-center gap-2">
          <Select value={addAction} onValueChange={setAddAction}>
            <SelectTrigger className="w-72" aria-label={t("workflows:steps.actionToAdd")}>
              <SelectValue placeholder={t("workflows:steps.chooseAction")} />
            </SelectTrigger>
            <SelectContent>
              {actions.filter(asStep(types)).map((action) => {
                const why = unavailableText(modules, action.actionType, t)
                const usable = !why && types.some((t) => t.id === action.actionType)
                return (
                  <SelectItem
                    key={action.id}
                    value={action.id}
                    disabled={!usable}
                    title={why ?? undefined}
                  >
                    {action.name}
                    {!usable &&
                      (why
                        ? t("workflows:steps.unavailableWhy", { reason: why })
                        : t("workflows:steps.unavailableMark"))}
                  </SelectItem>
                )
              })}
            </SelectContent>
          </Select>
          <Button
            variant="outline"
            disabled={!addAction}
            onClick={() => {
              setWorkflow({ ...workflow, steps: [...workflow.steps, newStep(addAction)] })
              setAddAction("")
            }}
          >
            <Plus /> {t("workflows:steps.addStep")}
          </Button>
          {delayType && (
            <Button variant="outline" onClick={() => void addDelay()}>
              <Timer /> {t("workflows:steps.addDelay")}
            </Button>
          )}
        </div>
      </div>

      <div className="flex flex-wrap gap-2">
        <Button onClick={() => void save()} disabled={!dirty && !isNew}>
          <Save /> {t("workflows:steps.save")}
        </Button>
        {embedded && !isNew && (
          <Button
            variant="outline"
            disabled={!canRun || running || starting}
            title={runBlocked ?? t("workflows:steps.runNamed", { name: initial.name })}
            onClick={run}
          >
            <Play /> {t("workflows:steps.runShort")}
          </Button>
        )}
        {!isNew && !embedded && (
          <>
            <Button
              variant="outline"
              onClick={() => {
                api
                  .duplicateWorkflow(
                    profileId,
                    workflow.id,
                    t("workflows:steps.copyName", { name: initial.name }),
                  )
                  .then((copy) => {
                    toast.success(t("workflows:steps.toast.duplicated"))
                    onChanged(copy.id)
                  })
                  .catch((e: unknown) => {
                    toastFailure(t("workflows:steps.toast.duplicateFailed"), e)
                  })
              }}
            >
              <Copy /> {t("workflows:steps.duplicate")}
            </Button>
            <WorkflowDeleteDialog
              trigger={
                <Button variant="ghost">
                  <Trash2 /> {t("common:actions.delete")}
                </Button>
              }
              profileId={profileId}
              view={view}
              workflow={initial}
              title={t("workflows:steps.deleteTitle", { name: initial.name })}
              description={t("workflows:steps.deleteDescription")}
              onDeleted={() => {
                toast.success(t("workflows:steps.toast.deleted"))
                onChanged()
              }}
            />
          </>
        )}
      </div>

      {lastRun && (
        <div className="grid gap-1 rounded-md bg-muted p-3 text-xs" role="status">
          <p className="font-medium">
            {t("workflows:steps.lastRun", { state: t(EXECUTION_STATE_LABEL[lastRun.state]) })}
            {lastRun.state === "running" && ` (${lastRun.completedNodes}/${lastRun.totalNodes})`}
            {lastRun.message ? ` — ${lastRun.message}` : ""}
          </p>
          <ol className="grid gap-0.5 font-mono">
            {lastRun.nodes.map((node) => (
              <li key={node.node}>
                {actions.find((a) => a.id === node.action)?.name ?? node.node} — {node.status}
                {node.message ? `: ${node.message}` : ""}
              </li>
            ))}
          </ol>
        </div>
      )}
      {!isNew && !embedded && usages.length > 0 && (
        <div className="grid gap-1">
          <h3 className="text-sm font-medium">{t("workflows:steps.usedIn")}</h3>
          <UsageList usages={usages} />
        </div>
      )}
    </Panel>
  )
}

function SortableStep({
  id,
  index,
  count,
  step,
  view,
  actions,
  types,
  onChange,
  onMove,
  onRemove,
}: {
  id: string
  index: number
  count: number
  step: WorkflowStep
  view: ProfileView
  /** The profile's actions, with those created since it was read. */
  actions: ActionInstance[]
  types: ActionType[]
  onChange: (change: Partial<WorkflowStep>) => void
  onMove: (to: number) => void
  onRemove: () => void
}) {
  const { t } = useTranslation()
  const { attributes, listeners, setNodeRef, transform, transition, isDragging } = useSortable({
    id,
  })
  const [showParameters, setShowParameters] = useState(Object.keys(step.overrides ?? {}).length > 0)
  const action = actions.find((a) => a.id === step.action)
  const type = types.find((t) => t.id === action?.actionType)
  const modules = useActionModules()
  const unavailable = action ? unavailableText(modules, action.actionType, t) : null
  // What the step still needs: its action's values with its own overrides.
  const missing =
    action && type
      ? missingParameters(type, { ...action.parameters, ...(step.overrides ?? {}) })
      : []
  // A saved step whose action does not work as a step (its contexts): kept
  // as saved, marked, with the choice to remove it.
  const asSequence = type ? supportsContext(type, "sequence") : true
  const notHere = asSequence === true ? null : asSequence
  // A delay row: only its duration is edited; the step keeps whatever else
  // it has.
  const delay = delayAction(step, actions)
  // "While project …" conditions come with the Projects plugin; a step
  // that has one keeps it (shown) while the plugin is off.
  const projectsActive = useIsPluginActive(PROJECTS_PLUGIN)
  const conditionProjects = projectsActive
    ? view.profile.projects
    : view.profile.projects.filter(
        (p) => step.condition?.type === "activeProject" && step.condition.project === p.id,
      )

  return (
    <li
      ref={setNodeRef}
      style={{ transform: CSS.Transform.toString(transform), transition }}
      className={cn(
        "grid gap-2 bg-background py-3",
        // Lifted while dragged, so it reads above the list.
        isDragging && "relative z-10 rounded-md opacity-90 shadow-lg",
      )}
    >
      <div className="flex flex-wrap items-center gap-2">
        <button
          type="button"
          className="cursor-grab rounded p-1 text-muted-foreground hover:bg-accent focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none"
          aria-label={t("workflows:steps.drag", { number: index + 1 })}
          {...attributes}
          {...listeners}
        >
          <GripVertical className="size-4" />
        </button>
        <span className="w-5 text-sm text-muted-foreground tabular-nums">{index + 1}.</span>
        {delay ? (
          <DelayField
            index={index}
            ms={delayMilliseconds(step, delay)}
            onChange={(ms) => {
              onChange({ overrides: withDelay(step, ms).overrides })
            }}
          />
        ) : (
          <>
            <ActionIcon name={shownActionIcon(action)} className="size-4" />
            <Select
              value={step.action}
              onValueChange={(value) => {
                onChange({ action: value, overrides: {} })
              }}
            >
              <SelectTrigger
                className="w-64"
                aria-label={t("workflows:steps.actionOf", { number: index + 1 })}
              >
                <SelectValue placeholder={t("workflows:steps.missingAction")} />
              </SelectTrigger>
              <SelectContent>
                {/* What works as a step, and the step's own action whatever it is. */}
                {actions
                  .filter((a) => a.id === step.action || asStep(types)(a))
                  .map((a) => (
                    <SelectItem key={a.id} value={a.id}>
                      {a.name}
                    </SelectItem>
                  ))}
              </SelectContent>
            </Select>
          </>
        )}
        <div className="flex-1" />
        <Button
          variant="ghost"
          size="icon"
          aria-label={t("workflows:steps.moveUp")}
          disabled={index === 0}
          onClick={() => {
            onMove(index - 1)
          }}
        >
          <ArrowUp />
        </Button>
        <Button
          variant="ghost"
          size="icon"
          aria-label={t("workflows:steps.moveDown")}
          disabled={index === count - 1}
          onClick={() => {
            onMove(index + 1)
          }}
        >
          <ArrowDown />
        </Button>
        <Button
          variant="ghost"
          size="icon"
          aria-label={t("workflows:steps.remove", { number: index + 1 })}
          onClick={onRemove}
        >
          <X />
        </Button>
      </div>
      {unavailable && (
        <p className="text-xs text-destructive" role="note">
          {t("workflows:steps.unavailableStep", { reason: unavailable })}
        </p>
      )}
      {missing.length > 0 && type && (
        // A draft step: kept and saved, it does not run until its action's
        // required settings (or this step's own) are filled in.
        <div className="grid gap-1" data-slot="step-incomplete">
          <NeedsConfiguration name={action?.name ?? type.name} className="w-fit" />
          <p className="text-xs text-muted-foreground">
            {t("actions:completeness.missing", {
              parameters: missing
                .map((key) => type.parameters.find((p) => p.key === key)?.label ?? key)
                .join(", "),
            })}
          </p>
        </div>
      )}
      {notHere && (
        <div className="grid gap-1.5" data-slot="step-not-here">
          <p className="text-xs text-destructive" role="note">
            <span className="font-medium">{t("editor:context.notHere")}.</span>{" "}
            {contextReason(notHere)} {t("editor:context.kept")}
          </p>
          <ContextMigrations offer={{ name: action?.name ?? step.action, remove: onRemove }} />
        </div>
      )}
      {!delay && (
        <div className="grid gap-2 sm:grid-cols-2">
          <Select
            value={conditionValue(step.condition)}
            onValueChange={(value) => {
              onChange({ condition: parseCondition(value) })
            }}
          >
            <SelectTrigger
              aria-label={t("workflows:steps.conditionOf", { number: index + 1 })}
              className="w-full"
            >
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {CONDITIONS.filter((c) => conditionAllowed(parseCondition(c.value), index)).map(
                (c) => (
                  <SelectItem key={c.value} value={c.value}>
                    {t(c.label)}
                  </SelectItem>
                ),
              )}
              {conditionProjects.map((project) => (
                <SelectItem
                  key={project.id}
                  value={`project:${project.id}`}
                  disabled={!projectsActive}
                >
                  {t("workflows:steps.condition.whileProject", { project: project.key })}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
          <Select
            value={step.onFailure}
            onValueChange={(value) => {
              onChange({ onFailure: value as WorkflowStep["onFailure"] })
            }}
          >
            <SelectTrigger
              aria-label={t("workflows:steps.onFailureOf", { number: index + 1 })}
              className="w-full"
            >
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="stop">{t("workflows:steps.onFailure.stop")}</SelectItem>
              <SelectItem value="continue">{t("workflows:steps.onFailure.continue")}</SelectItem>
            </SelectContent>
          </Select>
        </div>
      )}
      {!delay && type && type.parameters.length > 0 && (
        <div className="grid gap-2">
          <Button
            variant="link"
            size="sm"
            className="h-auto justify-start p-0"
            onClick={() => {
              setShowParameters(!showParameters)
            }}
          >
            {showParameters
              ? t("workflows:steps.hideParameters")
              : t("workflows:steps.showParameters")}
          </Button>
          {showParameters &&
            action &&
            type.parameters.map((spec) => {
              const override = step.overrides?.[spec.key]
              return (
                <div key={spec.key} className="grid gap-2 rounded-md border border-dashed p-2">
                  <label className="flex items-center gap-2 text-sm">
                    <Checkbox
                      checked={override !== undefined}
                      onCheckedChange={(checked) => {
                        onChange({
                          overrides: setOverride(
                            step.overrides,
                            spec.key,
                            checked === true
                              ? (action.parameters[spec.key] ?? initialValue(spec))
                              : undefined,
                          ),
                        })
                      }}
                    />
                    {t("workflows:steps.override", { parameter: spec.label })}
                  </label>
                  {override !== undefined && (
                    <ParameterField
                      spec={spec}
                      value={override}
                      projects={view.profile.projects}
                      onChange={(value) => {
                        // Emptied: the field stays while the user types;
                        // saved, it is no override (`withoutUnsetOverrides`).
                        onChange({ overrides: setOverride(step.overrides, spec.key, value) })
                      }}
                    />
                  )}
                </div>
              )
            })}
        </div>
      )}
    </li>
  )
}

/** The duration of a delay row, in milliseconds. */
function DelayField({
  index,
  ms,
  onChange,
}: {
  index: number
  ms: number
  onChange: (ms: number) => void
}) {
  // The typed text, so that the field can be cleared to type a new number;
  // the step takes it once it is a number.
  const { t } = useTranslation()
  const [text, setText] = useState(String(ms))
  return (
    <label className="flex items-center gap-2 text-sm">
      <Timer className="size-4" aria-hidden />
      <span>{t("workflows:steps.delay")}</span>
      <Input
        type="number"
        inputMode="numeric"
        className="h-8 w-28"
        min={MIN_DELAY_MS}
        max={MAX_DELAY_MS}
        step={50}
        aria-label={t("workflows:steps.delayOf", { number: index + 1 })}
        value={text}
        onChange={(e) => {
          setText(e.target.value)
          const value = Number.parseInt(e.target.value, 10)
          if (Number.isFinite(value)) onChange(value)
        }}
        onBlur={() => {
          setText(String(ms))
        }}
      />
      <span className="text-muted-foreground">{t("workflows:steps.ms")}</span>
    </label>
  )
}
