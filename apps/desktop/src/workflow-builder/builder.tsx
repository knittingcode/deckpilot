import "@xyflow/react/dist/style.css"

import {
  type AriaLabelConfig,
  Background,
  type Connection,
  Controls,
  type Edge,
  type EdgeChangeset,
  type FinalConnectionState,
  MarkerType,
  MiniMap,
  type NodeChangeset,
  ReactFlow,
  type ReactFlowInstance,
  ReactFlowProvider,
  useNodesInitialized,
  useReactFlow,
} from "@xyflow/react"
import {
  Copy,
  FileClock,
  FileDown,
  FileUp,
  LayoutGrid,
  PanelLeft,
  PanelRight,
  Play,
  Redo2,
  Save,
  Trash2,
  Undo2,
} from "lucide-react"
import { type ReactNode, useCallback, useEffect, useMemo, useRef, useState } from "react"
import { toast } from "sonner"

import { Button } from "@/components/ui/button"
import { WorkflowDeleteDialog } from "@/components/workflow-delete-dialog"
import { Input } from "@/components/ui/input"
import { Label } from "@/components/ui/label"
import { Textarea } from "@/components/ui/textarea"
import { VariableScopeProvider } from "@/components/variable-picker/scope-provider"
import { useEditorShortcuts } from "@/hooks/use-editor-shortcuts"
import { useStatusItem } from "@/hooks/use-status"
import { useTitlebar } from "@/hooks/use-titlebar"
import { IS_MAC } from "@/hooks/use-navigation"
import { i18n, useTranslation } from "@/i18n"
import { api, errorMessage } from "@/lib/api"
import { toastSaved } from "@/lib/agent-reload"
import type {
  StateMachine,
  WorkflowFileImport,
  ActionType,
  GraphEdge,
  GraphIssue,
  GraphPort,
  ModuleInfo,
  ProfileView,
  ProjectScope,
  Workflow,
  WorkflowGraph,
  WorkflowInput,
  WorkflowOutput,
  WorkflowTrigger,
  WorkflowVariable,
} from "@/lib/types"
import { shortcutLabel } from "@/lib/shortcuts"
import { stableJson } from "@/lib/stable-json"
import { cn } from "@/lib/utils"

import { type CatalogEntry, DRAG_TYPE, actionEntry, flowEntries, moduleGroups } from "./catalog"
import { CatalogPanel } from "./catalog-panel"
import { type Lookup, describeNode } from "./describe"
import { type Panels, loadPanels, loadViewport, savePanels, saveViewport } from "./view-state"
import { commit, history, redo, replace, settle, undo } from "@/lib/history"
import { comparableGraph, withRequiredVersion, withoutUnsetOverrides } from "./graph"
import {
  storedInput,
  storedOutput,
  storedStates,
  storedTrigger,
  storedVariable,
} from "./stored-form"

import {
  type Clipboard,
  MAX_NODES,
  portLabel,
  addNode,
  autoLayout,
  blockingIssues,
  connect,
  connectionProblem,
  copy,
  freePosition,
  outputPorts,
  paste,
  pruneEdges,
  reconnect,
  removeEdges,
  removeNodes,
  updateNode,
} from "./graph"
import { IssueList, NodeInspector } from "./inspector"
import {
  type CanvasProblem,
  canvasProblems,
  edgeId,
  edgeProblemText,
  edgeProblems,
} from "./problems"
import { ProblemsPanel } from "./problems-panel"
import { ProjectScopeSetting } from "./project-scope"
import { effectiveProjectScope, selectsProjects } from "./project-scope-model"
import { type FlowNode, type NodeRun, NodeView } from "./node-view"
import { useInteractiveWorkflows } from "./pending-tasks"
import { headRevision } from "./decision-model"
import { useDecisionWorkflows } from "./decision-support"
import { terminalUnsupported } from "./run-interaction-model"
import { RevisionsPanel } from "./revisions-panel"
import { StatesEditor } from "./states-editor"
import { chooseExportPath, commandNode, importWorkflowFile } from "./workflow-file"
import { IconPicker } from "@/components/icon-picker"
import { Switch } from "@/components/ui/switch"
import { TriggersEditor } from "./triggers-editor"
import { VariablesEditor } from "./variables-editor"
import { WorkflowInterfaceEditor } from "./workflow-interface"
import { newActionIcon } from "@/lib/system-actions"

const NODE_TYPES = { workflow: NodeView }

/** A direction React Flow announces a moved step in, in the window's language. */
function directionText(direction: string): string {
  switch (direction) {
    case "up":
      return i18n.t("workflows:builder.a11y.direction.up")
    case "down":
      return i18n.t("workflows:builder.a11y.direction.down")
    case "left":
      return i18n.t("workflows:builder.a11y.direction.left")
    case "right":
      return i18n.t("workflows:builder.a11y.direction.right")
    default:
      return direction
  }
}

/** React Flow's texts for assistive technologies, in the window's language. */
function reactFlowLabels(): Partial<AriaLabelConfig> {
  return {
    "node.a11yDescription.default": i18n.t("workflows:builder.a11y.node"),
    "node.a11yDescription.keyboardDisabled": i18n.t("workflows:builder.a11y.nodeMovable"),
    "node.a11yDescription.ariaLiveMessage": ({ direction, x, y }) =>
      i18n.t("workflows:builder.a11y.nodeMoved", { direction: directionText(direction), x, y }),
    "edge.a11yDescription.default": i18n.t("workflows:builder.a11y.edgeHint"),
    "controls.ariaLabel": i18n.t("workflows:builder.a11y.controls"),
    "controls.zoomIn.ariaLabel": i18n.t("workflows:builder.a11y.zoomIn"),
    "controls.zoomOut.ariaLabel": i18n.t("workflows:builder.a11y.zoomOut"),
    "controls.fitView.ariaLabel": i18n.t("workflows:builder.a11y.fitView"),
    "controls.interactive.ariaLabel": i18n.t("workflows:builder.a11y.interactive"),
    "minimap.ariaLabel": i18n.t("workflows:builder.a11y.minimap"),
    "handle.ariaLabel": i18n.t("workflows:builder.a11y.handle"),
  }
}

/** A node's size before the canvas measured it (`w-56`, about two lines). */
const NODE_SIZE = { width: 224, height: 72 }

/** The colour of a connection: by port; an option's like `out`. */
function edgeColor(port: GraphPort): string {
  return port in EDGE_COLOR ? EDGE_COLOR[port as keyof typeof EDGE_COLOR] : EDGE_COLOR.out
}

const EDGE_COLOR: Record<"out" | "error" | "true" | "false", string> = {
  out: "var(--color-muted-foreground)",
  error: "var(--color-destructive)",
  true: "#059669",
  false: "#f59e0b",
}

