// The Program (and Working folder) of “Run in terminal”: three ways to
// choose it (docs/terminal.md, "Program modes"), kept free of React so it
// can be tested on its own.
//
// The mode is the type of the saved value, nothing else: text (or a
// template) is a path on this computer, `resource` with `projectRole` the
// active project's resource, `resource` with `fixed` a fixed resource. So
// values saved before keep their meaning, and switching modes never reads a
// resource key as a path or a path as a key.

import type { MachineResourceBinding, ParameterValue, Project, TerminalProgram } from "@/lib/types"

/** `terminal.run`. */
export const TERMINAL_RUN = "terminal.run"

export type ProgramMode = "system" | "projectResource" | "fixedResource"

export const PROGRAM_MODES: ProgramMode[] = ["system", "projectResource", "fixedResource"]

/** The mode a saved value is in; `null` for a whole-value variable. */
export function programMode(value: ParameterValue): ProgramMode | null {
  switch (value.type) {
    case "text":
    case "template":
      return "system"
    case "resource":
      return value.value.type === "projectRole" ? "projectResource" : "fixedResource"
    default:
      return null
  }
}

/** An empty value of `mode`: switching never carries a key into a path or back. */
export function emptyOf(mode: ProgramMode): ParameterValue {
  switch (mode) {
    case "system":
      return { type: "text", value: "" }
    case "projectResource":
      return { type: "resource", value: { type: "projectRole", role: "" } }
    case "fixedResource":
      return { type: "resource", value: { type: "fixed", key: "" } }
  }
}

/**
 * The value after switching to `mode`: what that mode held before in this
 * editor (`remembered`), else empty. The previous mode's value is not
 * converted.
 */
export function switchMode(
  mode: ProgramMode,
  remembered: Partial<Record<ProgramMode, ParameterValue>>,
): ParameterValue {
  return remembered[mode] ?? emptyOf(mode)
}

/** The name of a program: the last part of its path. */
export function programName(path: string): string {
  const parts = path.split(/[\\/]/).filter((part) => part !== "")
  return parts[parts.length - 1] ?? path
}

/** An absolute path on macOS, Linux or Windows. */
export function isAbsolutePath(path: string): boolean {
  return /^\//.test(path) || /^[A-Za-z]:[\\/]/.test(path) || /^\\\\/.test(path)
}

/**
 * Characters a path shown for consent must not hold: control characters
 * and invisible formatting (zero-width, bidirectional overrides), as the
 * agent refuses them in a typed path (`is_invisible_format`).
 */
export function hasHiddenCharacters(path: string): boolean {
  // eslint-disable-next-line no-control-regex
  return /[\u0000-\u001f\u007f-\u009f\u061c\u200b-\u200f\u202a-\u202e\u2060-\u2064\u2066-\u2069\ufeff]/.test(
    path,
  )
}

/**
 * A path as people read it: Windows' verbatim prefix (`\\?\C:\…`,
 * `\\?\UNC\server\share`), which canonical paths there carry, left out.
 */
export function displayPath(path: string): string {
  if (path.startsWith("\\\\?\\UNC\\")) return `\\\\${path.slice(8)}`
  if (path.startsWith("\\\\?\\")) return path.slice(4)
  return path
}

/**
 * Whether two paths name the same file as written: Windows paths (a drive
 * or a UNC share) compare without the verbatim prefix and without regard
 * to case or the kind of slash; others exactly.
 */
