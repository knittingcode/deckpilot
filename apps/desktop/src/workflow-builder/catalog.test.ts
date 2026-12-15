import { afterEach, describe, expect, it } from "vitest"

import { i18n } from "@/i18n"
import { localizeModules } from "@/lib/built-in-texts"

import { moduleInfo } from "@/lib/test-fixtures"
import type { ActionInstance, ActionType, GraphNode } from "@/lib/types"

import { flowEntries, moduleGroups, searchCatalog } from "./catalog"
import { describeNode, formatMs } from "./describe"

const repository: ActionType = {
  id: "projects.repository",
  name: "Project repository",
  description: "Resolves the repository",
  category: "projects",
  parameters: [],
  requiresProject: false,
  node: {
    version: 1,
    icon: "git-branch",
    outputs: [{ key: "path", label: "Path", kind: "path", always: true }],
    timeoutMs: 30000,
    retrySafe: true,
    idempotent: true,
    changesContext: false,
  },
}

const actions: ActionInstance[] = [
  { id: "a1", name: "Repo SHOP", actionType: "projects.repository", parameters: {} },
  { id: "a2", name: "Say hello", actionType: "general.log", parameters: {} },
]

describe("catalog", () => {
  it("groups the profile's actions under the module that provides their type", () => {
    const modules = [
      moduleInfo({ id: "projects", actionTypes: [repository] }),
      moduleInfo({ id: "disabled", enabled: false, actionTypes: [repository] }),
      moduleInfo({ id: "empty" }),
    ]
    const groups = moduleGroups(modules, actions)
    expect(groups.map((g) => g.id)).toEqual(["projects"])
    expect(groups[0]?.entries.map((e) => e.title)).toEqual(["Repo SHOP"])
    expect(groups[0]?.entries[0]?.icon).toBe("git-branch")
    expect(groups[0]?.entries[0]?.kind).toMatchObject({ type: "action", action: "a1" })
  })

  it("offers no new nodes of deprecated types but keeps their saved actions", () => {
    const next: ActionType = {
      ...repository,
      id: "projects.next",
      name: "Next project",
      deprecated: true,
    }
    const cycle: ActionType = { ...repository, id: "projects.cycle", name: "Cycle projects" }
    const saved: ActionInstance[] = [
      { id: "n1", name: "Old next", actionType: "projects.next", parameters: {} },
    ]
    const groups = moduleGroups([moduleInfo({ id: "projects", actionTypes: [next, cycle] })], saved)
    expect(groups[0]?.types.map((t) => t.id)).toEqual(["projects.cycle"])
    expect(groups[0]?.entries.map((e) => e.title)).toEqual(["Old next"])
    expect(groups[0]?.entries[0]?.description).toBe("Next project")
  })

  it("offers a loop and a sub-workflow only when another workflow exists", () => {
    expect(flowEntries(undefined).some((e) => e.kind.type === "loop")).toBe(false)
    expect(flowEntries(undefined).some((e) => e.kind.type === "call")).toBe(false)
    expect(flowEntries(undefined).some((e) => e.kind.type === "output")).toBe(true)
    expect(flowEntries("w2").find((e) => e.kind.type === "call")).toMatchObject({
      title: "Sub-workflow",
      kind: { workflow: "w2" },
    })
    expect(flowEntries("w2").find((e) => e.kind.type === "loop")?.kind).toMatchObject({
      workflow: "w2",
      times: 2,
    })
  })

  it("searches titles, descriptions and module names", () => {
    const groups = [
      { id: "flow", title: "Flow", entries: flowEntries(undefined), types: [] },
      ...moduleGroups([moduleInfo({ id: "projects", actionTypes: [repository] })], actions),
    ]
    expect(searchCatalog(groups, "wait").flatMap((g) => g.entries.map((e) => e.title))).toEqual([
      "Join",
      "Delay",
    ])
    expect(searchCatalog(groups, "projects")[0]?.entries).toHaveLength(1)
    expect(searchCatalog(groups, "zzz")).toEqual([])
    expect(searchCatalog(groups, " ")).toBe(groups)
    // Every word, in any order, also across the group's title and the entry's.
    const found = searchCatalog(groups, "repository project")
    expect(found.flatMap((g) => g.types.map((t) => t.name))).toEqual(["Project repository"])
    expect(
      searchCatalog(groups, "flow delay").flatMap((g) => g.entries.map((e) => e.title)),
    ).toEqual(["Delay"])
  })
})

describe("node descriptions", () => {
  const lookup = { actions, types: [repository], workflows: [], projects: [] }
  const at = { x: 0, y: 0 }

  it("name actions and summarize flow nodes", () => {
    const action: GraphNode = {
      id: "repo",
      type: "action",
      action: "a1",
      policy: { onError: "stop", retry: { attempts: 0, backoffMs: 0 } },
      position: at,
    }
    expect(describeNode(action, lookup)).toEqual({
      title: "Repo SHOP",
      detail: "Project repository",
    })
    expect(describeNode({ ...action, action: "gone" }, lookup).title).toBe("Missing action")
    expect(describeNode({ id: "d", type: "delay", ms: 90000, position: at }, lookup).detail).toBe(
      "1 min 30 s",
    )
    expect(
      describeNode(
        {
          id: "c",
          type: "condition",
          predicate: { type: "succeeded", node: "repo" },
          position: at,
        },
        lookup,
      ).detail,
    ).toBe("repo succeeded")
    expect(formatMs(250)).toBe("250 ms")
    expect(formatMs(1500)).toBe("1.5 s")
  })
})

