// The repositories of a project as the project form edits them, and the
// checks it makes before saving (the backend checks the same again).

import type { TranslationKey } from "@/i18n"
import type { RepositoryInput } from "@/lib/api"
import type {
  IdeKind,
  IdeSettings,
  KnownIdeKind,
  Project,
  Repository,
  RepositoryCommand,
} from "@/lib/types"

/** The repository key grammar (`^[a-z][a-z0-9_]{0,31}$`), as the backend checks it. */
export const REPOSITORY_KEY = /^[a-z][a-z0-9_]{0,31}$/
export const MAX_REPOSITORY_NAME = 64
const MAX_DESCRIPTION = 500

/** One repository as the form edits it. */
export interface RepositoryRow {
  /** The stored id, or a new one made here for a repository not saved yet. */
  id: string
  key: string
  name: string
  description: string
  /** The resource key holding its folder; `null` until a new one is saved. */
  resource: string | null
  /** A folder chosen in this form, bound on this computer when it is saved. */
  pendingPath: string | null
  /** The URL of the remote typed by hand (the first without a connection). */
  remoteUrl: string
  ide: IdeRow
  workingDirectory: string
  commands: CommandRow[]
}

/** An IDE choice as the form edits it; `project`: the project's default IDE. */
export interface IdeRow {
  kind: KnownIdeKind | "project"
  executable: string
  /** One argument per line. */
  args: string
  /**
   * Settings of a kind this version does not know, as stored: shown as
   * the system default (which is how they open) and saved back unchanged
   * until another IDE is chosen.
   */
  unknown?: IdeSettings
}

/** One command as the form edits it. */
export interface CommandRow {
  id: string
  name: string
  program: string
  /** One argument per line. */
  args: string
  workingDirectory: string
}

/** Most commands per repository, as the backend allows. */
export const MAX_COMMANDS = 16
const MAX_IDE_ARGS = 16
const MAX_COMMAND_ARGS = 32
const MAX_ARG = 1024
const MAX_PATH = 1024
const MAX_EXECUTABLE = 4096
const MAX_REMOTE_URL = 2048
const MAX_COMMAND_NAME = 64

/**
 * Stored text as shown: without bidirectional and other invisible format
 * characters, so a URL from an imported profile cannot read as another.
 */
export function shown(text: string): string {
  return text.replace(/[\u061c\u200b-\u200f\u202a-\u202e\u2060-\u2069\ufeff]/g, "")
}

/** The remote a user typed by hand: the first one without a connection. */
export function typedRemote(repository: Repository): string {
  const remote = (repository.remotes ?? []).find((r) => !r.connectionId)
  return remote?.remoteUrl ? shown(remote.remoteUrl) : ""
}

export function isKnownIde(kind: IdeKind): kind is KnownIdeKind {
  return kind === "system" || kind === "phpstorm" || kind === "vscode"
}

/** The kind as the page treats it: an unknown one opens like the system default. */
export function knownIde(kind: IdeKind): KnownIdeKind {
  return isKnownIde(kind) ? kind : "system"
}

export function ideRow(settings: IdeSettings | undefined, inherit: boolean): IdeRow {
  if (settings && !isKnownIde(settings.kind)) {
    return { kind: "system", executable: "", args: "", unknown: settings }
  }
  return {
    kind: settings ? knownIde(settings.kind) : inherit ? "project" : "system",
    executable: settings?.executable ?? "",
    args: (settings?.args ?? []).join("\n"),
  }
}

/**
 * Arguments one per line. An empty line is no argument; a line of spaces
 * is one, kept as it is (the core accepts it, and a program may need it).
 */
export function lines(text: string): string[] {
  return text
    .split("\n")
    .map((line) => line.replace(/\r$/, ""))
    .filter((line) => line !== "")
}

/** The remote names a remote typed by hand gets, in order (`TYPED_REMOTE_NAMES`). */
const TYPED_REMOTE_NAMES = ["origin", "upstream", "manual"]

