import { afterEach, describe, expect, it } from "vitest"

import { i18n } from "@/i18n"

import type { CatalogEntry, ParameterKind, ReferenceStatus } from "./types"
import {
  SYSTEM_ENTRIES,
  assignableTo,
  autocompleteAt,
  describeContext,
  describeStatus,
  effectiveValue,
  eventAffects,
  groupEntries,
  hasWellFormedReference,
  insertReference,
  matchesFilter,
  referenceRoot,
  stepOutputEntries,
  templateReferences,
  typedValueType,
} from "./variables"

const entry = (change: Partial<CatalogEntry>): CatalogEntry => ({
  reference: "shared.paths.root",
  label: "Root folder",
  group: "shared",
  valueType: { type: "string" },
  availability: "available",
  ...change,
})

describe("autocompleteAt", () => {
  it("opens after an unclosed {{ and reads what follows", () => {
    expect(autocompleteAt("cd {{", 5)).toEqual({ start: 3, query: "" })
    expect(autocompleteAt("cd {{ shared.pa", 15)).toEqual({ start: 3, query: "shared.pa" })
  })

  it("stays closed without {{, after a closed reference and for other characters", () => {
    expect(autocompleteAt("cd /src", 7)).toBeNull()
    expect(autocompleteAt("{{ a.b }} x", 11)).toBeNull()
    expect(autocompleteAt("{{ a/b", 6)).toBeNull()
  })

  it("only looks before the cursor", () => {
    expect(autocompleteAt("ab {{ x", 2)).toBeNull()
  })
})

describe("insertReference", () => {
  it("inserts at the cursor and places the cursor after the reference", () => {
    expect(insertReference("hello world", 6, 6, "shared.paths.root")).toEqual({
      text: "hello {{ shared.paths.root }}world",
      cursor: 29,
    })
  })

  it("replaces a selection", () => {
    expect(insertReference("a XX b", 2, 4, "system.platform").text).toBe(
      "a {{ system.platform }} b",
    )
  })

  it("replaces the typed {{ and a closing }} that follows it", () => {
    expect(insertReference("cd {{ ro }}/x", 3, 8, "shared.paths.root").text).toBe(
      "cd {{ shared.paths.root }}/x",
    )
  })
})

describe("templateReferences", () => {
  it("lists each reference once and reports an unclosed one", () => {
    expect(templateReferences("{{ a.b }} {{a.b}} {{ c.d }}")).toEqual({
      references: ["a.b", "c.d"],
      unclosed: false,
    })
    expect(templateReferences("x {{ a.b }} {{ c")).toEqual({ references: ["a.b"], unclosed: true })
  })
})

describe("assignableTo", () => {
  const text: ParameterKind = { type: "text", multiline: false }
  it("mirrors the core rules", () => {
    expect(assignableTo({ type: "integer" }, { type: "integer" })).toBe(true)
    expect(assignableTo({ type: "integer" }, text)).toBe(true)
    expect(assignableTo({ type: "string" }, { type: "integer" })).toBe(false)
    expect(assignableTo({ type: "projectId" }, { type: "project" })).toBe(true)
    expect(assignableTo({ type: "secretRef" }, text)).toBe(false)
    expect(assignableTo({ type: "secretRef" }, { type: "credential" })).toBe(true)
    expect(
      assignableTo({ type: "resource", kind: "url" }, { type: "resource", kind: "directory" }),
    ).toBe(false)
    expect(assignableTo({ type: "resource" }, { type: "resource", kind: "directory" })).toBe(true)
    expect(assignableTo({ type: "json" }, { type: "code", language: "json" })).toBe(true)
    expect(assignableTo({ type: "json" }, { type: "lines" })).toBe(false)
  })

  it("passes structured values whole only where JSON is expected", () => {
    const json: ParameterKind = { type: "code", language: "json" }
    for (const type of [
      { type: "map", of: "repository" },
      { type: "object", shape: "repository" },
    ] as const) {
      expect(assignableTo(type, json)).toBe(true)
      expect(assignableTo(type, text)).toBe(false)
      expect(assignableTo(type, { type: "code", language: "shell" })).toBe(false)
      expect(assignableTo(type, { type: "choice", options: [] })).toBe(false)
    }
  })
})

describe("structured previews", () => {
  it("say how many objects, never a member", () => {
    const shown = describeStatus({
      status: "structured",
      valueType: { type: "map", of: "repository" },
      entries: 3,
      source: { type: "system" },
    })
    expect(shown.tone).toBe("ok")
    expect(shown.label).toContain("3")
    expect(describeStatus({ status: "missing", reason: "noDefaultRepository" }).detail).toBeTruthy()
  })
})

