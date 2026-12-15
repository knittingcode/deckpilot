import {
  DndContext,
  DragOverlay,
  KeyboardSensor,
  PointerSensor,
  defaultAnnouncements,
  useSensor,
  useSensors,
  type Announcements,
  type DragEndEvent,
  type DragStartEvent,
} from "@dnd-kit/core"
import { ListOrdered, Redo2, RotateCcw, Save, Undo2 } from "lucide-react"
import {
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useEffectEvent,
  useId,
  useLayoutEffect,
  useRef,
  useState,
  type KeyboardEvent,
  type ReactNode,
} from "react"
import { toast } from "sonner"

import { DeviceCanvas } from "@/components/device-canvas"
import { ModalShell } from "@/components/dialogs"
import { DialogsContext } from "@/components/dialogs/use-dialogs"
import { KEY_SIZE, keyBorderPixels } from "@/components/device-geometry"
import { EmptyState, ErrorNotice } from "@/components/page"
import { Button } from "@/components/ui/button"
import { displayPixels, useDevicePixelRatio } from "@/hooks/use-device-pixel-ratio"
import { IS_MAC } from "@/hooks/use-navigation"
import { api, errorMessage } from "@/lib/api"
import { appliedByAgent, toastSaved } from "@/lib/agent-reload"
import { useActionModules, useAppContext } from "@/lib/app-context"
import {
  controlCapabilities,
  describeIncompatibility,
  whyNotForTrigger,
  whyNotOnControl,
} from "@/lib/compatibility"
import { catalogSignature, missingAction } from "@/lib/action-availability"
import { withPluginTypes } from "@/lib/plugin-actions"
import { missingSummary, unavailableText } from "@/components/missing-action-text"
import {
  RUN_SCRIPT,
  SCRIPTS_PLUGIN,
  WORKFLOWS_PLUGIN,
  useIsPluginActive,
} from "@/lib/plugin-features"
import { isSystemBack, systemBackControl } from "@/lib/folder-back"
import { brokenFolderControl, isFolderControl, pressFolderControl } from "@/lib/folder-control"
import {
  bindingsFor,
  controlKey,
  controlLabel,
  page as findPage,
  sameControl,
  sameTrigger,
  setBinding,
  hasWayBack,
  pagePosition,
  targetLabel,
  triggerLabel,
} from "@/lib/layout-model"
import {
  DEFAULT_TIMINGS,
  GESTURES,
  gestureBinding,
  isDisplayOnlyBinding,
  readableTriggers,
} from "@/components/gesture-editor/model"
import { applyEdit, bindingOf, timingProblem } from "@/components/gesture-editor/action-edit"
import { GestureActionEditor } from "@/components/gesture-editor/gesture-action-editor"
import { GestureNotes } from "@/components/gesture-editor/gesture-card"
import { isStepWorkflow, newMultiAction } from "@/lib/multi-action"
import {
  SWITCH_LAYOUT,
  backUnavailable,
  layoutSwitchParameters,
  switchLayoutTitle,
  switchableLayouts,
} from "@/lib/layout-navigation"
import { StepEditor } from "@/pages/workflow-steps"
import { useOptionalEditorSelection } from "@/shell/editor-selection-context"
import { type TranslationKey, useTranslation } from "@/i18n"
import type {
  ActionInstance,
  ActionType,
  BindingTarget,
  ControlBinding,
  ControlId,
  Gesture,
  GestureAssignment,
  GesturePreset,
  DeviceInfo,
  DeviceLayout,
  DeviceModel,
  FolderCountdown,
  GestureTimings,
  ProfileView,
  StoredScript,
  Trigger,
  Workflow,
} from "@/lib/types"
import type { LabelBox, LabelPosition } from "@/lib/key-labels"

import { defaultAppearanceOf, effectiveUsage, shownBinding, stylable } from "./appearance"
import type { IconState } from "./icon-library"
import {
  type KeyLook,
  KeyLookContext,
  type LabelSelection,
  nextSelection,
} from "./key-look-context"
import {
  KeyboardPlacementContext,
  type KeyboardPlacement,
  type PlacementListener,
  placementEvent,
} from "./keyboard-place"
import { LabelOutlines } from "./label-outlines"
import { labelMovedTo, nudge } from "./labels"
import { useExpectedBoxes } from "./use-expected-boxes"
import { incompleteAction, missingParameters } from "@/lib/action-completeness"
import { MAX_DISPLAY_TEMPLATES, resolveDisplayTemplates, shownOnKey } from "@/lib/display-templates"
import { useDisplayRefresh } from "@/components/variable-picker/use-variables"
import { missingForUse } from "@/lib/draft-actions"
import { sameLayout } from "./same-layout"
import {
  type CatalogEntry,
  catalogGroups,
  existingDefault,
  existingPreset,
  newAction,
  newPresetAction,
} from "./catalog"
import { ControlMenu } from "./control-menu"
import { DeletePageDialog } from "./delete-page-dialog"
import {
  boundControls,
  createFolder,
  folderOf,
  isFree,
  opensFolderBesides,
  orderedControls,
  pageDeletion,
  parseControlKey,
  type ActionPreset,
  type DragSource,
} from "./editing"
import { Inspector } from "./inspector"
import { InspectorKeyPreview } from "./key-appearance-editor"
import { escapeEffect } from "./escape"
import { LibraryDock } from "./library-dock"
import { LibraryPanel, type LibraryGesturePreset, type PresetEntry } from "./library-panel"
import {
  applyPreset,
  gestureList,
  gesturePresetEntries,
  planPreset,
  presetAction,
  presetGestureLabel,
  presetName,
  presetSummary,
  presetUnavailable,
} from "./gesture-presets"
import { useSavedActionTools } from "./saved-actions"
import { useActionEdit } from "./use-action-edit"
import { useActionGrants } from "@/plugins/use-action-grants"
import { dragLook } from "./drag-look"
import { DragPreview } from "./drag-preview"
import { PageNavigationDock } from "./page-nav"
import { PageNavigator } from "./page-navigator"
import { newPageName } from "./page-navigation"
import {
  WORK_SESSION_MODULE,
  encodeTarget,
  gestureOnlyGroups,
  markIncompatible,
  targetGroups,
} from "./targets"
import { keyLibrary } from "./library-context"
import { bindingMigrations, movedToWorkflow, wrappedInMultiAction } from "@/lib/context-migration"
import { bindingAccepts } from "@/lib/action-context"
import { contextReason } from "@/lib/action-context-text"
import { useEditorShortcuts } from "@/hooks/use-editor-shortcuts"
import { shortcutLabel } from "@/lib/shortcuts"
import { cn } from "@/lib/utils"
import { useIcons } from "./use-icons"
import { useVisualLibrary } from "./use-visual-library"
import { useLayoutEditing } from "./use-layout-editing"
import { LiveValuesNote } from "./live-values-note"
import { useLiveKeyStates } from "./use-live-key-states"
import { usePreviewFaces } from "./use-preview-faces"
import { useMarqueeFrames } from "./use-marquee-frames"
import { useKeyEffectOverlays } from "@/settings/key-effects/use-key-effect-overlays"
import { previewPixels } from "./canvas-viewport"
import { DeviceViewport } from "./device-viewport"
import {
  adjacentPage,
  canGoBack,
  controlMove,
  peekLayoutHistory,
  popLayoutHistory,
  pushLayoutHistory,
  type EditorMove,
} from "./preview-navigation"
import { useDeviceSimulation } from "./use-device-simulation"
import { type LiveStatus, useLivePreview } from "./use-live-preview"

/**
 * Action types and default gesture timings for the gesture editor. In
 * builds with plugins the plugin types are the ones the app read from the
 * agent (`useActionModules`), available now, rather than whatever the
 * backend's list held when the editor opened.
 */
function useGestureContext() {
  const modules = useActionModules()
  const [listed, setTypes] = useState<ActionType[]>([])
  const types = useMemo(() => withPluginTypes(listed, modules), [listed, modules])
  const [defaults, setDefaults] = useState<GestureTimings>(DEFAULT_TIMINGS)
  useEffect(() => {
    let cancelled = false
    api.listActionTypes().then(
      (result) => {
        if (!cancelled) setTypes(result)
      },
      () => undefined,
    )
    api.getGestureDefaults().then(
      (result) => {
        if (!cancelled) setDefaults(result)
      },
      () => undefined,
    )
    return () => {
      cancelled = true
    }
  }, [])
  return { types, defaults }
}