/** The name the remote typed by hand has, or gets when it is saved. */
export function typedRemoteName(remotes: Repository["remotes"]): string {
  const list = remotes ?? []
  const typed = list.find((r) => !r.connectionId)
  if (typed) return typed.name
  return (
    TYPED_REMOTE_NAMES.find((name) => !list.some((r) => r.name === name)) ?? `manual-${list.length}`
  )
}

/** The settings an IDE row saves; `undefined` for the project's default (or the system's). */
export function ideSettings(row: IdeRow): IdeSettings | undefined {
  if (row.kind === "project") return undefined
  if (row.kind === "system" && row.unknown) return row.unknown
  const executable = row.kind === "system" ? "" : row.executable.trim()
  const args = row.kind === "system" ? [] : lines(row.args)
  return {
    kind: row.kind,
    ...(executable ? { executable } : {}),
    ...(args.length > 0 ? { args } : {}),
  }
}

/** The rows of `project` (with the repository its role stands for, as shown). */
export function repositoryRows(project: Project | null): RepositoryRow[] {
  return (project?.repositories ?? []).map((r) => ({
    id: r.id,
    key: r.key,
    name: r.name,
    description: r.description ?? "",
    resource: r.resource,
    pendingPath: null,
    remoteUrl: typedRemote(r),
    ide: ideRow(r.ide, true),
    workingDirectory: r.workingDirectory ?? "",
    commands: (r.commands ?? []).map((c) => ({
      id: c.id,
      name: c.name,
      program: c.program,
      args: (c.args ?? []).join("\n"),
      workingDirectory: c.workingDirectory ?? "",
    })),
  }))
}

/** A new repository's row, for a folder chosen in the form. */
export function newRow(key: string, name: string, pendingPath: string): RepositoryRow {
  return {
    id: crypto.randomUUID(),
    key,
    name,
    description: "",
    resource: null,
    pendingPath,
    remoteUrl: "",
    ide: { kind: "project", executable: "", args: "" },
    workingDirectory: "",
    commands: [],
  }
}

export function commandOf(row: CommandRow): RepositoryCommand {
  const args = lines(row.args)
  const workingDirectory = row.workingDirectory.trim()
  return {
    id: row.id,
    name: row.name.trim(),
    program: row.program.trim(),
    ...(args.length > 0 ? { args } : {}),
    ...(workingDirectory ? { workingDirectory } : {}),
  }
}

/**
 * What the form saves for `row`. `saved` is the row as it was loaded: the
 * typed remote is sent only when it changed, so a save never touches
 * remotes the form did not edit.
 */
export function repositoryInput(row: RepositoryRow, saved?: RepositoryRow): RepositoryInput {
  const description = row.description.trim()
  const remoteUrl = row.remoteUrl.trim()
  const ide = ideSettings(row.ide)
  const workingDirectory = row.workingDirectory.trim()
  return {
    id: row.id,
    key: row.key.trim(),
    name: row.name.trim(),
    ...(row.resource ? { resource: row.resource } : {}),
    ...(description ? { description } : {}),
    ...(remoteUrl !== (saved?.remoteUrl.trim() ?? "") ? { remoteUrl } : {}),
    ...(ide ? { ide } : {}),
    ...(workingDirectory ? { workingDirectory } : {}),
    ...(row.commands.length > 0 ? { commands: row.commands.map(commandOf) } : {}),
  }
}

/** A key from a folder name: lowercase ASCII, `_` between words, unique among `taken`. */
export function proposeKey(folder: string, taken: string[]): string {
  let base = folder
    .normalize("NFD")
    .replace(/[\u0300-\u036f]/g, "")
    // Letters NFD does not take apart.
    .replace(/[łŁ]/g, "l")
    .replace(/[đĐ]/g, "d")
    .replace(/[øØ]/g, "o")
    .replace(/ß/g, "ss")
    .replace(/[æÆ]/g, "ae")
    .replace(/[œŒ]/g, "oe")
    .toLowerCase()
    .replace(/[^a-z0-9_]+/g, "_")
    .replace(/^_+|_+$/g, "")
  if (!/^[a-z]/.test(base)) base = `repo_${base}`.replace(/_+$/, "")
  base = base.slice(0, 32).replace(/_+$/, "")
  if (!taken.includes(base)) return base
  for (let n = 2; ; n += 1) {
    const suffix = `_${n}`
    const candidate = `${base.slice(0, 32 - suffix.length)}${suffix}`
    if (!taken.includes(candidate)) return candidate
  }
}