describe("matchesFilter", () => {
  const favorite = entry({
    reference: "shared.projects.favorite",
    label: "Favorite",
    description: "The project I use most",
    valueType: { type: "projectId" },
    scope: "profile",
    module: "projects",
  })

  it("finds by reference, label, description, scope, type and module", () => {
    for (const query of ["favorite", "use most", "profile", "projectid", "projects", "FAV pro"]) {
      expect(matchesFilter(favorite, { query })).toBe(true)
    }
    expect(matchesFilter(favorite, { query: "root" })).toBe(false)
  })

  it("filters by group, compatibility and availability", () => {
    expect(matchesFilter(favorite, { groups: ["system"] })).toBe(false)
    expect(matchesFilter(favorite, { compatibleWith: { type: "integer" } })).toBe(false)
    expect(matchesFilter(favorite, { compatibleWith: { type: "project" } })).toBe(true)
    const away = entry({ availability: "notInContext" })
    expect(matchesFilter(away, {})).toBe(false)
    expect(matchesFilter(away, { includeUnavailable: true })).toBe(true)
  })
})

describe("groups and step outputs", () => {
  it("orders groups like the picker and leaves empty ones out", () => {
    const groups = groupEntries([
      ...stepOutputEntries([
        { node: "build", output: "path", label: "Build · path", kind: "path" },
      ]),
      ...SYSTEM_ENTRIES.slice(0, 1),
      entry({}),
    ])
    expect(groups.map((g) => g.label)).toEqual(["Shared", "System", "Step outputs"])
  })

  it("lists step outputs and workflow variables as run-time only", () => {
    const [output, variable] = stepOutputEntries([
      { node: "build", output: "count", label: "Build · count", kind: "integer" },
      { node: "vars", output: "token", label: "Variable · token", kind: "text", sensitive: true },
    ])
    expect(output).toMatchObject({
      reference: "steps.build.output.count",
      group: "stepOutput",
      valueType: { type: "integer" },
      availability: "runtimeOnly",
    })
    expect(variable).toMatchObject({ group: "workflow", sensitive: true })
  })
})

describe("describeContext", () => {
  it("names where the project comes from", () => {
    expect(
      describeContext(
        { profile: "p1", project: "x", projectSource: "application" },
        { profile: "Work", project: "SHOP" },
      ),
    ).toBe("Profile Work · active project SHOP")
    expect(describeContext({ profile: "p1", projectSource: "execution", workflow: "w" })).toBe(
      "Profile p1 · the project of the run (known when it runs) · workflow w",
    )
    expect(describeContext({ profile: "p1", projectSource: "explicit", project: "x" })).toContain(
      "chosen for this preview",
    )
  })
})

describe("eventAffects", () => {
  const app = { profile: "p1", projectSource: "application" } as const
  const run = { profile: "p1", projectSource: "execution", execution: "e1" } as const
  it("keeps a run's context apart from the active project", () => {
    const changed = {
      type: "projectChanged",
      profile: "p1",
      project: "x",
      source: "application",
    } as const
    expect(eventAffects(changed, app)).toBe(true)
    expect(eventAffects(changed, run)).toBe(false)
    expect(eventAffects({ ...changed, profile: "p2" }, app)).toBe(false)
    expect(
      eventAffects({ type: "executionContextChanged", execution: "e1", project: null }, run),
    ).toBe(true)
    expect(
      eventAffects({ type: "executionContextChanged", execution: "e2", project: null }, run),
    ).toBe(false)
    expect(eventAffects({ type: "sharedVariablesChanged", keys: [] }, run)).toBe(true)
  })
})

describe("describeStatus", () => {
  it("never contains a value", () => {
    const redacted = describeStatus({
      status: "redacted",
      valueType: { type: "string" },
      source: { type: "default" },
    })
    expect(redacted.label).toBe("Redacted")
    expect(describeStatus({ status: "missing", reason: "noProject" })).toEqual({
      tone: "error",
      label: "Missing",
      detail: "No project is active.",
    })
    expect(describeStatus({ status: "typeMismatch", found: { type: "boolean" } }).detail).toContain(
      "yes/no",
    )
  })
})

describe("referenceRoot", () => {
  it("knows the grammar's roots and module namespaces", () => {
    expect(referenceRoot("shared.paths.root")).toBe("shared")
    expect(referenceRoot(" system.project.current.key ")).toBe("system")
    expect(referenceRoot("steps.a.output.b")).toBe("steps")
    expect(referenceRoot("projects.current.key")).toBe("module")
    expect(referenceRoot("workSession.state")).toBe("module")
    expect(referenceRoot("projects")).toBeNull()
    expect(referenceRoot("env.home")).toBeNull()
    expect(referenceRoot("git.branch")).toBeNull()
    expect(referenceRoot("Env.HOME")).toBeNull()
  })

  it("treats the plugins root as a module root, installed or not", () => {
    expect(referenceRoot("plugins.acme.githubPrs.open")).toBe("module")
    expect(referenceRoot(" plugins.acme.helloWeather.review.mine.count ")).toBe("module")
    expect(referenceRoot("plugins.zz.neverInstalled.x")).toBe("module")
    // The root, publisher and name alone name no variable.
    expect(referenceRoot("plugins.acme.githubPrs")).toBeNull()
    expect(referenceRoot("plugins.acme")).toBeNull()
    expect(referenceRoot("plugins")).toBeNull()
  })

  it("describes an unavailable module without a value", () => {
    const status = describeStatus({ status: "unavailable", owner: "projects" })
    expect(status.label).toBe("Unavailable")
    expect(status.detail).toContain("projects")
  })
})