export function LayoutEditor({
  profileId,
  view,
  model,
  saved,
  notices,
  device = null,
  onDirtyChange,
  onSaved,
}: {
  profileId: string
  view: ProfileView
  model: DeviceModel
  saved: DeviceLayout
  /** Notes about the layout, shown at the top of the workspace (e.g. it is shared). */
  notices?: ReactNode
  /**
   * The connected device the editor is for, as the agent reports it: the
   * layout it shows and whether Back to previous layout can go back.
   */
  device?: DeviceInfo | null
  onDirtyChange: (dirty: boolean) => void
  onSaved: () => void
}) {
  const { t, i18n: translations } = useTranslation()
  const language = translations.language
  const { profiles, refresh, agent } = useAppContext()
  // Actions created by dropping a type from the catalog, until the
  // reloaded profile has them: they are named, drawn and reused at once.
  const [created, setCreated] = useState<ActionInstance[]>([])
  // Actions changed here (a Switch layout key's destination), until the
  // profile is reloaded: changes made against the profile as it is now.
  const [changed, setChanged] = useState<{ base: ActionInstance[]; actions: ActionInstance[] }>({
    base: [],
    actions: [],
  })
  const actions = useMemo(() => {
    const updates = changed.base === view.profile.actions ? changed.actions : []
    return [
      ...view.profile.actions.map((a) => updates.find((c) => c.id === a.id) ?? a),
      ...created.filter((c) => !view.profile.actions.some((a) => a.id === c.id)),
    ]
  }, [view.profile.actions, created, changed])
  const remember = (action: ActionInstance) => {
    if (view.profile.actions.some((a) => a.id === action.id)) {
      setChanged((current) => ({
        base: view.profile.actions,
        actions: [
          ...(current.base === view.profile.actions ? current.actions : []).filter(
            (c) => c.id !== action.id,
          ),
          action,
        ],
      }))
    } else {
      setCreated((current) => [...current.filter((c) => c.id !== action.id), action])
    }
  }
  const gestureContext = useGestureContext()
  const modules = useActionModules()
  const catalog = useMemo(() => catalogGroups(modules), [modules])
  // Plugin actions that only wait for a permission: granted from their row.
  const grants = useActionGrants(modules)
  const withGrant = (entry: CatalogEntry): CatalogEntry => {
    if (entry.unavailable === undefined) return entry
    const needed = grants.missingFor(entry.type.id)
    if (!needed) {
      // Another cause: its reason in words, not the agent's message.
      return {
        ...entry,
        unavailable: unavailableText(modules, entry.type.id, t) ?? entry.unavailable,
      }
    }
    return {
      ...entry,
      unavailable: t("editor:grant.required"),
      grant: {
        label: t("editor:grant.label", { action: entry.type.name, plugin: needed.pluginName }),
        pending: grants.isPending(entry.type.id),
        onGrant: () => {
          grants.request(entry.type.id)
        },
      },
    }
  }
  // Every action type the editor knows, for compatibility
  // (docs/device-controls.md): the backend's list with the plugins', and
  // the catalog's.
  const typeById = useMemo(() => {
    const map = new Map<string, ActionType>()
    for (const module of modules) for (const type of module.actionTypes) map.set(type.id, type)
    for (const group of catalog)
      for (const entry of group.entries) map.set(entry.type.id, entry.type)
    // The modules' types first (with their contexts); the gesture context
    // fills in the ones they do not have.
    for (const type of gestureContext.types) if (!map.has(type.id)) map.set(type.id, type)
    return map
  }, [modules, catalog, gestureContext.types])
  // A binding's saved action in the Inspector: Edit (the Action Library's
  // editor, which says when it changes every place) and Usages.
  const savedActionTools = useSavedActionTools({ profileId, view })
  // Gesture presets of the modules and plugins (layout-editor/gesture-presets.ts).
  const gesturePresetsById = useMemo(
    () => new Map(gesturePresetEntries(modules).map((e) => [e.preset.id, e.preset] as const)),
    [modules],
  )
  // The profile's other layouts for this model, as "Switch to …" entries.
  const switchType = typeById.get(SWITCH_LAYOUT)
  // The profile's scripts, as "Run …" entries of the Scripts plugin's
  // run action: an entry puts an action that names the script by id (never
  // its code) on the control, reusing the profile's action that already
  // does exactly that.
  // Only while the Scripts plugin is on: a disabled plugin still lists
  // its run action, but a key put on it would do nothing.
  const scriptsActive = useIsPluginActive(SCRIPTS_PLUGIN)
  const runScriptType = scriptsActive ? typeById.get(RUN_SCRIPT) : undefined
  const [scripts, setScripts] = useState<StoredScript[]>([])
  useEffect(() => {
    if (!runScriptType) return
    api.listScripts(profileId).then(setScripts, () => {
      setScripts([])
    })
  }, [runScriptType, profileId])
  const scriptPresets = useMemo((): PresetEntry[] => {
    if (!runScriptType) return []
    return scripts.map((s) => ({
      key: `run-script:${s.script.id}`,
      label: t("editor:shell.scriptPreset.label", { script: s.script.name }),
      description:
        s.trust === "trusted"
          ? t("editor:shell.scriptPreset.description", { script: s.script.name })
          : t("editor:shell.scriptPreset.needsReview", { script: s.script.name }),
      category: runScriptType.category,
      type: runScriptType,
      preset: {
        name: s.script.name,
        parameters: { script: { type: "text", value: s.script.id } },
      },
    }))
  }, [runScriptType, scripts, t])
  const switchPresets = useMemo((): PresetEntry[] => {
    if (!switchType) return []
    return switchableLayouts(view.profile.layouts, model.id)
      .filter((l) => l.id !== saved.id)
      .map((l) => ({
        key: `switch-layout:${l.id}`,
        label: t("editor:shell.switchPreset.label", { layout: l.name }),
        description: t("editor:shell.switchPreset.description", { layout: l.name }),
        category: switchType.category,
        type: switchType,
        preset: {
          name: l.name,
          parameters: layoutSwitchParameters({ layout: l.id, page: null, history: "push" }),
        },
      }))
  }, [switchType, view.profile.layouts, model.id, saved.id, t])
  const presets = useMemo(
    () => [...switchPresets, ...scriptPresets],
    [switchPresets, scriptPresets],
  )
  const typeOfTarget = (target: BindingTarget): ActionType | undefined => {
    if (target.type !== "action") return undefined
    const action = actions.find((a) => a.id === target.action)
    return action ? typeById.get(action.actionType) : undefined
  }
  /**
   * Why `target` cannot run from `control` for `trigger`; `null` when it
   * can. Its contexts first (a key's press or display, or a gesture), then
   * the control's inputs.
   */
  const incompatibleFor = (control: ControlId, target: BindingTarget, trigger: Trigger) => {
    const type = typeOfTarget(target)
    if (!type) return null
    const context = bindingAccepts(type, trigger)
    if (context !== true) return contextReason(context)
    return whyNotForTrigger(type, model, control, trigger)
  }
  // Where the editor was in this layout, when it comes back from another
  // view (the shell keeps it; nothing outside the shell).
  const shell = useOptionalEditorSelection()
  const placeKey = `${profileId}:${saved.id}`
  const [initialPlace] = useState(() => shell?.place(placeKey))
  const editing = useLayoutEditing(
    model,
    saved,
    (control, target, trigger) => incompatibleFor(control, target, trigger) === null,
    initialPlace,
  )
  const { draft, pageId, selected, editable, selection, commands } = editing
  const rememberPlace = shell?.rememberPlace
  const trail = editing.trail
  useEffect(() => {
    rememberPlace?.(placeKey, { pageId, trail, selection })
  }, [rememberPlace, placeKey, pageId, trail, selection])
  const [errors, setErrors] = useState<string[]>([])
  // The draft action whose editor opened by itself (see `pendingSetup`).
  const [autoOpened, setAutoOpened] = useState<string | null>(null)
  // Empty labels however written (`null` in the draft, left out by the
  // agent) are the same layout: a drop that was saved is not "unsaved".
  const dirty = !sameLayout(draft, editing.baseline)
  // The gesture whose assignment is open in place of the device preview,
  // with the values typed there (use-action-edit.ts). They are unsaved
  // changes of the editor as much as the draft's are.
  const actionEdit = useActionEdit({
    draft,
    profileId,
    modelId: model.id,
    pageId,
    focus: selection.focus,
  })
  const unsaved = dirty || actionEdit.dirty
  const { projects } = view.profile
  // Multi Actions created here, likewise until the reloaded profile has them.
  const [createdWorkflows, setCreatedWorkflows] = useState<Workflow[]>([])
  const workflows = useMemo(
    () => [
      ...view.profile.workflows,
      ...createdWorkflows.filter((c) => !view.profile.workflows.some((w) => w.id === c.id)),
    ],
    [view.profile.workflows, createdWorkflows],
  )
  // The Multi Action whose steps are open.
  const [stepsOf, setStepsOf] = useState<string | null>(null)
  const openSteps = workflows.find((w) => w.id === stepsOf)
  const profile = useMemo(() => ({ actions, workflows, projects }), [actions, workflows, projects])
  const library = useIcons(profileId)
  // Read again when a plugin changed (installed, enabled, disabled,
  // removed): its icons and backgrounds come and go with it.
  const visualLibrary = useVisualLibrary(
    modules
      .filter((m) => m.id.includes("."))
      .map((m) => `${m.id}:${String(m.enabled)}`)
      .join(","),
  )
  // The page's actions whose keys may show live values: the agent reports
  // their states, the same ones the device's keys show.
  const pageActions = useMemo(
    () =>
      (findPage(draft, pageId)?.bindings ?? []).flatMap((b) =>
        b.target.type === "action" ? [b.target.action] : [],
      ),
    [draft, pageId],
  )
  const liveStates = useLiveKeyStates(profileId, pageActions, agent)
  // Keys whose action (any gesture) is a draft that needs configuration:
  // marked on the canvas until it is configured.
  const needsSetup = useMemo(() => {
    const marks = new Map<string, string>()
    for (const binding of findPage(draft, pageId)?.bindings ?? []) {
      const target = binding.target
      if (target.type !== "action") continue
      const missing = missingForUse(target.action, target.overrides, actions, (id) =>
        typeById.get(id),
      )
      const action = actions.find((a) => a.id === target.action)
      if (missing.length > 0 && action) marks.set(controlKey(binding.control), action.name)
    }
    return marks
  }, [draft, pageId, actions, typeById])
  // What the plugins can run now, as the agent last reported it: the
  // previews are drawn again when it changes (a plugin comes back, goes
  // away, or a permission is granted), so a key never shows a stale
  // missing-plugin face.
  const catalogVersion = useMemo(() => catalogSignature(modules), [modules])
  // The key size the canvas shows the device at (device-viewport.tsx: its
  // zoom), once the zoom has rested.
  const [unit, setUnit] = useState<number>(KEY_SIZE.fallback)
  // Key images are drawn for the size they are shown at (inside the key's
  // border, device-canvas.tsx) on this display, never scaled up from the
  // device's pixels, within the sizes the renderer draws. Only the
  // preview: the device draws its own images.
  const pixelRatio = useDevicePixelRatio()
  const keyPixels = previewPixels(displayPixels(unit - 2 * keyBorderPixels(unit), pixelRatio))
  // The Auto Exit countdown the agent reports for the folder the device
  // shows in the live preview (use-live-preview.ts): the Canvas draws it on
  // the folder's Back key, as the device does, while it shows that page.
  const [deviceCountdown, setDeviceCountdown] = useState<{
    page: string
    countdown: FolderCountdown
  } | null>(null)
  const shownCountdown = deviceCountdown?.page === pageId ? deviceCountdown.countdown : null
  // Titles and labels with variables are drawn again when the agent reports
  // a change of what they show (profile, project, shared values), as the
  // device is: the Canvas, the Inspector and the device agree.
  const displayTick = useDisplayRefresh(profileId)
  const { faces, images, incompatible, reports, labelBoxes, navigation } = usePreviewFaces(
    profileId,
    draft,
    pageId,
    `${library.icons.map((i) => i.id).join(",")}|${String(visualLibrary.version)}`,
    liveStates.live,
    keyPixels,
    `${catalogVersion}|${String(displayTick)}`,
    shownCountdown,
  )
  // Scrolling titles play as on the device (unless motion is reduced).
  const animations = useMarqueeFrames(profileId, draft, pageId, reports, liveStates.live, keyPixels)
  const iconState: IconState = {
    ...library,
    usage: (icon) => effectiveUsage(icon.usages, icon.id, editing.baseline, draft),
  }
  // The key the Inspector's fixed preview column shows: the one selected
  // key, unless it is the folder's protected Back (nothing to set there).
  const previewControl =
    selected.length === 1 && selection.focus && !isSystemBack(model, draft, pageId, selection.focus)
      ? selection.focus
      : null
  // The settings column starts at its top for every newly selected key.
  const inspectorScroll = useRef<HTMLDivElement>(null)
  const focusKey = selection.focus ? controlKey(selection.focus) : null
  useEffect(() => {
    const scroller = inspectorScroll.current
    if (!scroller) return
    scroller.scrollTop = 0
    scroller.closest("[data-slot=inspector-region]")?.removeAttribute("data-scrolled")
  }, [focusKey])
  // An icon the key menu could not import or paste, for the selected key.
  const [lookProblem, setLookProblem] = useState<string | null>(null)
  const keyLabelsDrawn = agent?.capabilities?.includes("keyLabels") === true
  // The selected label of a key: shared by the Inspector's Labels section
  // and the outlines drawn over the selected key on the Canvas.
  const [labelSelection, setLabelSelection] = useState<LabelSelection | null>(null)
  const selectLabel = useCallback((key: string, id: string | null, edit = false) => {
    setLabelSelection((current) => nextSelection(current, key, id, edit))
  }, [])
  // What the Inspector's key header and its popovers read: the Canvas's
  // images of the keys, the icons and the one way to restyle the selection.
  const keyLook: KeyLook = {
    labelSelection,
    selectLabel,
    profileId,
    problem: lookProblem,
    setProblem: setLookProblem,
    draft,
    pageId,
    defaults: defaultAppearanceOf(model),
    images,
    animations,
    faces,
    reports,
    labelBoxes,
    keyLabels: keyLabelsDrawn,
    icons: iconState,
    library: visualLibrary,
    typeOf: (control) => {
      const target = shownBinding(draft, pageId, control)?.target
      return target ? typeOfTarget(target) : undefined
    },
    restyle: commands.restyle,
  }
  // The selected key's labels on the Canvas: their outlines over the key's
  // image (the renderer's boxes), selected, dragged and double-clicked to
  // edit as in the Inspector's stage. One key only; none while the agent
  // does not draw labels.
  const outlined = selection.controls.length === 1 ? selection.controls[0] : undefined
  const outlinedKey = outlined ? controlKey(outlined) : null
  const outlinedBoxes = outlinedKey ? labelBoxes.get(outlinedKey) : undefined
  // Nudges and drags start from where a label was moved to, until the
  // renderer's next boxes arrive (as on the Inspector's stage), and each
  // move changes the key's labels as they are in the latest draft.
  const outlinedExpected = useExpectedBoxes(outlinedBoxes ?? NO_BOXES)
  const canvasLabel =
    outlinedKey && keyLabelsDrawn && outlinedBoxes?.length && labelSelection?.key === outlinedKey
      ? labelSelection.id
      : null
  const moveCanvasLabel = (id: string, position: LabelPosition) => {
    if (!outlinedKey) return
    commands.restyle(labelMovedTo(id, position), `label-move:${outlinedKey}:${id}`)
  }
  const labelOverlays = useMemo(() => {
    const overlays = new Map<string, ReactNode>()
    if (!outlinedKey || !outlinedBoxes?.length || !keyLabelsDrawn) return overlays
    overlays.set(
      outlinedKey,
      <LabelOutlines
        compact
        boxes={outlinedBoxes}
        expected={outlinedExpected}
        selected={labelSelection?.key === outlinedKey ? labelSelection.id : null}
        onSelect={(id) => {
          selectLabel(outlinedKey, id)
          // The arrows then nudge it: the key under the label takes the
          // focus (a press on an outline does not move it by itself).
          document
            .querySelector<HTMLElement>(
              `[data-slot=device-canvas] [data-control="${CSS.escape(outlinedKey)}"]`,
            )
            ?.focus({ preventScroll: true })
        }}
        onEdit={(id) => {
          selectLabel(outlinedKey, id, true)
        }}
        onMove={moveCanvasLabel}
      />,
    )
    return overlays
    // `commands` changes with the editor; `outlinedExpected.moved` with its boxes.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [
    outlinedKey,
    outlinedBoxes,
    outlinedExpected.boxes,
    keyLabelsDrawn,
    labelSelection,
    draft,
    pageId,
  ])
  // The key effects the device shows (a running command's pulse, a
  // finished one's flashes), drawn over the same keys here, under the
  // label outlines.
  const effectOverlays = useKeyEffectOverlays({
    agent,
    device,
    layoutId: draft.id,
    pageId,
    keyPixels,
  })
  const canvasOverlays = useMemo(() => {
    if (effectOverlays.size === 0) return labelOverlays
    const merged = new Map(effectOverlays)
    for (const [key, node] of labelOverlays) {
      const effect = merged.get(key)
      merged.set(
        key,
        effect ? (
          <>
            {effect}
            {node}
          </>
        ) : (
          node
        ),
      )
    }
    return merged
  }, [effectOverlays, labelOverlays])
  // Without the Workflows plugin, graph workflows on keys are kept and not
  // run, and read-only here.
  const workflowsActive = useIsPluginActive(WORKFLOWS_PLUGIN)
  const groups = useMemo(
    () =>
      targetGroups(
        profile,
        draft,
        pageId,
        (type) => {
          // An assigned action whose plugin is missing: the short reason
          // in words (never the plugin's id or the agent's raw reason).
          const lost = missingAction(modules, type)
          if (lost) return missingSummary(lost, t)
          // Only permissions to grant: said in words, never the permission id.
          return grants.missingFor(type)
            ? t("editor:grant.required")
            : unavailableText(modules, type, t)
        },
        workflowsActive,
        view.workflowEntries,
        (type) => missingAction(modules, type),
      ),
    // The groups' labels are translated: rebuilt when the language changes.
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [profile, draft, pageId, modules, language, workflowsActive, view.workflowEntries],
  )
  const workSessionOn = modules.some((m) => m.id === WORK_SESSION_MODULE && m.enabled)
  const bound = boundControls(draft, pageId)
  const controls = orderedControls(model)

  /** The targets, those that cannot go on `control` marked with the reason. */
  const groupsFor = (control: ControlId) =>
    markIncompatible(groups, (typeId) => {
      const type = typeById.get(typeId)
      return type ? whyNotOnControl(type, model, control) : null
    })
  // The library is for the selected control, when exactly one is.
  const libraryControl = selected.length === 1 ? (selected[0] ?? null) : null
  // What can go on a key, display-only types apart (their contexts).
  const keyLib = keyLibrary(
    libraryControl ? groupsFor(libraryControl) : groups,
    catalog,
    presets,
    (id) => typeById.get(id),
  )
  // Gesture presets in the library: unavailable while an action they need
  // cannot run, not for the selected control when it cannot take them.
  const libraryGesturePresets: LibraryGesturePreset[] = [...gesturePresetsById.values()].map(
    (preset) => {
      const unavailable = presetUnavailable(modules, preset, (id) => typeById.get(id))
      const plan = libraryControl
        ? planPreset({
            preset,
            model,
            layout: draft,
            pageId,
            control: libraryControl,
            typeOf: (id) => typeById.get(id),
          })
        : null
      return {
        id: preset.id,
        label: presetName(preset),
        summary: presetSummary(preset),
        category: preset.category,
        icon: preset.icon ?? null,
        ...(unavailable ? { unavailable } : {}),
        ...(plan && !plan.ok ? { incompatible: plan.reason } : {}),
      }
    },
  )

  /**
   * Why what is dragged cannot be dropped on `control`, in words; `null`
   * when it can. An action that cannot run from the control (any of its
   * triggers, or the ones a moved control's bindings use) is refused.
   */
  const dropRejection = (control: ControlId, dragged: unknown): string | null => {
    const source = dragged as DragSource | undefined
    if (!source) return null
    // The folder's system Back is the agent's: nothing goes on it, and it
    // does not move.
    if (
      isSystemBack(model, draft, pageId, control) ||
      (source.type === "control" && isSystemBack(model, draft, pageId, source.control))
    ) {
      return t("editor:systemBack.dropRefused")
    }
    // A folder key only opens its folder: no action, workflow or page goes
    // on it (moving it, or another key onto it, swaps them).
    if (source.type !== "control" && isFolderControl(draft, pageId, control)) {
      return t("editor:folderControl.dropRefused")
    }
    if (
      source.type === "target" &&
      opensFolderBesides(model, draft, pageId, control, source.target)
    ) {
      return t("editor:folderControl.needsFreeKey")
    }
    // A drop on a key binds its press (or click): the type's contexts
    // must allow a key (or a display), as for every other way of assigning.
    const onKey = (type: ActionType) => {
      const context = bindingAccepts(type, { type: "press" })
      return context === true ? whyNotOnControl(type, model, control) : contextReason(context)
    }
    if (source.type === "actionType") {
      const type = typeById.get(source.actionType)
      return type ? onKey(type) : null
    }
    if (source.type === "gesturePreset") {
      const preset = gesturePresetsById.get(source.preset)
      if (!preset) return t("editor:gesturePreset.unknownAction")
      const unavailable = presetUnavailable(modules, preset, (id) => typeById.get(id))
      if (unavailable) return unavailable
      const plan = planPreset({ ...presetContext(control), preset })
      return plan.ok ? null : plan.reason
    }
    if (source.type === "target") {
      // A stateful key (the Work Session controller) needs gestures: it
      // goes on a gesture card in the Inspector.
      if (source.target.type === "stateful") return t("editor:library.gestureOnly")
      const type = typeOfTarget(source.target)
      return type ? onKey(type) : null
    }
    if (source.type === "control") {
      const moves = [
        ...bindingsFor(draft, pageId, source.control).map((b) => [b, control] as const),
        ...bindingsFor(draft, pageId, control).map((b) => [b, source.control] as const),
      ]
      for (const [binding, to] of moves) {
        const why = incompatibleFor(to, binding.target, binding.trigger)
        if (why) return why
      }
    }
    return null
  }
  /**
   * What is dragged, as the announcement names it: its name, or which
   * generic wording to use when it has none.
   */
  const draggedName = (dragged: unknown): { item: string } | "action" | "this" => {
    const source = dragged as DragSource | undefined
    if (source?.type === "actionType") {
      const name = source.preset?.name ?? typeById.get(source.actionType)?.name
      return name ? { item: name } : "action"
    }
    if (source?.type === "target") {
      return { item: targetLabel(source.target, actions, workflows, draft) }
    }
    if (source?.type === "control") return { item: controlLabel(source.control) }
    if (source?.type === "gesturePreset") {
      const preset = gesturePresetsById.get(source.preset)
      return { item: preset ? presetName(preset) : source.name }
    }
    return "this"
  }
  /** "… cannot go on <control>. <why>", for the announcement. */
  const cannotGo = (control: ControlId, dragged: unknown, reason: string) => {
    const name = draggedName(dragged)
    const values = { control: controlLabel(control), reason }
    if (name === "action") return t("editor:shell.drop.refusedAction", values)
    if (name === "this") return t("editor:shell.drop.refusedThis", values)
    return t("editor:shell.drop.refused", { ...values, item: name.item })
  }
  const refusal = (control: ControlId, dragged: unknown): string | null => {
    const why = dropRejection(control, dragged)
    return why ? cannotGo(control, dragged, why) : null
  }
  // The control that just refused a drop and the announcement, for a moment.
  const [rejected, setRejected] = useState<{ control: ControlId; message: string } | null>(null)
  const rejectedTimer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined)
  useEffect(
    () => () => {
      clearTimeout(rejectedTimer.current)
    },
    [],
  )
  const reject = (control: ControlId, dragged: unknown, why: string) => {
    const message = cannotGo(control, dragged, why)
    const name = draggedName(dragged)
    const values = { control: controlLabel(control) }
    toast.error(
      name === "action"
        ? t("editor:shell.drop.notPutAction", values)
        : name === "this"
          ? t("editor:shell.drop.notPutThis", values)
          : t("editor:shell.drop.notPut", { ...values, item: name.item }),
      { description: why },
    )
    setRejected({ control, message })
    clearTimeout(rejectedTimer.current)
    rejectedTimer.current = setTimeout(() => {
      setRejected(null)
    }, 2500)
  }
  const announcements: Announcements = {
    ...defaultAnnouncements,
    onDragOver(event) {
      const control = event.over ? parseControlKey(String(event.over.id)) : null
      const why = control ? refusal(control, event.active.data.current) : null
      return why ?? defaultAnnouncements.onDragOver(event)
    },
    onDragEnd(event) {
      const control = event.over ? parseControlKey(String(event.over.id)) : null
      const why = control ? refusal(control, event.active.data.current) : null
      return why
        ? t("editor:shell.drop.notPlaced", { reason: why })
        : defaultAnnouncements.onDragEnd(event)
    },
  }

  /**
   * The action a dropped type stands for: the profile's action that is
   * exactly a new one of the type, else a new action with the type's
   * default settings, saved to the profile at once (a key can only run a
   * saved action). What it is put on is part of the draft as usual. A type
   * whose required settings have no defaults is a new draft on every drop
   * (never shared with another key), with those settings left out.
   */
  const actionOfType = async (
    typeId: string,
    preset?: ActionPreset,
  ): Promise<BindingTarget | null> => {
    const type = preset
      ? typeById.get(typeId)
      : catalog.flatMap((g) => g.entries).find((e) => e.type.id === typeId)?.type
    if (!type) return null
    try {
      let action = preset ? existingPreset(actions, type, preset) : existingDefault(actions, type)
      if (!action) {
        const made = await api.createAction(
          profileId,
          preset ? newPresetAction(actions, type, preset) : newAction(actions, type),
        )
        action = made
        setCreated((current) => [...current, made])
        refresh()
        // A draft (required settings not filled in yet, e.g. the app of
        // "Open application"): saved and placed as it is, its first
        // missing setting focused in the Inspector.
        const incomplete = made.incomplete ?? missingParameters(type, made.parameters)
        if (incomplete.length > 0) savedActionTools.focusSetupOf(made.id)
      }
      return { type: "action", action: action.id }
    } catch (e) {
      toast.error(t("editor:shell.addFailed", { name: preset?.name ?? type.name }), {
        description: errorMessage(e),
      })
      return null
    }
  }

  /** Whether it was placed (not when the action could not be made). */
  const placeType = async (
    typeId: string,
    control: ControlId,
    preset?: ActionPreset,
  ): Promise<boolean> => {
    const target = await actionOfType(typeId, preset)
    // On the latest draft: edits made while the action was being created stay.
    if (target) commands.dropLater({ type: "target", target }, control)
    return target !== null
  }

  /** What planning a gesture preset for `control` reads of the editor. */
  const presetContext = (control: ControlId) => ({
    model,
    layout: draft,
    pageId,
    control,
    typeOf: (id: string) => typeById.get(id),
  })

  /**
   * The actions `assignments` of `preset` stand for, in order: the
   * profile's that are exactly them, else new ones saved to the profile
   * (a key can only run a saved action). `null`, with the reason shown,
   * when one cannot be made: then nothing is put anywhere.
   */
  const presetTargets = async (
    preset: GesturePreset,
    assignments: GestureAssignment[],
    control: ControlId,
  ): Promise<BindingTarget[] | null> => {
    const targets: BindingTarget[] = []
    let known = actions
    let made = false
    try {
      for (const assignment of assignments) {
        const type = typeById.get(assignment.action)
        if (!type) throw new Error(t("editor:gesturePreset.unknownAction"))
        const found = presetAction(known, preset, assignment, type)
        let action: ActionInstance
        if ("existing" in found) {
          action = found.existing
        } else {
          action = await api.createAction(profileId, found.input)
          const fresh = action
          known = [...known, fresh]
          made = true
          setCreated((current) => [...current, fresh])
        }
        targets.push({ type: "action", action: action.id })
      }
      return targets
    } catch (e) {
      toast.error(
        t("editor:gesturePreset.failed", {
          name: presetName(preset),
          control: controlLabel(control),
        }),
        { description: errorMessage(e) },
      )
      return null
    } finally {
      if (made) refresh()
    }
  }

  /**
   * Puts a gesture preset on `control`: every gesture the control takes,
   * as one change of the draft (one undo step), or nothing. Its look is
   * kept; only the gestures the preset declares change.
   */
  const placeGesturePreset = async (id: string, control: ControlId): Promise<boolean> => {
    const preset = gesturePresetsById.get(id)
    if (!preset) return false
    const plan = planPreset({ ...presetContext(control), preset })
    if (!plan.ok) {
      reject(control, { type: "gesturePreset", preset: id, name: presetName(preset) }, plan.reason)
      return false
    }
    const targets = await presetTargets(
      preset,
      plan.items.map((item) => item.assignment),
      control,
    )
    if (!targets) return false
    // Applied to the latest draft: edits made while the actions were being
    // created stay. The preset is planned again there and applied only if
    // the control still takes the same gestures; otherwise nothing changes.
    const planned = plan.items.map((item) => `${item.assignment.gesture}:${item.trigger.type}`)
    commands.update((latest) => {
      const again = planPreset({ ...presetContext(control), layout: latest, preset })
      if (!again.ok) return latest
      const same =
        again.items.length === planned.length &&
        again.items.every(
          (item, index) => `${item.assignment.gesture}:${item.trigger.type}` === planned[index],
        )
      return same
        ? applyPreset(latest, pageId, control, again, targets, presetName(preset))
        : latest
    })
    commands.select(control, "only")
    if (plan.skipped.length > 0) {
      toast.warning(
        t("editor:gesturePreset.applied", {
          name: presetName(preset),
          control: controlLabel(control),
        }),
        {
          description: t("editor:gesturePreset.skipped", {
            control: controlLabel(control),
            gestures: gestureList(plan.skipped.map((s) => s.gesture)),
          }),
        },
      )
    }
    return true
  }

  /**
   * A new, empty Multi Action: a step workflow saved to the profile at
   * once (a key can only run a saved workflow), whose steps then open.
   */
  const multiAction = async (): Promise<BindingTarget | null> => {
    try {
      const fresh = newMultiAction(workflows)
      const saved = await api.saveWorkflow(profileId, fresh)
      const workflow: Workflow = { ...fresh, id: saved.id }
      setCreatedWorkflows((current) => [...current, workflow])
      refresh()
      setStepsOf(workflow.id)
      return { type: "workflow", workflow: workflow.id }
    } catch (e) {
      toast.error(t("editor:shell.multiActionFailed"), { description: errorMessage(e) })
      return null
    }
  }

  /**
   * The saved bindings of `control` whose action does not work where it is
   * (a key's press or display, a gesture), each with what it can become.
   * They stay as saved until the user picks a change and confirms it.
   */
  const contextNotRun = (control: ControlId) =>
    (findPage(draft, pageId)?.bindings ?? [])
      .filter((binding) => sameControl(binding.control, control))
      .flatMap((binding) => {
        const type = typeOfTarget(binding.target)
        const reason = type ? bindingAccepts(type, binding.trigger) : true
        if (reason === true) return []
        const target = binding.target
        const action =
          target.type === "action" ? actions.find((a) => a.id === target.action) : undefined
        const offers = bindingMigrations(reason, workflowsActive)
        // The binding's own settings go with the action into the step or node.
        const overrides = target.type === "action" ? target.overrides : undefined
        const repoint = async (
          workflow: Workflow,
          done: "editor:migrate.wrapped" | "editor:migrate.moved",
        ) => {
          if (!action) return
          try {
            const saved = await api.saveWorkflow(profileId, workflow)
            const created: Workflow = { ...workflow, id: saved.id }
            setCreatedWorkflows((current) => [...current, created])
            refresh()
            // Applied to the latest draft: edits made while the workflow
            // was being saved stay. The binding is repointed only if it
            // still runs that action.
            commands.update((latest) => {
              const current = findPage(latest, pageId)?.bindings.find(
                (b) =>
                  sameControl(b.control, binding.control) &&
                  sameTrigger(b.trigger, binding.trigger),
              )
              if (current?.target.type !== "action" || current.target.action !== action.id) {
                return latest
              }
              return setBinding(latest, pageId, {
                ...current,
                target: { type: "workflow", workflow: created.id },
              })
            })
            toast.success(t(done, { name: action.name }))
          } catch (e) {
            toast.error(t("editor:migrate.failed", { name: action.name }), {
              description: errorMessage(e),
            })
          }
        }
        return [
          {
            trigger: binding.trigger,
            reason: `${contextReason(reason)} ${t("editor:context.kept")}`,
            migrate: action
              ? {
                  name: action.name,
                  wrap: offers.wrap
                    ? () =>
                        repoint(
                          wrappedInMultiAction(workflows, action, overrides),
                          "editor:migrate.wrapped",
                        )
                    : undefined,
                  move: offers.move
                    ? () =>
                        repoint(
                          movedToWorkflow(workflows, action, overrides),
                          "editor:migrate.moved",
                        )
                    : undefined,
                }
              : undefined,
          },
        ]
      })

  const placeMultiAction = async (control: ControlId): Promise<boolean> => {
    const target = await multiAction()
    if (target) commands.drop({ type: "target", target }, control)
    return target !== null
  }

  /**
   * What a gesture's slot takes from the library: an action, a workflow
   * or a page as it is, an action type as its action. Keys and "New
   * folder" belong on keys.
   */
  const resolveSlotDrop = async (
    dragged: unknown,
    gesture: Gesture | "release",
  ): Promise<BindingTarget | null> => {
    const source = dragged as DragSource | undefined
    if (source?.type === "gesturePreset") return presetGestureTarget(source.preset, gesture)
    if (source?.type === "actionType") return actionOfType(source.actionType, source.preset)
    if (source?.type === "newMultiAction") return multiAction()
    if (source?.type === "target") {
      const opensItself = source.target.type === "openPage" && source.target.page === pageId
      if (!opensItself) return source.target
    }
    toast.error(t("editor:shell.gestureDrop.title"), {
      description: t("editor:shell.gestureDrop.description"),
    })
    return null
  }

  /**
   * What a gesture preset dropped on one gesture's card assigns: that
   * gesture's action only, created or reused; refused when the preset has
   * nothing for the gesture. The card then assigns it as any action.
   */
  const presetGestureTarget = async (
    id: string,
    gesture: Gesture | "release",
  ): Promise<BindingTarget | null> => {
    const preset = gesturePresetsById.get(id)
    const control = selection.focus
    if (!preset || !control) return null
    const assignment = preset.gestures.find((a) => a.gesture === gesture)
    const why = !assignment
      ? t("editor:gesturePreset.noGestureDetail")
      : presetUnavailable(modules, { ...preset, gestures: [assignment] }, (type) =>
          typeById.get(type),
        )
    if (!assignment || why) {
      toast.error(
        t("editor:gesturePreset.noGesture", {
          name: presetName(preset),
          gesture: presetGestureLabel(gesture).toLowerCase(),
        }),
        { description: why ?? undefined },
      )
      return null
    }
    const targets = await presetTargets(preset, [assignment], control)
    return targets?.[0] ?? null
  }

  useEffect(() => {
    onDirtyChange(unsaved)
  }, [unsaved, onDirtyChange])

  useEditorShortcuts({
    undo: commands.undo,
    redo: commands.redo,
    copy: commands.copy,
    cut: commands.cut,
    paste: commands.paste,
    duplicate: commands.duplicate,
    save: () => {
      if (unsaved) void saveAll()
    },
  })

  const pageBindings = useMemo(() => findPage(draft, pageId)?.bindings ?? [], [draft, pageId])
  // Back to previous layout keys while the device shows this layout of
  // this (active) profile with nothing to go back to: unavailable, as there.
  const noWayBack = useMemo(
    () =>
      new Map(
        [
          ...backUnavailable(
            pageBindings,
            actions,
            profiles.activeProfileId === profileId ? device : null,
            draft.id,
          ),
        ].map((key) => [key, t("editor:shell.noPreviousLayout")]),
      ),
    [pageBindings, actions, profiles.activeProfileId, profileId, device, draft.id, t],
  )
  const icons = useMemo(() => {
    const map = new Map<string, string | null | undefined>()
    for (const binding of pageBindings) {
      if (binding.target.type === "action") {
        const id = binding.target.action
        const key = controlKey(binding.control)
        if (!map.has(key) || binding.trigger.type === "press" || binding.trigger.type === "click") {
          map.set(key, actions.find((a) => a.id === id)?.icon)
        }
      }
    }
    return map
  }, [pageBindings, actions])
  // The drawn faces' icons, for the key header's preview as for the Canvas.
  keyLook.symbols = icons
  // Titles with placeholders or references ({project.key}, {{ … }}) show
  // what the agent resolves for them (lib/display-templates.ts), as on the
  // device; the editor never resolves them itself. `{page.…}` is the
  // layout's and is expanded first.
  const pageTitles = useMemo(() => {
    const position = pagePosition(draft, pageId)
    const pageName = findPage(draft, pageId)?.name ?? "-"
    const expand = (text: string) =>
      text
        .replaceAll("{page.number}", String(position.number))
        .replaceAll("{page.count}", String(position.count))
        .replaceAll("{page.name}", pageName)
    const map = new Map<string, string>()
    for (const control of orderedControls(model)) {
      for (const b of bindingsFor(draft, pageId, control)) {
        const label = b.label ?? targetLabel(b.target, actions, workflows, draft)
        map.set(label, expand(label))
      }
    }
    return map
  }, [model, draft, pageId, actions, workflows])
  const resolvedTitles = useResolvedTitles(profileId, pageTitles, view.activeProjectId, displayTick)
  const summaries = useMemo(() => {
    const render = (text: string) => {
      const expanded = pageTitles.get(text) ?? text
      return resolvedTitles.get(expanded) ?? expanded
    }
    const map = new Map<string, string>()
    for (const control of orderedControls(model)) {
      const labels = bindingsFor(draft, pageId, control).map((b) =>
        t("editor:canvas.summaryEntry", {
          trigger: triggerLabel(b.trigger),
          label: render(b.label ?? targetLabel(b.target, actions, workflows, draft)),
        }),
      )
      if (labels.length > 0) map.set(controlKey(control), labels.join(" · "))
    }
    return map
    // `t` changes with the language, as do the labels of the triggers.
  }, [model, draft, pageId, actions, workflows, pageTitles, resolvedTitles, t])

  const sensors = useSensors(
    useSensor(PointerSensor, { activationConstraint: { distance: 4 } }),
    useSensor(KeyboardSensor),
  )
  // What is being dragged, for the drag preview.
  const [dragging, setDragging] = useState<DragSource | null>(null)
  const onDragStart = (event: DragStartEvent) => {
    setDragging((event.active.data.current as DragSource | undefined) ?? null)
  }
  /** A drop on a control: whether something was put there (`false` when refused or failed). */
  const dropOnControl = async (event: DragEndEvent): Promise<boolean> => {
    const source = event.active.data.current as DragSource | undefined
    const target = event.over ? parseControlKey(String(event.over.id)) : null
    if (!source || !target) return false
    const why = dropRejection(target, source)
    if (why) {
      reject(target, source, why)
      return false
    }
    if (source.type === "actionType") return placeType(source.actionType, target, source.preset)
    if (source.type === "gesturePreset") return placeGesturePreset(source.preset, target)
    if (source.type === "newMultiAction") return placeMultiAction(target)
    // A folder goes only where one can be made (else the drop says why).
    const placed =
      source.type !== "newFolder" || createFolder(model, draft, pageId, target, "") !== null
    commands.drop(source, target)
    return placed
  }
  const onDragEnd = (event: DragEndEvent) => {
    setDragging(null)
    void dropOnControl(event)
  }

  // Without dragging: Enter on a library entry puts it on the gesture whose
  // "Add action" opened the library (while its control stays selected),
  // else on the selected control, as a drop there would (keyboard-place.ts).
  // While the gesture action editor replaces the device, only a gesture
  // can be chosen: only its cards take drops there.
  const [chosenSlot, setChosenSlot] = useState<{
    slot: string
    name: string
    control: string
  } | null>(null)
  // What the live region says about the last placement; `count` makes the
  // same words be said again.
  const [placedNote, setPlacedNote] = useState({ text: "", count: 0 })
  const announcePlacement = (text: string) => {
    setPlacedNote((note) => ({ text, count: note.count + 1 }))
  }
  const placementListeners = useRef(new Set<PlacementListener>())
  const placementControl = selected.length === 1 ? (selected[0] ?? null) : null
  const placementSlot =
    chosenSlot && placementControl && chosenSlot.control === controlKey(placementControl)
      ? chosenSlot
      : null
  const placementTarget = placementControl
    ? placementSlot
      ? t("editor:library.keyboard.gestureTarget", {
          gesture: placementSlot.name,
          control: controlLabel(placementControl),
        })
      : actionEdit.edit
        ? null
        : controlLabel(placementControl)
    : null
  // Why Enter assigns nothing now.
  const placementBlocked =
    selected.length > 1 ? "many" : placementControl && actionEdit.edit ? "editing" : "none"
  const subscribePlacements = useCallback((listener: PlacementListener) => {
    placementListeners.current.add(listener)
    return () => {
      placementListeners.current.delete(listener)
    }
  }, [])
  const placeNow = async (source: DragSource, id: string, name: string) => {
    if (!placementControl || !placementTarget) {
      announcePlacement(
        placementBlocked === "many"
          ? t("editor:library.keyboard.noTargetMany")
          : placementBlocked === "editing"
            ? t("editor:library.keyboard.noTargetEditing")
            : t("editor:library.keyboard.noTarget"),
      )
      return
    }
    const target = placementTarget
    const event = placementEvent(source, id, placementSlot?.slot ?? controlKey(placementControl))
    setChosenSlot(null)
    announcePlacement("")
    // As dnd-kit delivers a drop: to the controls and to every slot listening.
    const outcomes = await Promise.all([
      dropOnControl(event),
      ...[...placementListeners.current].map((listener) => listener(event)),
    ])
    // Only once it is there: a refusal, a cancelled question or a failure says so itself.
    if (outcomes.some(Boolean)) {
      announcePlacement(t("editor:library.keyboard.placed", { name, target }))
    }
  }
  // The latest of what Enter does, for the memoised context value.
  const placeRef = useRef(placeNow)
  const chooseRef = useRef<(slot: string, name: string) => void>(() => undefined)
  useLayoutEffect(() => {
    placeRef.current = placeNow
    chooseRef.current = (slot, name) => {
      if (placementControl) setChosenSlot({ slot, name, control: controlKey(placementControl) })
    }
  })
  const placementHintId = useId()
  const placement = useMemo<KeyboardPlacement>(
    () => ({
      target: placementTarget,
      hintId: placementHintId,
      place: (source, id, name) => {
        void placeRef.current(source, id, name)
      },
      chooseSlot: (slot, name) => {
        chooseRef.current(slot, name)
      },
      subscribe: subscribePlacements,
    }),
    [placementTarget, placementHintId, subscribePlacements],
  )
  const placementHint = placementTarget
    ? t("editor:library.keyboard.hint", { target: placementTarget })
    : placementBlocked === "many"
      ? t("editor:library.keyboard.hintMany")
      : placementBlocked === "editing"
        ? t("editor:library.keyboard.hintEditing")
        : t("editor:library.keyboard.hintNoTarget")

  const onControlKeyDown = (event: KeyboardEvent<HTMLButtonElement>, control: ControlId) => {
    const mod = IS_MAC ? event.metaKey : event.ctrlKey
    // A label selected on the key: the arrows nudge it (Shift: by 5 units)
    // instead of moving the key selection, and Escape lets go of it, so
    // the arrows move between the keys again.
    if (canvasLabel && outlinedKey === controlKey(control)) {
      if (event.key === "Escape") {
        event.preventDefault()
        event.stopPropagation()
        selectLabel(outlinedKey, null)
        return
      }
      if (
        !event.metaKey &&
        !event.ctrlKey &&
        !event.altKey &&
        nudge(event, outlinedExpected.boxes, canvasLabel, (id, position) => {
          moveCanvasLabel(id, position)
          outlinedExpected.moved(id, position)
        })
      )
        return
    }
    if (event.key === "Delete" || event.key === "Backspace") {
      event.preventDefault()
      if (selected.length > 0) commands.clear()
    } else if (mod && event.key.toLowerCase() === "a") {
      event.preventDefault()
      commands.selectAll(controls)
    } else if (event.key === "Enter" && event.shiftKey) {
      // The keyboard's double-click: editor navigation only.
      event.preventDefault()
      navigate(control)
    }
  }

  // Escape anywhere in the editor (escape.ts): after overlays, drags and
  // text fields have had it, it clears the selection.
  const editorRoot = useRef<HTMLDivElement>(null)
  const onEscape = (event: {
    key: string
    defaultPrevented: boolean
    target: EventTarget | null
  }) => {
    const effect = escapeEffect(event, dragging !== null)
    if (effect === "leaveField" && event.target instanceof HTMLElement) event.target.blur()
    // The gesture action editor goes back to the device preview first.
    else if (effect === "deselect" && actionEdit.edit) void actionEdit.close()
    else if (effect === "deselect" && selected.length > 0) commands.clearSelection()
  }
  const onPageEscape = useEffectEvent((event: globalThis.KeyboardEvent) => {
    onEscape(event)
  })
  // With the focus nowhere (on the page itself) while the editor is shown.
  useEffect(() => {
    const listener = (event: globalThis.KeyboardEvent) => {
      const root = editorRoot.current
      const nowhere = event.target === document.body || event.target === document.documentElement
      // Not while another view of the window (the settings) hides the editor.
      if (!nowhere || !root?.isConnected || root.closest("[hidden], [inert]")) return
      onPageEscape(event)
    }
    document.addEventListener("keydown", listener)
    return () => {
      document.removeEventListener("keydown", listener)
    }
  }, [])

  // The device shows and runs the draft while the editor is open, and the
  // editor follows where the device goes (use-live-preview.ts).
  const live = useLivePreview({
    agent,
    device: device ?? null,
    profileId,
    layoutId: draft.id,
    pageId,
    trail,
    draft,
    onDevice: (shown) => {
      const counting = shown.inScope && shown.connected ? shown.folderCountdown : undefined
      const shownPage = shown.stack.at(-1)
      setDeviceCountdown(counting && shownPage ? { page: shownPage, countdown: counting } : null)
      if (shown.profile !== profileId || !shown.layout) return
      // Values typed in the gesture action editor keep the editor where it is.
      if (actionEdit.dirty) return
      const page = shown.stack.at(-1)
      const through = shown.stack.slice(0, -1)
      if (shown.layout === draft.id) {
        const moved = page !== pageId || through.join("/") !== trail.join("/")
        if (page && moved && findPage(draft, page)) commands.openAt(page, through)
        return
      }
      // Another layout of the profile: followed unless something is
      // unsaved (the notice above the device offers to open it).
      const other = switchableLayouts(view.profile.layouts, model.id).find(
        (l) => l.id === shown.layout,
      )
      if (!shell || dirty || !other) return
      shell.rememberPlace(`${profileId}:${other.id}`, {
        pageId: page && findPage(other, page) ? page : other.homePage,
        trail: through.filter((id) => findPage(other, id)),
        selection: { controls: [], anchor: null, focus: null },
      })
      shell.selectLayout(other.id)
    },
  })

  // Without a live preview the agent reports no countdown: the plain Back.
  if (live.status !== "live" && deviceCountdown !== null) setDeviceCountdown(null)

  /** Saves `layout`; `null` when saved, else the messages of the failure. */
  const persist = async (layout: DeviceLayout): Promise<string[] | null> => {
    setErrors([])
    // The device has the draft that is saved: nothing to draw afterwards.
    live.flush()
    try {
      const saved = await api.saveLayout(profileId, layout)
      toastSaved(
        profiles.activeProfileId === profileId && appliedByAgent(saved.agentReload)
          ? t("editor:shell.saved.sent")
          : t("editor:shell.saved.saved"),
        saved.agentReload,
      )
      const kept = saved.incompatible ?? []
      if (kept.length > 0) {
        toast.warning(t("editor:shell.saved.keptNotRun", { count: kept.length }), {
          description: t("editor:shell.saved.keptNotRunDetail", {
            list: kept.map(readableTriggers).join("; "),
          }),
        })
      }
      onSaved()
      refresh()
      return null
    } catch (e) {
      const messages = errorMessage(e).split("\n")
      setErrors(messages)
      return messages
    }
  }
  const save = async (): Promise<boolean> => (await persist(draft)) === null

  /**
   * Save in the gesture action editor: its values on its gesture (only
   * there, and only while the gesture still runs what was edited), saved
   * with the layout. On a failure nothing changes: the values stay in the
   * editor with the reason, the draft stays as it was.
   */
  const saveActionEdit = async (): Promise<boolean> => {
    const edit = actionEdit.edit
    if (!edit || actionEdit.saving) return false
    // An invalid timing typed is never saved as another value (the bar's
    // Save and ⌘S come here too): it says why and keeps everything.
    const invalid = timingProblem(edit)
    if (invalid) {
      actionEdit.setError([invalid])
      return false
    }
    const applied = applyEdit(draft, edit)
    if ("error" in applied) {
      actionEdit.setError([
        applied.error === "missing"
          ? t("editor:gesture.actionEditor.missing")
          : t("editor:gesture.actionEditor.changed"),
      ])
      return false
    }
    const { pageId: page, control } = edit.context
    if (brokenFolderControl(applied.layout, page, control)) {
      actionEdit.setError([t("editor:folderControl.needsFreeKey")])
      return false
    }
    actionEdit.setError(null)
    actionEdit.setSaving(true)
    const failure = await persist(pressFolderControl(applied.layout, page, control))
    actionEdit.setSaving(false)
    if (failure) {
      actionEdit.setError(failure)
      return false
    }
    // The draft as it is now, with the values that were saved.
    commands.update((latest) => {
      const next = applyEdit(latest, edit)
      return "error" in next ? latest : pressFolderControl(next.layout, page, control)
    })
    actionEdit.saved()
    return true
  }
  /**
   * The editing bar's Save (and ⌘S): with the gesture action editor's
   * values, if any can still go to their gesture; otherwise the layout
   * alone, the values staying in the editor.
   */
  const saveAll = async () => {
    if (!actionEdit.dirty) return save()
    if (actionEdit.stale === null) return saveActionEdit()
    const saved = await save()
    // Saving told the shell all is saved; the editor's values are not.
    if (saved) onDirtyChange(true)
    return saved
  }

  // The double-click of the preview: editor navigation only, resolved from
  // data (preview-navigation.ts); it never runs or simulates anything.
  const dialogs = useContext(DialogsContext)
  const layoutsOfModel = switchableLayouts(view.profile.layouts, model.id)
  const moveOf = (control: ControlId): EditorMove | null =>
    isSystemBack(model, draft, pageId, control)
      ? { type: "back" }
      : controlMove(
          draft,
          pageId,
          control,
          actions,
          (id) => typeById.get(id),
          navigation.get(controlKey(control)),
        )
  /** Shows another layout of the profile, asking first over unsaved changes. */
  const showLayout = async (to: string, page: string | null, back: boolean) => {
    const target = layoutsOfModel.find((l) => l.id === to)
    if (!shell || !target) return
    if (to === draft.id) {
      if (page && findPage(draft, page)) commands.openPage(page)
      return
    }
    if (unsaved) {
      const discard = dialogs
        ? await dialogs.destructive({
            title: t("editor:editing.discard.title"),
            description: t("editor:editing.discard.description"),
            confirmLabel: t("editor:editing.discard.confirm"),
          })
        : shell.guard()
      if (!discard) return
      shell.setDirty(false)
    }
    // The other layout opens at its page (else its home page), with no
    // folder trail; zoom and pan are the model's, so they stay.
    const shown = page && findPage(target, page) ? page : target.homePage
    shell.rememberPlace(`${profileId}:${to}`, {
      pageId: shown,
      trail: [],
      selection: { controls: [], anchor: null, focus: null },
    })
    if (back) popLayoutHistory(profileId, model.id)
    else pushLayoutHistory(profileId, model.id, draft.id)
    shell.selectLayout(to)
  }
  const navigate = (control: ControlId) => {
    const move = moveOf(control)
    if (!move) return
    switch (move.type) {
      case "enter":
        commands.enter(move.page)
        return
      case "back":
        if (canGoBack(draft, pageId, editing.trail)) commands.back()
        return
      case "page": {
        const to = adjacentPage(draft, pageId, move.direction, move.wrapAround)
        if (to) commands.openPage(to)
        return
      }
      case "layout":
        void showLayout(move.layout, move.page, false)
        return
      case "layoutBack": {
        const previous = peekLayoutHistory(profileId, model.id)
        if (previous) void showLayout(previous, null, true)
        return
      }
    }
  }

  const simulation = useDeviceSimulation(
    {
      profileId,
      layoutId: draft.id,
      pageId,
      device: device ?? null,
      agent,
      activeProfileId: profiles.activeProfileId,
    },
    dirty,
    save,
    // The device runs the draft: a test runs what is on screen.
    live.live,
  )
  /** "Remove assignment": asks first, as it removes bindings (undo still works). */
  const removeAssignments = async () => {
    if (selected.length === 0) return
    if (dialogs) {
      const subject =
        selected.length === 1 && selected[0]
          ? controlLabel(selected[0])
          : t("editor:controlMenu.controls", { count: selected.length })
      const ok = await dialogs.destructive({
        title: t("editor:preview.remove.title", { subject }),
        description: t("editor:preview.remove.description"),
        confirmLabel: t("editor:controlMenu.clear"),
      })
      if (!ok) return
    }
    commands.clear()
  }
  const focusInspector = () => {
    const inspector = document.querySelector<HTMLElement>(
      "[data-slot=device-editor] [data-slot=inspector]",
    )
    const field = inspector?.querySelector<HTMLElement>(
      "input:not([disabled]), textarea:not([disabled]), button:not([disabled]), [role=combobox]",
    )
    ;(field ?? inspector)?.focus()
  }

  const folder = selection.focus ? folderOf(draft, pageId, selection.focus) : undefined
  // The folder's protected system Back on the canvas, with what it is.
  const systemBack = systemBackControl(model, draft, pageId)
  const systemControls = useMemo(
    () =>
      systemBack
        ? new Map([[controlKey(systemBack), t("editor:systemBack.canvasDescription")]])
        : undefined,
    // `t` changes with the language.
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [systemBack?.kind, systemBack?.index, t],
  )
  /** The bindings of `control` kept but not run, with why and what they can become. */
  const notRunOf = (control: ControlId) => [
    // What the agent reports it does not run.
    ...(incompatible.get(controlKey(control)) ?? []).map((found) => ({
      trigger: found.trigger,
      reason: describeIncompatibility(found.reason, model, controlCapabilities(model, control)),
      migrate: undefined,
    })),
    // Saved uses whose action does not work there (its contexts).
    ...contextNotRun(control),
  ]
  /** Why the gesture open in the action editor is kept but not run, if it is. */
  const editedNotRun = (control: ControlId, binding: ControlBinding) => {
    const found = notRunOf(control).find((n) => n.trigger.type === binding.trigger.type)
    return { notRun: found?.reason, migrate: found?.migrate }
  }
  const isFolderPage = pageId !== draft.homePage
  const hasControls = controls.length > 0
  const editedBinding = actionEdit.edit ? bindingOf(draft, actionEdit.edit.context) : undefined
  // A draft action just put on a gesture of the shown key (its required
  // settings not filled in yet): its editor opens, its first missing
  // setting focused, as it was in the gesture's card. Once per draft.
  const pendingSetup = savedActionTools.pendingSetup
  if (pendingSetup !== null && pendingSetup !== autoOpened && selection.focus) {
    const focus = selection.focus
    const gesture = GESTURES.find((g) => {
      const target = gestureBinding(draft, pageId, focus, g)?.target
      return target?.type === "action" && target.action === pendingSetup
    })
    if (gesture) {
      setAutoOpened(pendingSetup)
      actionEdit.openUnasked(focus, gesture)
    }
  }

  return (
    <DndContext
      sensors={sensors}
      onDragStart={onDragStart}
      onDragEnd={onDragEnd}
      onDragCancel={() => {
        setDragging(null)
      }}
      accessibility={{ announcements }}
    >
      <KeyboardPlacementContext value={placement}>
        {/*
        One drag and drop context for the whole editor: the library (right)
        drops onto the device (centre) and onto the gestures of the
        inspector (below the device).
      */}
        <div
          ref={editorRoot}
          data-slot="device-editor"
          className="relative flex min-h-0 flex-1 max-[859px]:flex-col"
          onKeyDown={onEscape}
        >
          {/*
          The workspace: one dark surface (`dark workspace-scope`, see
          index.css) in either app theme, in three parts that never move
          each other: the editing bar, the device canvas (a fixed share of
          the height, zoomed and panned, never scrolling: device-viewport.tsx)
          with its page navigation, and below it the inspector, the only
          part that scrolls.
          A scroll container must also be the containing block of its
          content (`relative`): otherwise absolutely positioned descendants,
          such as the visually hidden file input of the icon controls, are not
          clipped there and stretch the next container up instead, which then
          scrolls past the editor into blank space.
        */}
          <div
            data-slot="device-editor-main"
            className="dark workspace-scope relative flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden bg-workspace text-workspace-foreground"
          >
            <div
              role="toolbar"
              aria-label={t("editor:bar.label")}
              data-slot="editing-bar"
              // The live preview's state, for tools (dev/layout-probe.ts): the
              // bar shows only when the device does not show the draft.
              data-live-status={live.status}
              className="z-10 box-content flex h-(--toolbar-height) shrink-0 items-center gap-1 border-b bg-workspace px-3"
            >
              <p
                className="min-w-0 flex-1 truncate text-xs text-muted-foreground"
                data-slot="editing-state"
              >
                {unsaved ? (
                  <span className="inline-flex items-center gap-1.5 font-medium text-foreground">
                    <span aria-hidden className="size-1.5 rounded-full bg-warning" />
                    {t("editor:bar.unsaved")}
                  </span>
                ) : (
                  t("editor:bar.allSaved")
                )}
                <LiveBadge status={live.status} problem={live.problem} />
              </p>
              <Button
                variant="ghost"
                size="icon-sm"
                aria-label={t("editor:bar.undo")}
                title={t("navigation:toolbar.withShortcut", {
                  label: t("editor:bar.undo"),
                  shortcut: shortcutLabel("Z"),
                })}
                disabled={!editing.canUndo}
                onClick={commands.undo}
              >
                <Undo2 />
              </Button>
              <Button
                variant="ghost"
                size="icon-sm"
                aria-label={t("editor:bar.redo")}
                title={t("navigation:toolbar.withShortcut", {
                  label: t("editor:bar.redo"),
                  shortcut: shortcutLabel("Z", true),
                })}
                disabled={!editing.canRedo}
                onClick={commands.redo}
              >
                <Redo2 />
              </Button>
              <Button
                variant="ghost"
                size="sm"
                disabled={!unsaved}
                onClick={() => {
                  // Every unsaved change, the gesture action editor's too.
                  commands.revert()
                  actionEdit.cancel()
                  setErrors([])
                }}
              >
                <RotateCcw /> {t("editor:bar.revert")}
              </Button>
              <Button
                size="sm"
                disabled={!unsaved || actionEdit.saving}
                title={t("navigation:toolbar.withShortcut", {
                  label: t("editor:bar.save"),
                  shortcut: shortcutLabel("S"),
                })}
                onClick={() => void saveAll()}
              >
                <Save /> {t("editor:bar.save")}
              </Button>
            </div>
            <p
              className="sr-only"
              role="status"
              aria-live="assertive"
              data-slot="drop-announcement"
            >
              <span key={placedNote.count}>{rejected?.message ?? placedNote.text}</span>
            </p>
            <span id={placementHintId} className="sr-only" data-slot="library-keyboard-hint">
              {placementHint}
            </span>
            {actionEdit.edit ? (
              // The gesture action editor, in the device preview's place.
              <GestureActionEditor
                edit={actionEdit.edit}
                binding={editedBinding}
                stale={actionEdit.stale}
                dirty={actionEdit.dirty}
                saving={actionEdit.saving}
                error={actionEdit.error}
                draft={draft}
                profile={profile}
                types={gestureContext.types}
                titleInHeader={
                  editedBinding !== undefined &&
                  stylable(actionEdit.edit.context.control) &&
                  shownBinding(
                    draft,
                    actionEdit.edit.context.pageId,
                    actionEdit.edit.context.control,
                  )?.trigger.type === editedBinding.trigger.type
                }
                labelPlaceholder={
                  editedBinding
                    ? switchLayoutTitle(editedBinding, actions, layoutsOfModel)
                    : undefined
                }
                actionSettings={
                  editedBinding?.target.type === "action"
                    ? savedActionTools.settingsFor(editedBinding.target.action)
                    : undefined
                }
                timingDefaults={gestureContext.defaults}
                notes={
                  editedBinding ? (
                    <GestureNotes
                      binding={editedBinding}
                      groups={[...groups, ...gestureOnlyGroups()]}
                      encode={encodeTarget}
                      {...editedNotRun(actionEdit.edit.context.control, editedBinding)}
                      displayOnly={isDisplayOnlyBinding(
                        editedBinding,
                        profile,
                        gestureContext.types,
                      )}
                      details={{ draft, profile, types: gestureContext.types }}
                    />
                  ) : undefined
                }
                onEditWorkflow={setStepsOf}
                onChange={actionEdit.setValues}
                onSave={() => void saveActionEdit()}
                onCancel={actionEdit.cancel}
                onBack={() => void actionEdit.close()}
              />
            ) : hasControls ? (
              <DeviceViewport
                model={model}
                onKeySizeSettled={setUnit}
                status={<LiveValuesNote status={liveStates.status} live={liveStates.live} />}
                footer={
                  <PageNavigationDock
                    draft={draft}
                    pageId={pageId}
                    trail={editing.trail}
                    onOpen={commands.openPage}
                    onNavigate={commands.openAt}
                    onAdd={(name) => {
                      commands.addPage(name)
                    }}
                    onRename={(name) => {
                      commands.renamePage(name, pageId)
                    }}
                    navigator={(close) => (
                      <PageNavigator
                        profileId={profileId}
                        draft={draft}
                        dirty={dirty}
                        pageId={pageId}
                        newPageName={() => newPageName(draft)}
                        onClose={close}
                        commands={{
                          open: commands.openPage,
                          rename: (page, name) => {
                            commands.renamePage(name, page)
                          },
                          remove: commands.deletePage,
                          addIn: (folder, name) => {
                            commands.addPage(name, folder)
                          },
                          setAutoReturn: (page, on) => {
                            commands.setAutoReturn(on, page)
                          },
                          stored: (layout, page) => {
                            if (layout) commands.reset(layout, page)
                            onSaved()
                            refresh()
                          },
                        }}
                      />
                    )}
                  />
                }
                renderCanvas={(keySize, visible) => (
                  <DeviceCanvas
                    model={model}
                    keySize={keySize}
                    visible={visible}
                    images={images}
                    animations={animations}
                    faces={faces}
                    unavailable={noWayBack}
                    needsSetup={needsSetup}
                    system={systemControls}
                    icons={icons}
                    captions={summaries}
                    summaries={summaries}
                    selection={selection.controls}
                    focused={selection.focus}
                    onSelect={(control, mode) => {
                      // A key chosen (not one of its labels): its labels let go
                      // of the selection, and the arrows move between keys.
                      if (labelSelection?.id) selectLabel(labelSelection.key, null)
                      commands.select(control, mode)
                    }}
                    onOpen={navigate}
                    onControlKeyDown={onControlKeyDown}
                    droppable
                    draggable
                    dropRejection={dropRejection}
                    rejected={rejected?.control ?? null}
                    overlays={canvasOverlays}
                    wrapControl={(control, element) => {
                      const protectedBack = isSystemBack(model, draft, pageId, control)
                      return (
                        <ControlMenu
                          label={controlLabel(control)}
                          groups={groupsFor(control)}
                          state={{
                            count: selected.length,
                            hasBindings: editable.some((c) => bound.has(controlKey(c))),
                            canPaste: editing.clipboard !== null,
                            folderName: (() => {
                              const id = folderOf(draft, pageId, control)
                              return id ? findPage(draft, id)?.name : undefined
                            })(),
                            canCreateFolder: isFree(draft, pageId, control) && !protectedBack,
                            systemBack: protectedBack,
                            folderControl: isFolderControl(draft, pageId, control),
                            goesBack:
                              moveOf(control)?.type === "back" &&
                              canGoBack(draft, pageId, editing.trail),
                            testUnavailable:
                              !protectedBack &&
                              !bound.has(controlKey(control)) &&
                              !navigation.get(controlKey(control))?.automatic
                                ? t("editor:preview.why.noAction")
                                : selected.length > 1
                                  ? t("editor:preview.why.oneControl")
                                  : simulation.unavailable,
                          }}
                          commands={{
                            onOpen: () => {
                              commands.selectForMenu(control)
                            },
                            assign: commands.assign,
                            copy: commands.copy,
                            cut: commands.cut,
                            paste: commands.paste,
                            duplicate: commands.duplicate,
                            clear: () => {
                              void removeAssignments()
                            },
                            goBack: commands.back,
                            test: (kind) => {
                              void simulation.run(control, kind)
                            },
                            configure: () => {
                              commands.select(control, "only")
                              // After the inspector shows the control.
                              setTimeout(focusInspector, 0)
                            },
                            openFolder: () => {
                              commands.openFolder(control)
                            },
                            newFolder: () => {
                              commands.newFolder(control)
                            },
                          }}
                        >
                          {element}
                        </ControlMenu>
                      )
                    }}
                  />
                )}
              />
            ) : (
              <div className="flex-none border-b px-4 pt-5 pb-4">
                <EmptyState
                  variant="plain"
                  title={t("editor:shell.noControls", { model: model.name })}
                />
              </div>
            )}
            {/*
            The inspector region: the editor's only scroll container (and
            the containing block of its content, see above).
          */}
            {/*
            The inspector region: a frosted curtain (index.css,
            `.inspector-curtain`) over the top of the scrolling content once
            it is scrolled; it never scrolls itself, takes no space and no
            pointer events. Above it: the page dock on the divider (z-20).
          */}
            <div data-slot="inspector-region" className="relative flex min-h-0 flex-1 flex-col">
              <div aria-hidden data-slot="inspector-curtain" className="inspector-curtain">
                <span />
                <span />
                <span />
              </div>
              {/*
              Two columns: the selected key's preview, fixed (never inside
              the scroll container, so it never moves or scrolls), and the
              settings, the region's only scroll container.
            */}
              <div
                data-slot="inspector-columns"
                className="mx-auto flex min-h-0 w-full max-w-[52rem] flex-1 pl-4"
              >
                <div className="peer shrink-0 pt-[calc(var(--canvas-divider-half,0px)+0.75rem)] empty:hidden">
                  <KeyLookContext.Provider value={keyLook}>
                    <InspectorKeyPreview control={previewControl} />
                  </KeyLookContext.Provider>
                </div>
                <div
                  ref={inspectorScroll}
                  data-slot="inspector-scroll"
                  // Below the bar that straddles the divider (device-viewport.tsx):
                  // half its height is kept free at the top. It never hands its
                  // scrolling on to the Canvas, and its scrollbar takes its room
                  // from the start, so nothing shifts when it appears.
                  className="relative min-h-0 min-w-0 flex-1 [scrollbar-gutter:stable] overflow-y-auto overscroll-contain pt-[calc(var(--canvas-divider-half,0px)+0.75rem)] pr-4 pb-6 pl-3 peer-empty:pl-0"
                  onScroll={(event) => {
                    // Only whether it is scrolled at all (no state, no render): the
                    // curtain fades in from 2px so fractional offsets don't flicker.
                    event.currentTarget
                      .closest("[data-slot=inspector-region]")
                      ?.toggleAttribute("data-scrolled", event.currentTarget.scrollTop > 2)
                  }}
                >
                  <div className={cn("mx-auto grid w-full max-w-3xl gap-3")}>
                    {(notices !== undefined || errors.length > 0) && (
                      <div
                        data-slot="workspace-notices"
                        className="grid w-full max-w-3xl gap-2 empty:hidden"
                      >
                        {errors.length > 0 && (
                          <ErrorNotice error={errors.map(readableTriggers).join(" ")} />
                        )}
                        {notices}
                      </div>
                    )}
                    {hasControls && bound.size === 0 && (
                      <div
                        data-slot="page-empty"
                        className="mx-auto grid max-w-md gap-0.5 text-center text-xs text-muted-foreground"
                      >
                        <p className="font-medium text-foreground">
                          {isFolderPage
                            ? t("editor:shell.folderEmpty")
                            : t("editor:shell.pageEmpty")}
                        </p>
                        <p>{t("editor:shell.emptyHint")}</p>
                      </div>
                    )}
                    {isFolderPage && !systemBack && !hasWayBack(draft, pageId) && (
                      <p
                        className="mx-auto max-w-md text-center text-xs text-muted-foreground"
                        role="note"
                      >
                        {t("editor:shell.noBackKey")}
                      </p>
                    )}
                    <KeyLookContext.Provider value={keyLook}>
                      <Inspector
                        model={model}
                        draft={draft}
                        pageId={pageId}
                        selection={selected}
                        focus={selection.focus}
                        groups={groups}
                        folder={folder}
                        profile={profile}
                        types={gestureContext.types}
                        gestureDefaults={gestureContext.defaults}
                        issues={errors}
                        onChange={commands.change}
                        onUpdate={commands.update}
                        onClear={commands.clear}
                        resolveDrop={resolveSlotDrop}
                        editingGesture={
                          selection.focus ? actionEdit.editingOf(selection.focus) : null
                        }
                        onEditGesture={(gesture) => {
                          if (selection.focus) void actionEdit.open(selection.focus, gesture)
                        }}
                        confirmGestureChange={actionEdit.confirmDiscard}
                        incompatible={incompatibleFor}
                        actionSettings={savedActionTools.settingsFor}
                        layoutNavigation={{
                          profileId,
                          modelName: model.name,
                          layouts: switchableLayouts(view.profile.layouts, model.id),
                          defaultLayout:
                            view.profile.activeLayouts?.[model.id] ??
                            switchableLayouts(view.profile.layouts, model.id)[0]?.id ??
                            null,
                          usages: view.actionUsages,
                          device,
                          isDraft: (id) => incompleteAction(view, id).length > 0,
                          onActionSaved: (action) => {
                            remember(action)
                            refresh()
                          },
                        }}
                        notRun={selection.focus ? notRunOf(selection.focus) : []}
                      />
                    </KeyLookContext.Provider>
                  </div>
                </div>
              </div>
            </div>
          </div>
          <LibraryDock>
            <LibraryPanel
              groups={[
                // Types only: no saved actions ("My actions") in the library;
                // the Inspector reaches the ones a control uses.
                ...keyLib.groups.filter((group) => group.id !== "actions"),
                // The Work Session controller goes on gestures only; the
                // library is the one place it is chosen from.
                ...gestureOnlyGroups(workSessionOn),
              ]}
              // Switch layout is offered as its presets ("Switch to …"), not bare.
              catalog={keyLib.catalog
                .map((group) => ({
                  ...group,
                  entries: group.entries
                    .filter(
                      (entry) => switchPresets.length === 0 || entry.type.id !== SWITCH_LAYOUT,
                    )
                    .map(withGrant),
                }))
                .filter((group) => group.entries.length > 0)}
              presets={keyLib.presets}
              displays={{ options: [], catalog: keyLib.displays.catalog.map(withGrant) }}
              gesturePresets={libraryGesturePresets}
              multiAction
              variant="plain"
              compatibility={{
                control: libraryControl ? controlLabel(libraryControl) : null,
                catalog: (type) =>
                  libraryControl ? whyNotOnControl(type, model, libraryControl) : null,
              }}
            />
          </LibraryDock>
        </div>
        <DragOverlay dropAnimation={null}>
          {dragging ? (
            <DragPreview
              look={dragLook(dragging, {
                actions,
                workflows,
                types: typeById,
                pageName: (id) => findPage(draft, id)?.name,
                images,
                faces,
                icons,
              })}
            />
          ) : null}
        </DragOverlay>
        <DeletePageDialog
          deletion={editing.deleting ? pageDeletion(draft, editing.deleting) : null}
          onCancel={commands.cancelDeletePage}
          onConfirm={commands.confirmDeletePage}
        />
        {isStepWorkflow(openSteps) && (
          <ModalShell
            presentation="dialog"
            size="large"
            icon={ListOrdered}
            title={t("editor:shell.multiAction.title")}
            description={t("editor:shell.multiAction.description")}
            onClose={() => {
              setStepsOf(null)
            }}
          >
            <StepEditor
              key={openSteps.id}
              view={{ ...view, profile: { ...view.profile, actions, workflows } }}
              types={gestureContext.types}
              profileId={profileId}
              initial={openSteps}
              isNew={false}
              embedded
              onChanged={() => {
                refresh()
                setStepsOf(null)
              }}
            />
          </ModalShell>
        )}
        {savedActionTools.dialogs}
        {grants.dialog}
      </KeyboardPlacementContext>
    </DndContext>
  )
}