describe("catalog by context", () => {
  it("offers only what works as a workflow node, entries and new types alike", () => {
    const keyOnly: ActionType = {
      ...repository,
      id: "deck.next-page",
      contexts: ["key", "gesture"],
    }
    const node: ActionType = { ...repository, contexts: ["workflow"] }
    const groups = moduleGroups(
      [moduleInfo({ id: "projects", actionTypes: [node, keyOnly] })],
      [...actions, { id: "a3", name: "Next", actionType: keyOnly.id, parameters: {} }],
    )
    const group = groups[0]
    expect(group?.entries.map((e) => e.name)).toEqual(["Repo SHOP"])
    expect(group?.types.map((t) => t.id)).toEqual(["projects.repository"])
  })
})

describe("saved actions that read alike", () => {
  it("say which are drafts without their required settings, and change nothing", () => {
    const openApp: ActionType = {
      ...repository,
      id: "system.open-app",
      name: "Open Application",
      parameters: [
        {
          key: "application",
          label: "Application",
          kind: { type: "text", multiline: false },
          required: true,
        },
      ],
    }
    const saved: ActionInstance[] = [
      {
        id: "o1",
        name: "Open application",
        actionType: "system.open-app",
        parameters: { application: { type: "text", value: "Safari" } },
      },
      { id: "o2", name: "Open application 2", actionType: "system.open-app", parameters: {} },
    ] as ActionInstance[]
    const before = structuredClone(saved)
    const [group] = moduleGroups([moduleInfo({ id: "system", actionTypes: [openApp] })], saved)
    expect(group?.entries.map((e) => [e.title, e.description])).toEqual([
      ["Open application", "Open Application"],
      ["Open application 2", "Open Application · not set up yet"],
    ])
    // Both stay listed, and nothing of them is changed.
    expect(saved).toEqual(before)
  })
})

describe("Interactive Terminal in the palette", () => {
  it("is offered with the decision nodes, and listed with why where the agent cannot run it", () => {
    const entry = (unsupported: boolean) =>
      flowEntries(undefined, true, true, unsupported).find((e) => e.kind.type === "terminal")
    expect(entry(false)).toMatchObject({
      title: "Interactive terminal",
      kind: { type: "terminal", command: { type: "template", template: "" } },
    })
    expect(entry(false)?.unavailable).toBeUndefined()
    expect(entry(true)?.unavailable).toBe(
      "Terminal sessions are not available on this computer (not yet on Windows), so this step cannot run here.",
    )
    // Not offered by an agent that cannot run graph format 2.
    expect(flowEntries(undefined, true, false).some((e) => e.kind.type === "terminal")).toBe(false)
  })
})

describe("the palette's module groups", () => {
  afterEach(async () => {
    await i18n.changeLanguage("en")
  })
  const keyEffects = (plugin: boolean) =>
    moduleInfo({
      id: plugin ? "official.key-effects" : "key-effects",
      name: "Key Effects",
      enabled: true,
      ...(plugin ? { plugin: { state: "enabled", unavailable: {} } as never } : {}),
      actionTypes: [
        {
          id: plugin ? "official.key-effects.set" : "key-effects.set",
          name: plugin ? "Set key effect" : "Set Key Effect",
          description: "Shows an effect on a key.",
          category: "Key Effects",
          parameters: [],
          requiresProject: false,
        },
      ],
    })

  it("tell a built-in type and a plugin's of the same name apart", () => {
    const groups = moduleGroups([keyEffects(false), keyEffects(true)], [])
    expect(groups.map((g) => g.typeNames?.get(g.types[0]?.id ?? ""))).toEqual([
      "Set Key Effect · built-in",
      "Set key effect · Key Effects plugin",
    ])
  })

  it("find a built-in type by its English name in a Polish window", async () => {
    await i18n.changeLanguage("pl")
    const modules = localizeModules([
      moduleInfo({
        id: "deck",
        name: "Deck",
        enabled: true,
        actionTypes: [
          {
            id: "deck.next-page",
            name: "Next page",
            description: "Shows the next page of the layout on the device.",
            category: "Navigation",
            parameters: [],
            requiresProject: false,
          },
        ],
      }),
    ])
    expect(modules[0]?.actionTypes[0]?.name).toBe("Następna strona")
    for (const query of ["next page", "następna"]) {
      const found = searchCatalog(moduleGroups(modules, []), query)
      expect(
        found.flatMap((g) => g.types.map((t) => t.id)),
        query,
      ).toEqual(["deck.next-page"])
    }
  })
})