// The checks below mirror deckpilot-core's (`project::repository`,
// `ide`), which decide on save; here they only say what to fix, inline.

const CONTROL = /\p{Cc}/u

/** Why `value` is not a remote URL the backend takes, or `null`. */
export function remoteUrlProblem(value: string): "tooLong" | "invalid" | null {
  if (value === "") return null
  if (Array.from(value).length > MAX_REMOTE_URL) return "tooLong"
  if (/\s/u.test(value) || CONTROL.test(value) || /[?#]/.test(value)) return "invalid"
  const scheme = /^(https|http|ssh|git):\/\//.exec(value)?.[1]
  if (scheme) {
    let url: URL
    try {
      url = new URL(value)
    } catch {
      return "invalid"
    }
    // A user name only for SSH (`git@`), where it is not a secret.
    if (!url.hostname || url.password || (url.username && scheme !== "ssh")) return "invalid"
    return null
  }
  // scp-like: `user@host:path`.
  return /^[A-Za-z0-9._-]+@[A-Za-z0-9._-]+:[^/]/.test(value) ? null : "invalid"
}

/** Whether `path` is absolute here or on Windows (`/…`, `C:\…`, `\\server\…`). */
export function isAbsolutePath(path: string): boolean {
  return path.startsWith("/") || /^[A-Za-z]:[\\/]/.test(path) || path.startsWith("\\\\")
}

export type PathProblem = "absolute" | "parent" | "invalid" | "tooLong"

/**
 * Why `value` is not a working directory, or `null`: relative to the
 * repository folder, `/` between folders, no `..`, `.` or empty parts, no
 * part ending in `.` or a space, no `\`, `:` or control characters
 * (`ide::check_working_directory`).
 */
export function workingDirectoryProblem(value: string): PathProblem | null {
  if (value === "") return null
  if (Array.from(value).length > MAX_PATH) return "tooLong"
  if (isAbsolutePath(value) || /^[A-Za-z]:/.test(value)) return "absolute"
  const parts = value.split("/")
  if (parts.includes("..")) return "parent"
  if (
    /[\\:]/.test(value) ||
    CONTROL.test(value) ||
    parts.some((p) => p === "" || p.endsWith(".") || p.endsWith(" "))
  ) {
    return "invalid"
  }
  return null
}

/** Why argument lines cannot be saved, or `null`. */
export function argsProblem(text: string, max: number): "tooMany" | "invalid" | null {
  const args = lines(text)
  if (args.length > max) return "tooMany"
  if (args.some((a) => Array.from(a).length > MAX_ARG || CONTROL.test(a))) return "invalid"
  return null
}

/** Why `value` is not an executable override, or `null`. */
export function executableProblem(value: string): "relative" | "script" | "invalid" | null {
  if (value === "") return null
  if (Array.from(value).length > MAX_EXECUTABLE || CONTROL.test(value)) return "invalid"
  if (!isAbsolutePath(value)) return "relative"
  // cmd.exe would parse a batch file's arguments again (the core refuses it).
  // (Windows drops trailing dots and spaces from a file name.)
  if (/\.(bat|cmd)[. ]*$/i.test(value)) return "script"
  return null
}

export interface IdeProblems {
  /** An unknown kind that cannot be saved back (`IdeSettingsError::InvalidKind`). */
  kind?: "invalid"
  executable?: ReturnType<typeof executableProblem> & string
  args?: ReturnType<typeof argsProblem> & string
}

/** Longest unknown IDE kind name the core saves (`MAX_IDE_KIND_CHARS`). */
const MAX_IDE_KIND = 64

export function ideProblems(ide: IdeRow): IdeProblems {
  if (ide.unknown) {
    const name = ide.unknown.kind
    const length = Array.from(name).length
    return length === 0 || length > MAX_IDE_KIND || CONTROL.test(name) ? { kind: "invalid" } : {}
  }
  if (ide.kind === "project" || ide.kind === "system") return {}
  const problems: IdeProblems = {}
  const executable = executableProblem(ide.executable.trim())
  if (executable) problems.executable = executable
  const args = argsProblem(ide.args, MAX_IDE_ARGS)
  if (args) problems.args = args
  return problems
}

export interface CommandProblems {
  name?: "empty" | "tooLong"
  program?: "empty" | "tooLong" | "invalid"
  args?: "tooMany" | "invalid"
  workingDirectory?: PathProblem
}

export function commandProblems(command: CommandRow): CommandProblems {
  const problems: CommandProblems = {}
  const name = Array.from(command.name.trim()).length
  if (name === 0) problems.name = "empty"
  else if (name > MAX_COMMAND_NAME) problems.name = "tooLong"
  const program = command.program.trim()
  if (!program) problems.program = "empty"
  else if (Array.from(program).length > MAX_PATH) problems.program = "tooLong"
  else if (CONTROL.test(program)) problems.program = "invalid"
  const args = argsProblem(command.args, MAX_COMMAND_ARGS)
  if (args) problems.args = args
  const directory = workingDirectoryProblem(command.workingDirectory.trim())
  if (directory) problems.workingDirectory = directory
  return problems
}

/** Why a row cannot be saved as it is, per field; empty when it can. */
export function rowProblems(
  rows: RepositoryRow[],
  index: number,
): {
  key?: "invalid" | "duplicate"
  name?: "tooLong"
  description?: "tooLong"
  remoteUrl?: "tooLong" | "invalid"
  ide?: IdeProblems
  workingDirectory?: PathProblem
  commands?: true
} {
  const row = rows[index]
  if (!row) return {}
  const problems: ReturnType<typeof rowProblems> = {}
  const remote = remoteUrlProblem(row.remoteUrl.trim())
  if (remote) problems.remoteUrl = remote
  const ide = ideProblems(row.ide)
  if (Object.keys(ide).length > 0) problems.ide = ide
  const directory = workingDirectoryProblem(row.workingDirectory.trim())
  if (directory) problems.workingDirectory = directory
  if (
    row.commands.length > MAX_COMMANDS ||
    row.commands.some((c) => Object.keys(commandProblems(c)).length > 0)
  ) {
    problems.commands = true
  }
  const key = row.key.trim()
  if (!REPOSITORY_KEY.test(key)) problems.key = "invalid"
  else if (rows.some((other, i) => i !== index && other.key.trim() === key)) {
    problems.key = "duplicate"
  }
  if (Array.from(row.name.trim()).length > MAX_REPOSITORY_NAME) problems.name = "tooLong"
  if (Array.from(row.description.trim()).length > MAX_DESCRIPTION) problems.description = "tooLong"
  return problems
}

/** Whether every row can be saved. */
export function rowsValid(rows: RepositoryRow[]): boolean {
  return rows.every((_, index) => Object.keys(rowProblems(rows, index)).length === 0)
}

export const IDE_LABEL: Record<KnownIdeKind, TranslationKey> = {
  system: "workspace:projects.ide.system",
  phpstorm: "workspace:projects.ide.phpstorm",
  vscode: "workspace:projects.ide.vscode",
}

/** The label of `kind`; an unknown kind is labelled as what it opens like. */
export function ideLabel(kind: IdeKind): TranslationKey {
  return IDE_LABEL[knownIde(kind)]
}

const PATH_PROBLEM: Record<PathProblem, TranslationKey> = {
  absolute: "workspace:projects.workingDirectory.absolute",
  parent: "workspace:projects.workingDirectory.parent",
  invalid: "workspace:projects.workingDirectory.invalid",
  tooLong: "workspace:projects.workingDirectory.tooLong",
}

export function pathProblemText(problem: PathProblem | null | undefined): TranslationKey | null {
  return problem ? PATH_PROBLEM[problem] : null
}

/** Joins `folder` and relative `/`-separated parts (macOS and Linux only). */
export function joined(folder: string, ...parts: string[]): string {
  const rest = parts
    .flatMap((p) => p.split("/"))
    .filter((p) => p !== "" && p !== ".")
    .join("/")
  if (!rest) return folder
  return `${folder.replace(/\/+$/, "")}/${rest}`
}