export interface BuilderProps {
  profileId: string
  view: ProfileView
  types: ActionType[]
  modules: ModuleInfo[]
  /** The workflow as stored; its graph may come from a conversion. */
  initial: Workflow
  graph: WorkflowGraph
  isNew: boolean
  /** Migration notes when the graph was converted from steps. */
  notes: string[]
  /** Run state per node, shown on the canvas (execution visualization). */
  run?: Record<string, NodeRun>
  /** Extra content of the workflow panel, e.g. the run history. */
  workflowPanel?: ReactNode
  /** Shown above the canvas, e.g. the workflow switcher. */
  toolbar?: ReactNode
  canRun: boolean
  /** Why the workflow cannot run (with what to do); shown on the Run button. */
  runBlocked?: string | null
  running: boolean
  onRun: () => void
  onCancelRun?: () => void
  onSaved: (id: string) => void
  onDeleted: () => void
  onActionsChanged: () => Promise<unknown>
  /** Set by `WorkflowBuilder`: the revision shown instead of the head. */
  opened?: OpenedRevision | null
  onOpenRevision?: (opened: OpenedRevision) => void
  onCloseRevision?: () => void
  /**
   * Set by `WorkflowBuilder`: whether the workflow is on now. It belongs to
   * the workflow, never to a revision, and only the on/off switch changes it.
   */
  enabled?: boolean
  onEnabledChange?: (enabled: boolean) => void
  /**
   * A workflow file just imported: the editor opens its draft and says what
   * the file could not bring (actions, project variables, commands).
   */
  imported?: ImportedDraft | null
  /** A workflow file was imported (as a draft, of this or a new workflow). */
  onImported?: (imported: ImportedDraft) => void
}

/** A workflow file's draft (revision 0) and what the import kept. */
export interface ImportedDraft {
  workflow: Workflow
  result: WorkflowFileImport
}

export function WorkflowBuilder(props: BuilderProps) {
  // A revision opened from the Revisions panel (the draft to edit, or an
  // older one to look at) replaces what the editor shows until it is saved
  // or closed; the editor starts afresh for it.
  const [opened, setOpened] = useState<OpenedRevision | null>(() =>
    props.imported ? { workflow: props.imported.workflow, revision: 0, draft: true } : null,
  )
  const initial = opened?.workflow ?? props.initial
  // On/off is the workflow's current state (the head as stored, then what
  // the switch set), never what an opened revision or draft recorded.
  const [enabled, setEnabled] = useState(props.initial.enabled !== false)
  const [enabledOf, setEnabledOf] = useState(props.initial)
  if (enabledOf !== props.initial) {
    setEnabledOf(props.initial)
    setEnabled(props.initial.enabled !== false)
  }
  return (
    <ReactFlowProvider
      key={opened ? `${String(opened.revision)}:${opened.draft ? "draft" : "rev"}` : "head"}
    >
      <Builder
        {...props}
        initial={initial}
        graph={opened?.workflow.graph ?? props.graph}
        opened={opened}
        enabled={enabled}
        onEnabledChange={setEnabled}
        onOpenRevision={setOpened}
        onCloseRevision={() => {
          setOpened(null)
        }}
      />
    </ReactFlowProvider>
  )
}

/** A revision shown in the editor instead of the head (`RevisionsPanel`). */
interface OpenedRevision {
  workflow: Workflow
  revision: number
  draft: boolean
}

/**
 * Fits the graph into the canvas, but never below a readable zoom: a larger
 * graph opens at its start node and is panned from there.
 */
function readableFit(instance: ReactFlowInstance<FlowNode>, canvas: HTMLElement | null) {
  const nodes = instance.getNodes()
  if (!canvas || nodes.length === 0) return
  const bounds = instance.getNodesBounds(nodes)
  const { width, height } = canvas.getBoundingClientRect()
  const fit = Math.min(1, (width * 0.85) / bounds.width, (height * 0.85) / bounds.height)
  if (fit >= 0.7) {
    // React Flow 13 reads a bare number as pixels; "6.5%" is what the
    // former relative padding of 0.15 amounted to (0.15 / 2.3).
    void instance.fitView({ padding: "6.5%", maxZoom: 1, duration: 150 })
    return
  }
  const zoom = 0.8
  const start = nodes.find((n) => n.data.type === "trigger") ?? nodes[0]
  void instance.setViewport(
    {
      x: 48 - (start?.position.x ?? bounds.x) * zoom,
      y: height / 2 - (bounds.y + bounds.height / 2) * zoom,
      zoom,
    },
    { duration: 150 },
  )
}

function ToolButton({
  label,
  shortcut,
  disabled,
  onClick,
  children,
}: {
  label: string
  shortcut?: string
  disabled?: boolean
  onClick: () => void
  children: ReactNode
}) {
  const { t } = useTranslation()
  return (
    <Button
      variant="ghost"
      size="icon-sm"
      aria-label={label}
      title={shortcut ? t("navigation:toolbar.withShortcut", { label, shortcut }) : label}
      disabled={disabled}
      onClick={onClick}
    >
      {children}
    </Button>
  )
}