const LIVE_LABELS: Partial<Record<LiveStatus, TranslationKey>> = {
  suspended: "editor:live.suspended",
  connecting: "editor:live.connecting",
  disconnected: "editor:live.disconnected",
  unsupported: "editor:live.unsupported",
  otherProfile: "editor:live.otherProfile",
  refused: "editor:live.refused",
}

/**
 * Why the device does not show the draft, in the editing bar. Nothing while it
 * does: the live preview is automatic, so only exceptions are worth a word.
 */
function LiveBadge({ status, problem }: { status: LiveStatus; problem: string | null }) {
  const { t } = useTranslation()
  const label = LIVE_LABELS[status]
  if (!label) return null
  return (
    <span
      data-slot="live-preview-status"
      data-status={status}
      title={problem ?? undefined}
      className="ms-2"
    >
      {t(label)}
    </span>
  )
}

/**
 * What the agent shows for each of `titles`' expanded texts that has a
 * placeholder or reference (`resolveDisplayTemplates`), cut as on the key;
 * empty without an agent. Asked again when the texts or the active project
 * change.
 */
function useResolvedTitles(
  profileId: string,
  titles: Map<string, string>,
  activeProject: string | null | undefined,
  /** `useDisplayRefresh`: the agent reported a change of what titles show. */
  tick: number,
): Map<string, string> {
  const templates = [...new Set(titles.values())].filter((text) => text.includes("{"))
  const key = JSON.stringify(templates)
  const [resolved, setResolved] = useState<{ key: string; texts: Map<string, string> }>({
    key: "",
    texts: new Map(),
  })
  useEffect(() => {
    const asked = JSON.parse(key) as string[]
    if (asked.length === 0) return
    let cancelled = false
    resolveDisplayTemplates({ profile: profileId }, asked.slice(0, MAX_DISPLAY_TEMPLATES)).then(
      (answers) => {
        if (cancelled) return
        setResolved({
          key,
          texts: new Map(answers.map((a) => [a.template, shownOnKey(a).text])),
        })
      },
      () => undefined,
    )
    return () => {
      cancelled = true
    }
  }, [profileId, key, activeProject, tick])
  return resolved.key === key ? resolved.texts : EMPTY_TITLES
}

const EMPTY_TITLES = new Map<string, string>()
/** A key without label boxes (stable, for `useExpectedBoxes`). */
const NO_BOXES: LabelBox[] = []