describe("variable texts in Polish", () => {
  afterEach(async () => {
    await i18n.changeLanguage("en")
  })

  it("translate descriptions, never references", async () => {
    const platform = SYSTEM_ENTRIES.find((e) => e.reference === "system.platform")
    expect(platform?.description).toBe("Operating system of this computer")
    await i18n.changeLanguage("pl")
    expect(platform?.label).toBe("Platforma")
    expect(platform?.description).toBe("System operacyjny tego komputera")
    expect(platform?.reference).toBe("system.platform")
    expect(describeStatus({ status: "missing", reason: "noProject" }).detail).toBe(
      "Żaden projekt nie jest aktywny.",
    )
    expect(
      describeContext(
        { profile: "p1", project: "x", projectSource: "application" },
        { profile: "Praca", project: "SHOP" },
      ),
    ).toBe("Profil Praca · aktywny projekt SHOP")
    expect(groupEntries(SYSTEM_ENTRIES).map((g) => g.label)).toEqual([
      "Systemowe",
      "Przepływ pracy",
    ])
  })
})

describe("typed references (0.19.1)", () => {
  it("finds well-formed references only", () => {
    expect(hasWellFormedReference("{{ projects.current.start_command }}")).toBe(true)
    expect(hasWellFormedReference("-lc {{shared.paths.root}}")).toBe(true)
    expect(hasWellFormedReference("{{ {{ steps.a.output.b }}")).toBe(true)
    for (const text of [
      "",
      "{{",
      "{{ }}",
      "{{ not a reference }}",
      "{{ unknown.root }}",
      "{{ projects }}",
      "{{ projects.current.start_command",
      "echo '{{' }}",
    ]) {
      expect(hasWellFormedReference(text), text).toBe(false)
    }
  })

  it("saves typed or pasted references as a template", () => {
    const text = (value: string) => ({ type: "text" as const, value })
    const template = (value: string) => ({ type: "template" as const, value })
    // Typed or pasted into plain text: a template.
    expect(typedValueType(text("-lc"), "-lc\n{{ projects.current.start_command }}", false)).toBe(
      "template",
    )
    // Braces that are no reference stay text.
    expect(typedValueType(text(""), "{{ not a reference }}", false)).toBe("text")
    expect(typedValueType(text(""), "{{", false)).toBe("text")
    // A template stays one while a reference is being typed.
    expect(typedValueType(template("{{ shared.a.b }}"), "{{ shared.a.b }} {{", false)).toBe(
      "template",
    )
    expect(typedValueType(template("{{ shared.a.b }}"), "plain", false)).toBe("text")
    // Inserted with the picker: a template.
    expect(typedValueType(text(""), "{{ shared.a.b }}", true)).toBe("template")
    // Text that already holds a reference as plain text was chosen so
    // (“Use as literal text”, or saved before 0.19.1): it stays text.
    expect(typedValueType(text("{{ shared.a.b }}"), "{{ shared.a.b }}x", false)).toBe("text")
  })
})

describe("effectiveValue", () => {
  const status = (reference: string): ReferenceStatus | undefined =>
    reference === "shared.team.cmd"
      ? {
          status: "resolved",
          value: { type: "string", value: "bonprix start" },
          source: { kind: "default" } as never,
        }
      : reference === "shared.vault.pin"
        ? {
            status: "redacted",
            valueType: { type: "string" },
            source: { kind: "default" } as never,
          }
        : undefined

  it("shows a list as its items, a reference alone on its line without its spaces", () => {
    expect(
      effectiveValue({ template: "-lc\n  {{ shared.team.cmd }} ", lines: true }, status, {
        redacted: "[redacted]",
      }),
    ).toBe('-lc "bonprix start"')
  })

  it("redacts sensitive values and waits for unresolved ones", () => {
    expect(
      effectiveValue({ template: "pin {{ shared.vault.pin }}", lines: false }, status, {
        redacted: "[redacted]",
      }),
    ).toBe("pin [redacted]")
    expect(
      effectiveValue({ template: "{{ shared.team.other }}", lines: false }, status, {
        redacted: "[redacted]",
      }),
    ).toBeNull()
  })
})