function Builder({
  profileId,
  view,
  types,
  modules,
  initial,
  graph: initialGraph,
  isNew,
  notes,
  run,
  workflowPanel,
  toolbar,
  canRun,
  runBlocked,
  running,
  onRun,
  onCancelRun,
  onSaved,
  onDeleted,
  onActionsChanged,
  opened = null,
  onOpenRevision,
  onCloseRevision,
  enabled: currentEnabled,
  onEnabledChange,
  imported = null,
  onImported,
}: BuilderProps) {
  const { t } = useTranslation()
  const flow = useReactFlow<FlowNode>()
  const [name, setName] = useState(initial.name)
  const [description, setDescription] = useState(initial.description ?? "")
  const [inputs, setInputs] = useState<WorkflowInput[]>(initial.inputs ?? [])
  const [outputs, setOutputs] = useState<WorkflowOutput[]>(initial.outputs ?? [])
  const [variables, setVariables] = useState<WorkflowVariable[]>(initial.variables ?? [])
  const [triggers, setTriggers] = useState<WorkflowTrigger[]>(initial.triggers ?? [])
  const [triggersPaused, setTriggersPaused] = useState(Boolean(initial.triggersPaused))
  const [icon, setIcon] = useState<string | undefined>(initial.icon)
  const [states, setStates] = useState<StateMachine | undefined>(initial.states)
  const [ownEnabled, setOwnEnabled] = useState(initial.enabled !== false)
  const enabled = currentEnabled ?? ownEnabled
  const setEnabled = onEnabledChange ?? setOwnEnabled
  const decisions = useDecisionWorkflows()
  const [state, setState] = useState(() => history(initialGraph))
  const graph = state.present
  const [selected, setSelected] = useState<string[]>([])
  const [selectedEdges, setSelectedEdges] = useState<string[]>([])
  // Sizes the canvas measured; controlled nodes must carry them.
  const [sizes, setSizes] = useState<Record<string, { width: number; height: number }>>({})
  const [issues, setIssues] = useState<GraphIssue[]>([])
  const [saving, setSaving] = useState(false)
  const [panels, setPanelState] = useState(() => loadPanels(window.innerWidth))
  const setPanels = (update: (current: Panels) => Panels) => {
    setPanelState((current) => {
      const next = update(current)
      savePanels(next)
      return next
    })
  }
  const dragOrigin = useRef<WorkflowGraph | null>(null)
  const canvas = useRef<HTMLDivElement>(null)
  // The first view, once the nodes have their sizes.
  const measured = useNodesInitialized()
  const [ready, setReady] = useState(false)
  const fitted = useRef(false)
  useEffect(() => {
    if (!measured || !ready || fitted.current) return
    fitted.current = true
    // Where the user left this workflow, or a readable first view.
    const saved = loadViewport(initial.id)
    if (saved) void flow.setViewport(saved)
    else readableFit(flow, canvas.current)
  }, [measured, ready, flow, initial.id])
  const clipboard = useRef<Clipboard | null>(null)
  const actions = view.profile.actions
  const [projectScope, setProjectScope] = useState<ProjectScope>(() =>
    effectiveProjectScope(initial, initialGraph, actions, types),
  )

  const lookup = useMemo<Lookup>(
    () => ({
      actions,
      types,
      workflows: view.profile.workflows,
      projects: view.profile.projects,
      modules,
      inputs,
      outputs,
      variables,
      triggers,
      triggersPaused,
      states,
    }),
    [
      actions,
      types,
      view.profile.workflows,
      view.profile.projects,
      modules,
      inputs,
      outputs,
      variables,
      triggers,
      triggersPaused,
      states,
    ],
  )
  const loopTargets = view.profile.workflows
    .filter((w) => w.id !== initial.id)
    .map((w) => ({ id: w.id, name: w.name }))
  const loopTarget = loopTargets[0]?.id
  const interactive = useInteractiveWorkflows()
  const groups = useMemo(
    () => [
      {
        id: "flow",
        title: t("workflows:builder.flowGroup"),
        entries: flowEntries(loopTarget, interactive, decisions, terminalUnsupported(modules)),
        types: [],
      },
      ...moduleGroups(modules, actions),
    ],
    [modules, actions, loopTarget, interactive, decisions, t],
  )

  const workflow: Workflow = useMemo(
    () => ({
      ...initial,
      name: name.trim(),
      description: description.trim(),
      // Format 1 unless a node needs 2 (`required_version`), so untouched
      // workflows stay readable by older versions.
      graph: withRequiredVersion(withoutUnsetOverrides(graph, lookup)),
      projectScope,
      inputs: inputs.length ? inputs : undefined,
      outputs: outputs.length ? outputs : undefined,
      variables: variables.length ? variables : undefined,
      triggers: triggers.length ? triggers : undefined,
      triggersPaused: triggersPaused || undefined,
      icon: icon || undefined,
      states,
      enabled: enabled ? undefined : false,
    }),
    [
      initial,
      name,
      description,
      graph,
      projectScope,
      inputs,
      outputs,
      variables,
      triggers,
      triggersPaused,
      icon,
      states,
      enabled,
      lookup,
    ],
  )
  // What Save would change: compared as the agent stores it (maps in key
  // order, what serde leaves out or fills in, `stored-form.ts`), so a
  // saved workflow is not "unsaved" because its copy came back in another
  // shape. The graphs are the costly part: once per change, not per render.
  const parameterLookup = useMemo(() => ({ actions, types }), [actions, types])
  const draftGraph = useMemo(
    () => comparableGraph(graph, parameterLookup),
    [graph, parameterLookup],
  )
  const savedGraph = useMemo(
    () => comparableGraph(initial.graph, parameterLookup),
    [initial.graph, parameterLookup],
  )
  const edited =
    isNew ||
    notes.length > 0 ||
    draftGraph !== savedGraph ||
    stableJson({
      n: workflow.name,
      d: workflow.description ?? "",
      s: projectScope,
      i: inputs.map(storedInput),
      o: outputs.map(storedOutput),
      v: variables.map(storedVariable),
      t: triggers.map(storedTrigger),
      p: triggersPaused,
      c: icon ?? "",
      b: states ? storedStates(states) : null,
    }) !==
      stableJson({
        n: initial.name,
        d: initial.description ?? "",
        s: initial.projectScope ?? projectScope,
        i: (initial.inputs ?? []).map(storedInput),
        o: (initial.outputs ?? []).map(storedOutput),
        v: (initial.variables ?? []).map(storedVariable),
        t: (initial.triggers ?? []).map(storedTrigger),
        p: Boolean(initial.triggersPaused),
        c: initial.icon ?? "",
        b: initial.states ? storedStates(initial.states) : null,
      })
  // An opened revision or draft differs from what runs: Save publishes it.
  const dirty = edited || opened !== null

  // The engine's validation, shown on the nodes.
  useEffect(() => {
    let current = true
    const timer = setTimeout(() => {
      api.validateWorkflowGraph(profileId, workflow).then(
        (found) => {
          if (current) setIssues(found)
        },
        (error: unknown) => {
          if (current) setIssues([{ severity: "error", message: errorMessage(error) }])
        },
      )
    }, 200)
    return () => {
      current = false
      clearTimeout(timer)
    }
  }, [profileId, workflow])

  const errors = blockingIssues(issues)
  const graphIssues = issues.filter((i) => !i.node)
  // Connections that break the graph's rules, and every problem in one list.
  const brokenEdges = useMemo(() => edgeProblems(graph), [graph])
  const problems = useMemo(
    () => canvasProblems(graph, issues, brokenEdges),
    [graph, issues, brokenEdges],
  )
  const canSave = dirty && errors.length === 0 && workflow.name.length > 0 && !saving

  const change = useCallback((next: WorkflowGraph) => {
    setState((s) => commit(s, next))
  }, [])

  const editingDraft = opened?.draft === true
  const save = useCallback(() => {
    if (!canSave) return
    setSaving(true)
    // Saving the draft being edited publishes that draft (which consumes
    // it): no stale draft is left behind for a later Publish to bring back.
    const published: Promise<{ id: string; toast: () => void }> = editingDraft
      ? api
          .saveWorkflowDraft(profileId, workflow)
          .then(() => api.publishWorkflowDraft(profileId, workflow.id))
          .then((revisions) => ({
            id: workflow.id,
            toast: () => {
              toast.success(
                t("workflows:revisions.published", {
                  revision: headRevision(revisions)?.revision ?? 0,
                }),
              )
            },
          }))
      : api.saveWorkflow(profileId, workflow).then((saved) => ({
          id: saved.id,
          toast: () => {
            toastSaved(t("workflows:builder.toast.saved"), saved.agentReload)
          },
        }))
    published
      .then((saved) => {
        saved.toast()
        onCloseRevision?.()
        onSaved(saved.id)
      })
      .catch((e: unknown) =>
        toast.error(t("workflows:builder.toast.saveFailed"), { description: errorMessage(e) }),
      )
      .finally(() => {
        setSaving(false)
      })
  }, [canSave, editingDraft, profileId, workflow, onSaved, onCloseRevision, t])

  const [revisionsVersion, setRevisionsVersion] = useState(0)
  /** Keeps the editor's state as the workflow's draft (protocol 26): nothing that runs changes. */
  const saveDraft = useCallback(() => {
    if (saving || isNew) return
    setSaving(true)
    api
      .saveWorkflowDraft(profileId, workflow)
      .then(() => {
        toast.success(t("workflows:revisions.draftSaved"))
        setRevisionsVersion((v) => v + 1)
      })
      .catch((e: unknown) =>
        toast.error(t("workflows:revisions.draftFailed"), { description: errorMessage(e) }),
      )
      .finally(() => {
        setSaving(false)
      })
  }, [saving, isNew, profileId, workflow, t])

  const selectOnly = (ids: string[]) => {
    setSelected(ids)
    setSelectedEdges([])
  }

  /** Where a problem is, as the list names it: its node, or its connection's ends. */
  const problemPlace = (problem: CanvasProblem) => {
    const title = (id: string) => {
      const node = graph.nodes.find((n) => n.id === id)
      return node ? describeNode(node, lookup, t).title : id
    }
    if (problem.node) return title(problem.node)
    const edge = graph.edges.find((e) => edgeId(e) === problem.edge)
    return edge ? `${title(edge.from)} → ${title(edge.to)}` : null
  }

  /** Selects the node or connection of a problem and brings it into view. */
  const middle = (id: string) => {
    const node = graph.nodes.find((n) => n.id === id)
    if (!node) return null
    const size = sizes[id] ?? NODE_SIZE
    return { x: node.position.x + size.width / 2, y: node.position.y + size.height / 2 }
  }
  /** Selects the node `id` and brings it to the middle of the canvas. */
  const revealNode = (id: string) => {
    selectOnly([id])
    const at = middle(id)
    if (at) void flow.setCenter(at.x, at.y, { zoom: flow.getZoom(), duration: 200 })
  }
  const showProblem = (problem: CanvasProblem) => {
    let at: { x: number; y: number } | null = null
    if (problem.node) {
      selectOnly([problem.node])
      at = middle(problem.node)
    } else if (problem.edge) {
      const edge = graph.edges.find((e) => edgeId(e) === problem.edge)
      setSelected([])
      setSelectedEdges([problem.edge])
      const [a, b] = edge ? [middle(edge.from), middle(edge.to)] : [null, null]
      at = a && b ? { x: (a.x + b.x) / 2, y: (a.y + b.y) / 2 } : (a ?? b)
    }
    if (at) void flow.setCenter(at.x, at.y, { zoom: flow.getZoom(), duration: 200 })
  }

  /** Adds a catalog entry; after the selected node when one is selected. */
  const addEntry = (entry: CatalogEntry, position?: { x: number; y: number }) => {
    if (graph.nodes.length >= MAX_NODES) {
      toast.error(t("workflows:builder.toast.tooManyNodes", { count: MAX_NODES }))
      return
    }
    const after = selected.length === 1 ? graph.nodes.find((n) => n.id === selected[0]) : undefined
    const at =
      position ??
      (after
        ? { x: after.position.x + 280, y: after.position.y }
        : flow.screenToFlowPosition({
            x: window.innerWidth / 2,
            y: window.innerHeight / 2,
          }))
    const added = addNode(graph, entry.kind, freePosition(graph, at), entry.name)
    let next = added.graph
    if (after && !position) {
      const port = outputPorts(after).find(
        (p) => connectionProblem(next, { from: after.id, port: p, to: added.id }) === null,
      )
      if (port) next = connect(next, { from: after.id, port, to: added.id })
    }
    change(next)
    selectOnly([added.id])
  }

  const createAction = (type: ActionType) => {
    // Declared defaults only: a required setting without one stays absent
    // (the node is a draft that needs configuration), never blank.
    const parameters = Object.fromEntries(
      type.parameters.flatMap((p) => (p.default === undefined ? [] : [[p.key, p.default]])),
    )
    api
      .createAction(profileId, {
        name: type.name,
        actionType: type.id,
        parameters,
        description: "",
        icon: newActionIcon(type),
        label: null,
      })
      .then(async (action) => {
        await onActionsChanged()
        addEntry(actionEntry(action, type))
        toast.success(t("workflows:builder.toast.actionCreated", { name: action.name }), {
          description: t("workflows:builder.toast.actionCreatedHint"),
        })
      })
      .catch((e: unknown) => {
        toast.error(t("workflows:builder.toast.actionFailed"), {
          description: t("workflows:builder.toast.actionFailedHint", { error: errorMessage(e) }),
        })
      })
  }

  const doUndo = () => {
    setState(undo)
  }
  const doRedo = () => {
    setState(redo)
  }
  const doCopy = () => {
    const copied = copy(graph, selected)
    if (copied) clipboard.current = copied
  }
  const doPaste = () => {
    if (!clipboard.current) return
    const pasted = paste(graph, clipboard.current)
    change(pasted.graph)
    selectOnly(pasted.ids)
  }
  // Cut: copied, then removed in one undo step (never the start node).
  const doCut = () => {
    const copied = copy(graph, selected)
    if (!copied) return
    clipboard.current = copied
    change(
      removeNodes(
        graph,
        copied.nodes.map((n) => n.id),
      ),
    )
    selectOnly([])
  }
  // Duplicate: a copy next to the selection, without touching the clipboard.
  const doDuplicate = () => {
    const copied = copy(graph, selected)
    if (!copied) return
    const pasted = paste(graph, copied)
    change(pasted.graph)
    selectOnly(pasted.ids)
  }
  const doLayout = () => {
    change(autoLayout(graph))
    window.requestAnimationFrame(() => {
      readableFit(flow, canvas.current)
    })
  }

  // Keyboard shortcuts of the editor (deleting is handled by the canvas).
  useEditorShortcuts({
    undo: doUndo,
    redo: doRedo,
    copy: doCopy,
    cut: doCut,
    paste: doPaste,
    duplicate: doDuplicate,
    save,
  })

  useTitlebar({
    actions: [
      {
        id: "workflows.save",
        label: t("workflows:builder.save.label"),
        icon: Save,
        placement: "primary" as const,
        order: 1,
        disabled: !canSave,
        busy: saving,
        onSelect: save,
        hint: !dirty
          ? t("workflows:builder.save.noChanges")
          : errors.length > 0
            ? t("workflows:builder.save.fixProblems", { count: errors.length })
            : workflow.name
              ? t("navigation:toolbar.withShortcut", {
                  label: t("workflows:builder.save.label"),
                  shortcut: shortcutLabel("S"),
                })
              : t("workflows:builder.save.needsName"),
      },
      {
        id: "workflows.run",
        label: running ? t("workflows:builder.run.cancel") : t("workflows:builder.run.label"),
        icon: Play,
        placement: "primary" as const,
        order: 2,
        disabled: running ? !onCancelRun : !canRun || dirty,
        hint: running
          ? t("workflows:builder.run.cancelHint")
          : dirty
            ? t("workflows:builder.run.saveFirst")
            : canRun
              ? t("workflows:builder.run.inAgent", { name: initial.name })
              : (runBlocked ?? t("workflows:builder.run.hint")),
        onSelect: running ? onCancelRun : onRun,
      },
      // A draft is kept apart from what runs (protocol 26); a new workflow
      // is published first.
      ...(decisions && !isNew
        ? [
            {
              id: "workflows.save-draft",
              label: t("workflows:revisions.saveDraft"),
              icon: FileClock,
              placement: "overflow" as const,
              order: 3,
              disabled: !dirty || saving || workflow.name.length === 0,
              onSelect: saveDraft,
            },
          ]
        : []),
      // One workflow as a file (protocol 26): what is shown, the head or an
      // opened revision or draft; never a program, its arguments or a secret.
      ...(decisions && !isNew
        ? [
            {
              id: "workflows.export",
              label: t("workflows:file.export"),
              icon: FileDown,
              placement: "overflow" as const,
              order: 4,
              disabled: edited,
              hint: edited ? t("workflows:file.saveFirst") : undefined,
              onSelect: () => {
                void chooseExportPath(initial.name).then((path) => {
                  if (!path) return
                  api.exportWorkflowFile(profileId, initial.id, path, opened?.revision).then(
                    () => toast.success(t("workflows:file.exported", { name: initial.name })),
                    (e: unknown) =>
                      toast.error(t("workflows:file.exportFailed"), {
                        description: errorMessage(e),
                      }),
                  )
                })
              },
            },
            {
              id: "workflows.import-into",
              label: t("workflows:file.importInto"),
              icon: FileUp,
              placement: "overflow" as const,
              order: 5,
              onSelect: () => {
                void importWorkflowFile(profileId, initial.id).then((imported) => {
                  if (imported) onImported?.(imported)
                })
              },
            },
          ]
        : []),
    ],
  })

  useStatusItem(
    errors.length > 0
      ? {
          id: "workflows.problems",
          owner: "core",
          placement: "left",
          priority: 60,
          label: t("workflows:builder.problems", { count: errors.length }),
          tooltip: t("workflows:builder.problemsTooltip"),
          tone: "danger",
        }
      : null,
  )

  const nodes: FlowNode[] = useMemo(
    () =>
      graph.nodes.map((node) => {
        const text = describeNode(node, lookup, t)
        const action = node.type === "action" ? actions.find((a) => a.id === node.action) : null
        const type = action ? types.find((t) => t.id === action.actionType) : undefined
        return {
          id: node.id,
          type: "workflow",
          position: node.position,
          measured: sizes[node.id],
          selected: selected.includes(node.id),
          deletable: node.type !== "trigger",
          data: {
            type: node.type,
            ports: outputPorts(node).map((port) => ({ port, label: portLabel(port, node, t) })),
            title: text.title,
            detail: text.detail,
            icon: action?.icon ?? type?.node?.icon ?? null,
            issues: issues.filter((i) => i.node === node.id),
            run: run?.[node.id],
          },
        }
      }),
    [graph.nodes, lookup, actions, types, selected, issues, run, sizes, t],
  )
  // React Flow's own texts in the window's language: the connections are
  // named by the steps they join, never by node ids. Again when `t` (the
  // language) changes.
  // eslint-disable-next-line react-hooks/exhaustive-deps
  const ariaLabelConfig = useMemo(() => reactFlowLabels(), [t])
  const titles = useMemo(() => new Map(nodes.map((n) => [n.id, n.data.title])), [nodes])
  const edges: Edge[] = useMemo(
    () =>
      graph.edges.map((edge) => {
        const id = edgeId(edge)
        const broken = brokenEdges.get(id)
        const taken =
          run?.[edge.from]?.state === "done" &&
          (run[edge.to]?.state === "running" ||
            (run[edge.to]?.state === "done" &&
              (run[edge.to] as { report: { status: string } }).report.status !== "skipped"))
        return {
          id,
          source: edge.from,
          sourceHandle: edge.port,
          target: edge.to,
          targetHandle: "in",
          selected: selectedEdges.includes(id),
          ariaLabel: t("workflows:builder.a11y.edge", {
            from: titles.get(edge.from) ?? edge.from,
            to: titles.get(edge.to) ?? edge.to,
          }),
          label:
            edge.port === "out"
              ? undefined
              : portLabel(
                  edge.port,
                  graph.nodes.find((n) => n.id === edge.from),
                  t,
                ),
          animated: run?.[edge.to]?.state === "running",
          style: broken
            ? { stroke: EDGE_COLOR.error, strokeWidth: 2, strokeDasharray: "5 4" }
            : { stroke: edgeColor(edge.port), strokeWidth: taken ? 2.5 : 1.5 },
          markerEnd: {
            type: MarkerType.ArrowClosed,
            color: broken ? EDGE_COLOR.error : edgeColor(edge.port),
          },
          ...(broken
            ? {
                className: "invalid",
                ariaLabel: edgeProblemText(broken),
                data: { problem: broken },
              }
            : {}),
          labelBgPadding: [4, 2] as [number, number],
          labelStyle: { fontSize: 11 },
        }
      }),
    [graph.edges, graph.nodes, selectedEdges, run, brokenEdges, titles, t],
  )

  // A deletion on the canvas reaches the builder as removed nodes and removed
  // connections, in separate calls of the same moment (deleting a node
  // removes its connections too). Each applies to the graph as it is by
  // then, and together they are one undo step: undo brings the node back
  // with its connections.
  const removal = useRef<string | null>(null)
  const removalStep = () => {
    if (removal.current === null) {
      removal.current = `remove:${String(Date.now())}:${String(Math.random())}`
      queueMicrotask(() => {
        removal.current = null
      })
    }
    return removal.current
  }

  // React Flow 13 passes a NodeChangeset (iterable, one queued change per
  // element and type); the handler reads it as a plain list.
  const onNodesChange = (changeset: NodeChangeset<FlowNode>) => {
    const changes = changeset.toArray()
    let next = graph
    let selection: string[] | null = null
    let settled = false
    let moved = false
    const measuredNow: Record<string, { width: number; height: number }> = {}
    for (const c of changes) {
      if (c.type === "dimensions" && c.dimensions) measuredNow[c.id] = c.dimensions
      if (c.type === "position" && c.position) {
        const position = c.position
        if (c.dragging && !dragOrigin.current) dragOrigin.current = graph
        next = updateNode(next, c.id, (n) => ({ ...n, position }))
        moved = true
      }
      if (c.type === "position" && c.dragging === false) settled = true
      if (c.type === "select") {
        selection ??= [...selected]
        selection = c.selected
          ? [...new Set([...selection, c.id])]
          : selection.filter((id) => id !== c.id)
      }
    }
    if (Object.keys(measuredNow).length > 0) setSizes((current) => ({ ...current, ...measuredNow }))
    const removed = changes.filter((c) => c.type === "remove").map((c) => c.id)
    if (removed.length > 0) {
      const step = removalStep()
      setState((s) => commit(s, removeNodes(s.present, removed), step))
      setSelected([])
      return
    }
    if (selection) setSelected(selection)
    if (moved && !dragOrigin.current) {
      // Moved without dragging (arrow keys): one undo step per move.
      change(next)
      return
    }
    if (next !== graph) setState((s) => replace(s, next))
    if (settled && dragOrigin.current) {
      const origin = dragOrigin.current
      dragOrigin.current = null
      setState((s) => settle(s, origin))
    }
  }

  const onEdgesChange = (changeset: EdgeChangeset) => {
    const changes = changeset.toArray()
    const removed = changes.filter((c) => c.type === "remove").map((c) => c.id)
    if (removed.length > 0) {
      const step = removalStep()
      setState((s) =>
        commit(
          s,
          removeEdges(
            s.present,
            s.present.edges.filter((e) => removed.includes(edgeId(e))),
          ),
          step,
        ),
      )
    }
    let selection = selectedEdges
    for (const c of changes) {
      if (c.type === "select") {
        selection = c.selected ? [...selection, c.id] : selection.filter((id) => id !== c.id)
      }
    }
    if (selection !== selectedEdges) setSelectedEdges(selection)
  }

  const toEdge = (c: Connection | Edge): GraphEdge => ({
    from: c.source,
    port: (c.sourceHandle ?? "out") as GraphPort,
    to: c.target,
  })
  const onConnect = (connection: Connection) => {
    const edge = toEdge(connection)
    const problem = connectionProblem(graph, edge)
    if (problem) toast.error(problem)
    else change(connect(graph, edge))
  }
  // A connection dropped where it cannot go: say why.
  const onConnectEnd = (_: MouseEvent | TouchEvent, state: FinalConnectionState) => {
    if (state.isValid !== false || !state.toNode) return
    const [from, to, port] =
      state.fromHandle.type === "target"
        ? [state.toNode.id, state.fromNode.id, state.toHandle?.id ?? "out"]
        : [state.fromNode.id, state.toNode.id, state.fromHandle.id ?? "out"]
    const problem = connectionProblem(graph, { from, port: port as GraphPort, to })
    if (problem) toast.error(problem)
  }
  const onReconnect = (old: Edge, connection: Connection) => {
    const result = reconnect(graph, toEdge(old), toEdge(connection))
    if (result.problem) toast.error(result.problem)
    else change(result.graph)
  }

  const onDrop = (event: React.DragEvent) => {
    const key = event.dataTransfer.getData(DRAG_TYPE)
    const entry = groups.flatMap((g) => g.entries).find((e) => e.key === key)
    // Unavailable entries (plugin actions that cannot run) are never placed.
    if (!entry || entry.unavailable) return
    event.preventDefault()
    addEntry(entry, flow.screenToFlowPosition({ x: event.clientX, y: event.clientY }))
  }

  const node = selected.length === 1 ? graph.nodes.find((n) => n.id === selected[0]) : undefined
  // Outputs of the shown run, for mapping previews.
  const runValues = Object.fromEntries(
    Object.entries(run ?? {}).flatMap(([id, state]) =>
      state.state === "done" && state.report.output ? [[id, state.report.output]] : [],
    ),
  )

  return (
    <div className="flex h-[calc(100svh-var(--titlebar-height)-var(--statusbar-height)-3rem)] min-h-[28rem] flex-col overflow-hidden rounded-lg border bg-background">
      <div className="box-content flex h-(--toolbar-height) shrink-0 items-center gap-2 border-b px-2">
        <Button
          variant="ghost"
          size="icon-sm"
          aria-label={
            panels.catalog ? t("workflows:builder.hideCatalog") : t("workflows:builder.showCatalog")
          }
          aria-pressed={panels.catalog}
          onClick={() => {
            setPanels((p) => ({ ...p, catalog: !p.catalog }))
          }}
        >
          <PanelLeft />
        </Button>
        <div className="flex min-w-0 flex-1 items-center gap-2">{toolbar}</div>
        <div className="flex items-center" role="toolbar" aria-label={t("workflows:builder.edit")}>
          <ToolButton
            label={t("workflows:builder.undo")}
            shortcut={shortcutLabel("Z")}
            disabled={state.past.length === 0}
            onClick={doUndo}
          >
            <Undo2 />
          </ToolButton>
          <ToolButton
            label={t("workflows:builder.redo")}
            shortcut={shortcutLabel("Z", true)}
            disabled={state.future.length === 0}
            onClick={doRedo}
          >
            <Redo2 />
          </ToolButton>
          <ToolButton label={t("workflows:builder.arrange")} onClick={doLayout}>
            <LayoutGrid />
          </ToolButton>
        </div>
        <span className="text-xs text-muted-foreground" aria-live="polite">
          {dirty ? t("workflows:builder.unsaved") : t("workflows:builder.saved")}
        </span>
        <Button
          variant="ghost"
          size="icon-sm"
          aria-label={
            panels.inspector
              ? t("workflows:builder.hideInspector")
              : t("workflows:builder.showInspector")
          }
          aria-pressed={panels.inspector}
          onClick={() => {
            setPanels((p) => ({ ...p, inspector: !p.inspector }))
          }}
        >
          <PanelRight />
        </Button>
      </div>
      <div className="flex min-h-0 flex-1">
        {panels.catalog && (
          <aside
            className="flex w-56 shrink-0 flex-col border-r"
            aria-label={t("workflows:builder.catalog")}
          >
            <CatalogPanel
              groups={groups}
              onAdd={(entry) => {
                addEntry(entry)
              }}
              onCreateAction={createAction}
            />
          </aside>
        )}
        <div
          className="relative min-w-0 flex-1"
          onDragOver={(event) => {
            if (event.dataTransfer.types.includes(DRAG_TYPE)) {
              event.preventDefault()
              event.dataTransfer.dropEffect = "copy"
            }
          }}
          onDrop={onDrop}
          ref={canvas}
          data-testid="workflow-canvas"
        >
          <ReactFlow<FlowNode>
            nodes={nodes}
            edges={edges}
            nodeTypes={NODE_TYPES}
            ariaLabelConfig={ariaLabelConfig}
            onNodesChange={onNodesChange}
            onEdgesChange={onEdgesChange}
            onConnect={onConnect}
            onConnectEnd={onConnectEnd}
            onReconnect={onReconnect}
            onMoveEnd={(_, viewport) => {
              saveViewport(initial.id, viewport)
            }}
            isValidConnection={(c) => connectionProblem(graph, toEdge(c)) === null}
            onInit={() => {
              setReady(true)
            }}
            onPaneClick={() => {
              selectOnly([])
            }}
            deleteKeyCode={["Backspace", "Delete"]}
            // React Flow 13 lifts a selected connection above the steps by
            // default; keep it under them, as before the upgrade.
            elevateEdgesOnSelect={false}
            multiSelectionKeyCode={IS_MAC ? "Meta" : "Control"}
            minZoom={0.2}
            maxZoom={2}
          >
            <Background gap={20} size={1} />
            <Controls showInteractive={false} position="bottom-left" />
            <ProblemsPanel problems={problems} where={problemPlace} onShow={showProblem} />
            <MiniMap
              pannable
              zoomable
              position="bottom-right"
              style={{ width: 160, height: 100 }}
              nodeBorderRadius={6}
              bgColor="var(--color-card)"
              maskColor="color-mix(in oklab, var(--color-muted) 70%, transparent)"
              nodeColor={(n) =>
                (n.data as { issues?: unknown[] }).issues?.length
                  ? "var(--color-destructive)"
                  : "var(--color-muted-foreground)"
              }
              className="rounded-md border"
            />
          </ReactFlow>
        </div>
        {panels.inspector && (
          // References in this workflow resolve in its runs, which have their
          // own project: the picker never shows the active project as theirs.
          <VariableScopeProvider
            context={{ workflow: initial.id, projectSource: "execution" }}
            names={{ workflow: name.trim() || initial.name }}
          >
            <aside
              className="relative w-68 shrink-0 overflow-x-hidden overflow-y-auto border-l"
              aria-label={t("workflows:builder.inspector")}
            >
              {node ? (
                <NodeInspector
                  graph={graph}
                  node={node}
                  issues={issues.filter((i) => i.node === node.id)}
                  lookup={lookup}
                  projects={view.profile.projects}
                  loopTargets={loopTargets}
                  onChange={(update) => {
                    // Connections through ports the node no longer offers
                    // (a question that stopped branching) go with it.
                    change(pruneEdges(updateNode(graph, node.id, update), node.id))
                  }}
                  onGraphChange={(update) => {
                    change(pruneEdges(update(graph), node.id))
                  }}
                  onDelete={() => {
                    change(removeNodes(graph, [node.id]))
                    selectOnly([])
                  }}
                  run={run?.[node.id]}
                  values={runValues}
                />
              ) : (
                <div className="grid">
                  <div className="grid gap-3 px-4 py-3">
                    <h2 className="text-sm font-semibold">{t("workflows:builder.panel.title")}</h2>
                    <div className="grid gap-1.5">
                      <Label htmlFor="workflow-name" className="text-xs">
                        {t("workflows:builder.panel.name")}
                      </Label>
                      <Input
                        id="workflow-name"
                        value={name}
                        onChange={(e) => {
                          setName(e.target.value)
                        }}
                      />
                    </div>
                    <div className="grid gap-1.5">
                      <Label htmlFor="workflow-description" className="text-xs">
                        {t("workflows:builder.panel.description")}
                      </Label>
                      <Textarea
                        id="workflow-description"
                        rows={2}
                        value={description}
                        onChange={(e) => {
                          setDescription(e.target.value)
                        }}
                      />
                    </div>
                    {(decisions || icon) && (
                      <div className="grid gap-1.5">
                        <Label htmlFor="workflow-icon" className="text-xs">
                          {t("workflows:builder.panel.icon")}
                        </Label>
                        <IconPicker
                          id="workflow-icon"
                          value={icon ?? null}
                          onChange={(next) => {
                            setIcon(next ?? undefined)
                          }}
                        />
                      </div>
                    )}
                    {(decisions || !enabled) && (
                      <div className="grid gap-1">
                        <div className="flex items-center justify-between gap-2">
                          <Label htmlFor="workflow-enabled" className="text-xs">
                            {t("workflows:builder.panel.enabled")}
                          </Label>
                          <Switch
                            id="workflow-enabled"
                            checked={enabled}
                            onCheckedChange={(next) => {
                              if (isNew) {
                                setEnabled(next)
                                return
                              }
                              // Takes effect at once: no new revision.
                              api.setWorkflowEnabled(profileId, initial.id, next).then(
                                () => {
                                  setEnabled(next)
                                  toast.success(
                                    next
                                      ? t("workflows:builder.toast.enabled")
                                      : t("workflows:builder.toast.disabled"),
                                  )
                                },
                                (e: unknown) =>
                                  toast.error(t("workflows:builder.toast.enableFailed"), {
                                    description: errorMessage(e),
                                  }),
                              )
                            }}
                          />
                        </div>
                        <p className="text-xs text-muted-foreground">
                          {enabled
                            ? t("workflows:builder.panel.enabledHint")
                            : t("workflows:builder.panel.disabledHint")}
                        </p>
                      </div>
                    )}
                    {imported && imported.result.workflow === initial.id && (
                      <ImportSummary
                        result={imported.result}
                        workflowId={initial.id}
                        nodeTitle={(id) => {
                          const node = graph.nodes.find((n) => n.id === id)
                          return node ? describeNode(node, lookup, t).title : id
                        }}
                        onShowNode={revealNode}
                      />
                    )}
                    {opened && (
                      <div
                        className="grid gap-1 rounded-md border border-amber-500/40 bg-amber-500/10 p-2.5 text-xs"
                        role="status"
                      >
                        <p className="font-medium">
                          {opened.draft
                            ? t("workflows:revisions.editingDraft")
                            : t("workflows:revisions.viewing", { revision: opened.revision })}
                        </p>
                        <p className="text-muted-foreground">
                          {opened.draft
                            ? t("workflows:revisions.editingDraftHint")
                            : t("workflows:revisions.viewingHint")}
                        </p>
                        {!(imported && !imported.result.existing) && (
                          <Button
                            variant="outline"
                            size="sm"
                            className="justify-self-start"
                            onClick={() => onCloseRevision?.()}
                          >
                            {t("workflows:revisions.backToHead")}
                          </Button>
                        )}
                      </div>
                    )}
                    <ProjectScopeSetting
                      scope={projectScope}
                      selectsProjects={selectsProjects(graph, actions, types)}
                      onChange={setProjectScope}
                    />
                    <IssueList issues={graphIssues} />
                    {errors.length > 0 && graphIssues.length === 0 && (
                      <p className="text-xs text-destructive">
                        {t("workflows:builder.panel.nodeProblems", { count: errors.length })}
                      </p>
                    )}
                    {selected.length > 1 && (
                      <p className="text-xs text-muted-foreground">
                        {t("workflows:builder.panel.selected", {
                          count: selected.length,
                          shortcut: shortcutLabel("C"),
                        })}
                      </p>
                    )}
                    {notes.length > 0 && (
                      <div className="grid gap-1 rounded-md border border-amber-500/40 bg-amber-500/10 p-2.5 text-xs">
                        <p className="font-medium">{t("workflows:builder.panel.converted")}</p>
                        <p className="text-muted-foreground">
                          {t("workflows:builder.panel.convertedHint")}
                        </p>
                        <ul className="list-disc pl-4">
                          {notes.map((note) => (
                            <li key={note}>{note}</li>
                          ))}
                        </ul>
                      </div>
                    )}
                    {!isNew && (
                      <div className="flex flex-wrap gap-2">
                        <Button
                          variant="outline"
                          size="sm"
                          onClick={() => {
                            api
                              .duplicateWorkflow(
                                profileId,
                                initial.id,
                                t("workflows:builder.panel.copyName", { name: initial.name }),
                              )
                              .then((copy) => {
                                toast.success(t("workflows:builder.toast.duplicated"))
                                onSaved(copy.id)
                              })
                              .catch((e: unknown) =>
                                toast.error(t("workflows:builder.toast.duplicateFailed"), {
                                  description: errorMessage(e),
                                }),
                              )
                          }}
                        >
                          <Copy /> {t("workflows:builder.panel.duplicate")}
                        </Button>
                        <WorkflowDeleteDialog
                          trigger={
                            <Button variant="ghost" size="sm">
                              <Trash2 /> {t("common:actions.delete")}
                            </Button>
                          }
                          profileId={profileId}
                          view={view}
                          workflow={initial}
                          title={t("workflows:builder.panel.deleteTitle", { name: initial.name })}
                          description={t("workflows:builder.panel.deleteDescription")}
                          onDeleted={() => {
                            toast.success(t("workflows:builder.toast.deleted"))
                            onDeleted()
                          }}
                        />
                      </div>
                    )}
                  </div>
                  <WorkflowInterfaceEditor
                    inputs={inputs}
                    outputs={outputs}
                    onInputs={setInputs}
                    onOutputs={setOutputs}
                  />
                  <VariablesEditor variables={variables} onChange={setVariables} />
                  <TriggersEditor
                    triggers={triggers}
                    paused={triggersPaused}
                    inputs={inputs}
                    onTriggers={setTriggers}
                    onPaused={setTriggersPaused}
                  />
                  {(decisions || states) && <StatesEditor states={states} onChange={setStates} />}
                  {decisions && !isNew && (
                    <RevisionsPanel
                      profileId={profileId}
                      workflowId={initial.id}
                      version={`${JSON.stringify(initial.graph?.version ?? 0)}:${String(revisionsVersion)}:${initial.name}`}
                      onOpen={(opened, revision, draft) => {
                        onOpenRevision?.({ workflow: opened, revision, draft })
                      }}
                      onPublished={() => {
                        onCloseRevision?.()
                        onSaved(initial.id)
                      }}
                    />
                  )}
                  {workflowPanel}
                </div>
              )}
            </aside>
          </VariableScopeProvider>
        )}
      </div>
      <p className={cn("sr-only")} aria-live="polite">
        {errors.length > 0
          ? t("workflows:builder.problems", { count: errors.length })
          : t("workflows:builder.noProblems")}
      </p>
    </div>
  )
}