export function samePath(a: string, b: string): boolean {
  const x = displayPath(a)
  const y = displayPath(b)
  const windows = (p: string) => /^[A-Za-z]:[\\/]/.test(p) || p.startsWith("\\\\")
  if (windows(x) && windows(y)) {
    const fold = (p: string) => p.replace(/\//g, "\\").toLowerCase()
    return fold(x) === fold(y)
  }
  return x === y
}

/** One entry of the allowed executables, as the agent resolved it. */
export interface AllowedExecutable {
  /** As listed in Settings › Terminal. */
  entry: string
  name: string
  /** The file it is (links followed); absent when it cannot be found. */
  path?: string
  status: "available" | "unavailable" | "denied"
  /** Why it never runs (`denied`). */
  denied?: string
  /** The entry is a link (or another spelling) of `path`. */
  link: boolean
  /** An earlier entry that is the same file. */
  duplicateOf?: string
}

/**
 * The allowed executables, each resolved by the agent (`resolve`, which is
 * `resolveTerminalProgram`: the same rule a start applies): its file, links
 * followed; whether it is missing; whether it never runs; and which entries
 * are the same file. Only the listed entries are looked at, never the
 * file system around them.
 */
export async function discoverExecutables(
  entries: string[],
  resolve: (program: string) => Promise<TerminalProgram | undefined>,
): Promise<AllowedExecutable[]> {
  // The agent's effective list: absolute paths only (`allowed_list`).
  const unique = [...new Set(entries.map((entry) => entry.trim()).filter(isAbsolutePath))]
  const resolved = await Promise.all(
    unique.map(async (entry) => {
      try {
        return { entry, program: await resolve(entry) }
      } catch {
        return { entry, program: null }
      }
    }),
  )
  const first: { path: string; entry: string }[] = []
  return resolved.map(({ entry, program }) => {
    if (!program) return { entry, name: programName(entry), status: "unavailable", link: false }
    const duplicateOf = first.find((seen) => samePath(seen.path, program.path))?.entry
    if (duplicateOf === undefined) first.push({ path: program.path, entry })
    return {
      entry,
      name: programName(entry),
      path: displayPath(program.path),
      status: program.denied ? "denied" : program.allowed ? "available" : "unavailable",
      ...(program.denied ? { denied: program.denied } : {}),
      link: !samePath(program.path, entry),
      ...(duplicateOf !== undefined ? { duplicateOf } : {}),
    }
  })
}

/** What a resource of the Program or Working folder is on this computer now. */
export type ResourceResolution =
  | { status: "resolved"; key: string; value: string }
  | { status: "empty" }
  | { status: "noProject" }
  | { status: "roleMissing"; project: Project; role: string }
  | { status: "unbound"; key: string }

/**
 * A resource reference resolved as the agent does when a key is pressed:
 * a role through the active project only (never another project's), then
 * the key's binding on this computer (never another binding).
 */
export function resolveResource(
  value: ParameterValue,
  project: Project | null,
  bindings: MachineResourceBinding[],
): ResourceResolution {
  if (value.type !== "resource") return { status: "empty" }
  let key: string
  if (value.value.type === "projectRole") {
    const role = value.value.role.trim()
    if (role === "") return { status: "empty" }
    if (!project) return { status: "noProject" }
    const assigned = project.resources[role]
    if (!assigned) return { status: "roleMissing", project, role }
    key = assigned
  } else {
    key = value.value.key.trim()
    if (key === "") return { status: "empty" }
  }
  const binding = bindings.find((b) => b.key === key)
  return binding ? { status: "resolved", key, value: binding.value } : { status: "unbound", key }
}

/** The roles the profile's projects assign, for suggestions. */
export function projectRoles(projects: Project[]): string[] {
  return [...new Set(projects.flatMap((p) => Object.keys(p.resources)))].sort()
}

/** What a status of a reference shows in the preview. */
export type PreviewStatus =
  { status: "resolved"; text: string } | { status: "redacted" } | { status: "unresolved" }

/**
 * The items a one-per-line value (or one line of text) runs with, each
 * reference replaced by its value (`status`), sensitive ones by
 * `redacted`. A reference that does not resolve is listed in `unresolved`
 * instead of passing as text that looks valid. A reference alone on its
 * line is the item, without the spaces around it (as the agent renders
 * it); nothing is split on spaces.
 */
export function previewItems(
  value: ParameterValue | undefined,
  lines: boolean,
  status: (reference: string) => PreviewStatus,
  redacted: string,
): { items: string[]; unresolved: string[] } {
  if (!value || (value.type !== "text" && value.type !== "template")) {
    return { items: [], unresolved: [] }
  }
  const unresolved: string[] = []
  const render = (text: string): string => {
    if (value.type === "text") return text
    let out = ""
    let rest = text
    for (;;) {
      const start = rest.indexOf("{{")
      const end = start < 0 ? -1 : rest.indexOf("}}", start + 2)
      if (start < 0 || end < 0) return out + rest
      const reference = rest.slice(start + 2, end).trim()
      const current = status(reference)
      out += rest.slice(0, start)
      if (current.status === "resolved") out += current.text
      else if (current.status === "redacted") out += redacted
      else if (!unresolved.includes(reference)) unresolved.push(reference)
      rest = rest.slice(end + 2)
    }
  }
  const parts = lines
    ? value.value
        .split("\n")
        .map((line) => line.replace(/\r$/, ""))
        .filter((line) => line.trim() !== "")
        .map((line) => (/^\s*\{\{[^{}]*\}\}\s*$/.test(line) ? line.trim() : line))
    : [value.value.trim()].filter((text) => text !== "")
  return { items: parts.map(render), unresolved }
}
