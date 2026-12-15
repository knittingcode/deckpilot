/**
 * The node catalog: built-in flow nodes and the nodes modules provide.
 *
 * Module nodes come from the module registry (`ModuleInfo.actionTypes`) and
 * the profile's actions of those types; the editor knows no module.
 */
import { type TranslationKey, i18n } from "@/i18n"
import { missingParameters } from "@/lib/action-completeness"
import { creatableTypes } from "@/lib/modules"
import { pluginTypeUnavailable } from "@/lib/plugin-actions"
import type { ActionInstance, ActionType, GraphNodeKind, ModuleInfo } from "@/lib/types"

import { DEFAULT_POLICY, type NodeType } from "./graph"
import { supportsContext } from "@/lib/action-context"
import { matchesWords, searchWords } from "@/lib/search"
import { actionTypeSearchTexts, shownTypeNames } from "@/lib/system-actions"

export interface CatalogEntry {
  key: string
  title: string
  description: string
  /** Icon name of the action set, or a flow node type. */
  icon: string | null
  /** Name for the node id. */
  name: string
  kind: GraphNodeKind
  /** Why the entry cannot be placed now (a plugin action); absent when it can. */
  unavailable?: string
}

export interface CatalogGroup {
  id: string
  title: string
  entries: CatalogEntry[]
  /** Action types of the group that can get a new action (module groups). */
  types: ActionType[]
  /** Plugin action types that cannot get a new action now, with the reason. */
  unavailableTypes?: { type: ActionType; reason: string }[]
  /**
   * The names its types are listed with, by id, where another group's type
   * reads the same (`shownTypeNames`); else `actionTypeName`.
   */
  typeNames?: ReadonlyMap<string, string>
}

/** Translation keys of the flow nodes' titles (`t(FLOW_TITLE[type])`). */
export const FLOW_TITLE: Record<NodeType, TranslationKey> = {
  trigger: "workflows:node.title.trigger",
  action: "workflows:node.title.action",
  condition: "workflows:node.title.condition",
  parallel: "workflows:node.title.parallel",
  join: "workflows:node.title.join",
  loop: "workflows:node.title.loop",
  call: "workflows:node.title.call",
  output: "workflows:node.title.output",
  setVariable: "workflows:node.title.setVariable",
  delay: "workflows:node.title.delay",
  question: "workflows:node.title.question",
  checklist: "workflows:node.title.checklist",
  wait: "workflows:node.title.wait",
  stop: "workflows:node.title.stop",
  dynamicChoice: "workflows:node.title.dynamicChoice",
  command: "workflows:node.title.command",
  terminal: "workflows:node.title.terminal",
  buildUrl: "workflows:node.title.buildUrl",
  waitEvent: "workflows:node.title.waitEvent",
  transition: "workflows:node.title.transition",
}

/** Translation keys of the flow nodes' descriptions. */
export const FLOW_DESCRIPTION: Record<NodeType, TranslationKey> = {
  trigger: "workflows:node.description.trigger",
  action: "workflows:node.description.action",
  condition: "workflows:node.description.condition",
  parallel: "workflows:node.description.parallel",
  join: "workflows:node.description.join",
  loop: "workflows:node.description.loop",
  call: "workflows:node.description.call",
  output: "workflows:node.description.output",
  setVariable: "workflows:node.description.setVariable",
  delay: "workflows:node.description.delay",
  question: "workflows:node.description.question",
  checklist: "workflows:node.description.checklist",
  wait: "workflows:node.description.wait",
  stop: "workflows:node.description.stop",
  dynamicChoice: "workflows:node.description.dynamicChoice",
  command: "workflows:node.description.command",
  terminal: "workflows:node.description.terminal",
  buildUrl: "workflows:node.description.buildUrl",
  waitEvent: "workflows:node.description.waitEvent",
  transition: "workflows:node.description.transition",
}

/**
 * Names node ids are derived from: English, so ids stay readable ASCII
 * whatever the interface language (the id is not translated).
 */