/**
 * What an imported workflow file could not bring: the actions and project
 * variables to add to this profile, and the commands to set on this
 * computer (a file never carries a program or its arguments), each a link
 * to its node.
 */
function ImportSummary({
  result,
  workflowId,
  nodeTitle,
  onShowNode,
}: {
  result: WorkflowFileImport
  workflowId: string
  nodeTitle: (id: string) => string
  onShowNode: (id: string) => void
}) {
  const { t } = useTranslation()
  const commands = (result.commandsToSet ?? []).map(commandNode)
  const here = commands.filter((c) => c.workflow === workflowId)
  const elsewhere = commands.length - here.length
  const actions = result.missingActions ?? []
  const variables = result.missingProjectVariables ?? []
  return (
    <section
      className="grid gap-1.5 rounded-md border border-sky-500/40 bg-sky-500/10 p-2.5 text-xs"
      aria-label={t("workflows:file.summary")}
    >
      <p className="font-medium">
        {result.existing ? t("workflows:file.draftReplaced") : t("workflows:file.draftCreated")}
      </p>
      <p className="text-muted-foreground">{t("workflows:file.draftHint")}</p>
      {actions.length > 0 && (
        <div className="grid gap-0.5">
          <p className="font-medium">{t("workflows:file.missingActions")}</p>
          <ul className="list-inside list-disc text-muted-foreground">
            {actions.map((a) => (
              <li key={a} className="font-mono">
                {a}
              </li>
            ))}
          </ul>
        </div>
      )}
      {variables.length > 0 && (
        <div className="grid gap-0.5">
          <p className="font-medium">{t("workflows:file.missingVariables")}</p>
          <ul className="list-inside list-disc text-muted-foreground">
            {variables.map((v) => (
              <li key={v} className="font-mono">
                projects.current.{v}
              </li>
            ))}
          </ul>
        </div>
      )}
      {commands.length > 0 && (
        <div className="grid gap-0.5">
          <p className="font-medium">{t("workflows:file.commandsToSet")}</p>
          <p className="text-muted-foreground">{t("workflows:file.commandsToSetHint")}</p>
          <ul className="grid gap-0.5">
            {here.map((c) => (
              <li key={c.node}>
                <Button
                  variant="link"
                  size="sm"
                  className="h-auto p-0 text-xs"
                  onClick={() => {
                    onShowNode(c.node)
                  }}
                >
                  {nodeTitle(c.node)}
                </Button>
              </li>
            ))}
          </ul>
          {elsewhere > 0 && (
            <p className="text-muted-foreground">
              {t("workflows:file.commandsElsewhere", { count: elsewhere })}
            </p>
          )}
        </div>
      )}
    </section>
  )
}