const FLOW_NAME: Record<NodeType, string> = {
  trigger: "Start",
  action: "Action",
  condition: "Condition",
  parallel: "Parallel",
  join: "Join",
  loop: "Loop",
  call: "Sub-workflow",
  output: "Outputs",
  setVariable: "Set variable",
  delay: "Delay",
  question: "Question",
  checklist: "Checklist",
  wait: "Wait",
  stop: "Stop",
  dynamicChoice: "Choice",
  command: "Command",
  terminal: "Terminal",
  buildUrl: "URL",
  waitEvent: "Wait for event",
  transition: "Transition",
}

/**
 * Built-in nodes, titled in the current language (callers re-render on a
 * language change). A loop or sub-workflow needs another workflow to run.
 */
export function flowEntries(
  otherWorkflow: string | undefined,
  /** The agent has `interactiveWorkflows`: it can pause runs. */
  interactive = false,
  /**
   * The agent has `decisionWorkflows` (protocol 26): it runs graph format 2
   * (Dynamic Choice, Run Command, Build URL, Wait for Event or User,
   * Transition). An older agent could not run them, so they are not offered.
   */
  decisions = false,
  /**
   * The agent's Terminal module is not supported here (Windows, until
   * sessions are turned on there): an Interactive Terminal is listed, with why, but
   * cannot be placed.
   */
  terminalUnsupported = false,
): CatalogEntry[] {
  const kinds: GraphNodeKind[] = [
    { type: "condition", predicate: { type: "succeeded", node: "start" } },
    { type: "parallel" },
    { type: "join" },
    ...(otherWorkflow
      ? [
          { type: "loop" as const, workflow: otherWorkflow, times: 2 },
          { type: "call" as const, workflow: otherWorkflow, policy: DEFAULT_POLICY },
        ]
      : []),
    { type: "output", values: {} },
    { type: "setVariable", values: {} },
    { type: "delay", ms: 1000 },
    // Interactive: the run pauses (and is stored) until the user answers,
    // ticks the items or the time has passed. Offered only when the agent
    // can pause runs; an older agent could not run them.
    ...interactiveKinds(interactive),
    ...decisionKinds(interactive && decisions),
    { type: "stop" },
  ]
  return kinds.map((kind) => {
    // Wait for User is a Wait without minutes: its own entry and texts.
    const user = kind.type === "wait" && kind.minutes === undefined
    return {
      key: user ? "flow:waitUser" : `flow:${kind.type}`,
      title: i18n.t(user ? "workflows:node.title.waitUser" : FLOW_TITLE[kind.type]),
      description: i18n.t(
        user ? "workflows:node.description.waitUser" : FLOW_DESCRIPTION[kind.type],
      ),
      icon: kind.type,
      name: user ? "Wait for user" : FLOW_NAME[kind.type],
      kind,
      // Where the agent cannot run terminal sessions: listed, with why.
      ...(kind.type === "terminal" && terminalUnsupported
        ? { unavailable: i18n.t("workflows:decision.terminal.unsupported") }
        : {}),
    }
  })
}

/** The decision nodes (graph format 2), with sensible first settings. */
function decisionKinds(decisions: boolean): GraphNodeKind[] {
  if (!decisions) return []
  return [
    {
      type: "dynamicChoice",
      prompt: i18n.t("workflows:decision.defaults.prompt"),
      source: { type: "variable", reference: "" },
      format: { type: "json", items: "" },
      map: { value: "/key", label: "/label" },
    },
    {
      type: "command",
      command: { type: "template", template: "" },
      policy: DEFAULT_POLICY,
    },
    {
      type: "terminal",
      command: { type: "template", template: "" },
      policy: DEFAULT_POLICY,
    },
    {
      type: "buildUrl",
      base: { type: "template", template: "" },
    },
    { type: "waitEvent", source: "", timeoutMinutes: 60 },
    { type: "wait" },
    { type: "transition", to: "" },
  ]
}

function interactiveKinds(interactive: boolean): GraphNodeKind[] {
  if (!interactive) return []
  return [
    {
      type: "question",
      prompt: i18n.t("workflows:interactive.defaults.prompt"),
      answer: { type: "yesNo" },
    },
    {
      type: "checklist",
      items: [{ key: "item_1", label: i18n.t("workflows:interactive.defaults.item") }],
      completion: { type: "allRequired" },
      autoContinue: true,
    },
    { type: "wait", minutes: 5 },
  ]
}

export function actionEntry(action: ActionInstance, type: ActionType | undefined): CatalogEntry {
  // Saved actions of one type made one after another ("Open application",
  // "Open application 2") read alike: the type, and whether it is still a
  // draft without its required settings, tell them apart. Nothing is
  // changed or removed.
  const kind = type?.name ?? action.actionType
  const draft = type !== undefined && missingParameters(type, action.parameters).length > 0
  return {
    key: `action:${action.id}`,
    title: action.name,
    description: draft ? `${kind} · ${i18n.t("workflows:catalog.needsSetup")}` : kind,
    icon: action.icon ?? type?.node?.icon ?? null,
    name: action.name,
    kind: { type: "action", action: action.id, policy: DEFAULT_POLICY },
  }
}

/**
 * One group per enabled module that provides action types, and one per
 * installed plugin (builds with plugins only): its actions that cannot run
 * now are listed with the reason and cannot be placed.
 */
export function moduleGroups(modules: ModuleInfo[], actions: ActionInstance[]): CatalogGroup[] {
  const groups = modules
    .filter((module) => (module.enabled || module.plugin) && module.actionTypes.length > 0)
    .map((module) => {
      const types = new Map(module.actionTypes.map((t) => [t.id, t]))
      const group: CatalogGroup = {
        id: module.id,
        title: module.name,
        // Only what works as a workflow node (its type's contexts; without
        // a declaration, everything).
        entries: actions
          .filter((a) => {
            const type = types.get(a.actionType)
            return type !== undefined && supportsContext(type, "workflow") === true
          })
          .map((a) => {
            const entry = actionEntry(a, types.get(a.actionType))
            const unavailable = pluginTypeUnavailable(module, a.actionType)
            return unavailable ? { ...entry, unavailable } : entry
          }),
        // Saved actions of deprecated types stay listed above; new nodes
        // are made from the types that replace them.
        types: creatableTypes(module.actionTypes).filter(
          (t) => !pluginTypeUnavailable(module, t.id) && supportsContext(t, "workflow") === true,
        ),
      }
      if (!module.plugin) return group
      const unavailableTypes = creatableTypes(module.actionTypes).flatMap((type) => {
        const reason = pluginTypeUnavailable(module, type.id)
        return reason ? [{ type, reason }] : []
      })
      return unavailableTypes.length > 0 ? { ...group, unavailableTypes } : group
    })
  const plugins = new Map(modules.map((m) => [m.id, m.plugin ? m.name : null]))
  const typeNames = shownTypeNames(
    groups.flatMap((group) =>
      [...group.types, ...(group.unavailableTypes ?? []).map((u) => u.type)].map((type) => ({
        type,
        plugin: plugins.get(group.id) ?? null,
      })),
    ),
  )
  return groups.map((group) => ({ ...group, typeNames }))
}

/**
 * Groups with the entries and types that hold every word of `query`
 * (lib/search.ts), counting their group's title: "docker status" finds
 * Status in the Docker group.
 */
export function searchCatalog(groups: CatalogGroup[], query: string): CatalogGroup[] {
  if (searchWords(query).length === 0) return groups
  return groups
    .map((group) => {
      const matches = (...texts: string[]) => matchesWords(query, group.title, ...texts)
      return {
        ...group,
        entries: group.entries.filter((e) => matches(e.title, e.description)),
        types: group.types.filter((t) => matches(...actionTypeSearchTexts(t))),
        ...(group.unavailableTypes
          ? {
              unavailableTypes: group.unavailableTypes.filter(({ type: t }) =>
                matches(...actionTypeSearchTexts(t)),
              ),
            }
          : {}),
      }
    })
    .filter(
      (group) =>
        group.entries.length > 0 ||
        group.types.length > 0 ||
        (group.unavailableTypes?.length ?? 0) > 0,
    )
}

/** Drag-and-drop payload type for catalog entries. */
export const DRAG_TYPE = "application/x-deckpilot-node"
