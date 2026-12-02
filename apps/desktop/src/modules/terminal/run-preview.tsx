// The effective command of a “Run in terminal” action in its editor
// (docs/terminal.md, "Program modes"): the program the chosen mode
// resolves to, each argument whole, the working folder and whether the
// program may run, for the active project. Sensitive values are hidden;
// a reference without a value shows as an error, never as text that looks
// like a valid argument.

import { useContext } from "react"

import { type TranslationKey, useTranslation } from "@/i18n"
import { AppContext } from "@/lib/app-context"
import { useReferencePreviews } from "@/components/variable-picker/use-variables"
import { useVariableScope } from "@/components/variable-picker/scope"
import type { ParameterValue, ReferenceStatus } from "@/lib/types"
import { formatValue, templateReferences } from "@/lib/variables"

import { TERMINAL_MODULE } from "./model"
import { useProgramCheck, useTerminalPlace } from "./program-field"
import { type PreviewStatus, displayPath, previewItems, resolveResource } from "./program-modes"

/** The module setting that lets keys start sessions (`allowSessions`). */
const ALLOW_SESSIONS = "allowSessions"

const TEXT_KIND = { type: "text", multiline: true } as const

const PERMISSION_LABELS = {
  allowed: "workspace:terminal.programModes.preview.permissions.allowed",
  notAllowed: "workspace:terminal.programModes.preview.permissions.notAllowed",
  denied: "workspace:terminal.programModes.preview.permissions.denied",
  notFound: "workspace:terminal.programModes.preview.permissions.notFound",
  unknown: "workspace:terminal.programModes.preview.permissions.unknown",
} as const satisfies Record<string, TranslationKey>
/** Without a profile nothing is previewed. */
const NO_SCOPE = { context: { profile: "" }, names: {}, live: false, stepOutputs: [] }

function toPreview(status: ReferenceStatus | undefined): PreviewStatus {
  if (status?.status === "resolved") return { status: "resolved", text: formatValue(status.value) }
  if (status?.status === "redacted") return { status: "redacted" }
  return { status: "unresolved" }
}

function referencesOf(value: ParameterValue | undefined): string[] {
  return value?.type === "template" ? templateReferences(value.value).references : []
}

export function TerminalRunPreview({ values }: { values: Record<string, ParameterValue> }) {
  const { t } = useTranslation()
  const scope = useVariableScope()
  const place = useTerminalPlace()
  const command = values.command
  const fromCommand =
    (command?.type === "text" || command?.type === "template") && command.value.trim() !== ""
  const program = values.program
  const folder = values.workingDirectory
  const references = [
    ...new Set(
      [command, program, values.arguments, folder].flatMap((value) => referencesOf(value)),
    ),
  ]
  const previews = useReferencePreviews(
    scope ?? NO_SCOPE,
    references.map((reference) => ({ reference, expected: TEXT_KIND })),
    Boolean(scope),
  )
  const status = (reference: string) => toPreview(previews.status(reference))
  const redacted = t("workspace:terminal.programModes.preview.redacted")
  const unresolved: string[] = []
  const collect = (part: { items: string[]; unresolved: string[] }) => {
    for (const reference of part.unresolved) {
      if (!unresolved.includes(reference)) unresolved.push(reference)
    }
    return part.items
  }

  const live = Boolean(scope?.live)
  const loading = previews.loading && references.length > 0
  /** References already reported in the Program or Working folder row. */
  const inRows = new Set<string>()
  /** A path from variables that does not resolve here (or cannot be asked yet). */
  const pending = (unresolvedHere: string[]): Note => {
    for (const reference of unresolvedHere) inRows.add(reference)
    return live && !loading
      ? {
          tone: "error",
          text: t("workspace:terminal.programModes.preview.unresolved", {
            reference: `{{ ${unresolvedHere[0] ?? ""} }}`,
          }),
        }
      : { tone: "muted", text: t("workspace:terminal.programModes.preview.fromVariables") }
  }
  let programText: string | null = null
  let programProblem: string | null = null
  let programNote: Note | null = null
  let args: string[]
  if (fromCommand) {
    const items = collect(previewItems(command, true, status, redacted))
    programText = items[0] ?? null
    args = items.slice(1)
  } else {
    args = collect(previewItems(values.arguments, true, status, redacted))
    if (program?.type === "text" || program?.type === "template") {
      const part = previewItems(program, false, status, redacted)
      collect(part)
      if (part.unresolved.length > 0) programNote = pending(part.unresolved)
      else programText = part.items[0] ?? null
    } else if (program?.type === "resource" && place) {
      const resolution = resolveResource(program, place.project, place.bindings)
      if (resolution.status === "resolved") programText = resolution.value
      else if (resolution.status === "noProject")
        programProblem = t("workspace:terminal.programModes.status.noProject")
      else if (resolution.status === "roleMissing")
        programProblem = t("workspace:terminal.programModes.status.roleMissing", {
          project: resolution.project.key,
          role: resolution.role,
        })
      else if (resolution.status === "unbound")
        programProblem = t("workspace:terminal.programModes.status.unbound", {
          key: resolution.key,
        })
    }
  }
  let folderText: string | null = null
  let folderProblem: string | null = null
  let folderNote: Note | null = null
  if (folder?.type === "text" || folder?.type === "template") {
    const part = previewItems(folder, false, status, redacted)
    collect(part)
    // Never shown as the home folder: the run would fail instead.
    if (part.unresolved.length > 0) folderNote = pending(part.unresolved)
    else folderText = part.items[0] ?? null
  } else if (folder?.type === "resource" && place) {
    const resolution = resolveResource(folder, place.project, place.bindings)
    if (resolution.status === "resolved") folderText = resolution.value
    else if (resolution.status === "noProject")
      folderProblem = t("workspace:terminal.programModes.status.noProject")
    else if (resolution.status === "roleMissing")
      folderProblem = t("workspace:terminal.programModes.status.roleMissing", {
        project: resolution.project.key,
        role: resolution.role,
      })
    else if (resolution.status === "unbound")
      folderProblem = t("workspace:terminal.programModes.status.unbound", { key: resolution.key })
  }
  // A program with a hidden or missing part is not checked: its file is
  // not known here.
  const checkable =
    programText !== null && unresolved.length === 0 && !programText.includes(redacted)
  const check = useProgramCheck(checkable ? programText : null)
  const permission =
    check === null
      ? null
      : check.status === "checked"
        ? check.program.denied
          ? "denied"
          : check.program.allowed
            ? "allowed"
            : "notAllowed"
        : check.status === "notFound"
          ? "notFound"
          : check.status === "checking"
            ? null
            : "unknown"
  // Keys start sessions only once allowed on this computer.
  const terminal = useContext(AppContext)?.modules.find((m) => m.id === TERMINAL_MODULE)
  const allowSessions = terminal?.configValues[ALLOW_SESSIONS]
  const sessionsOff =
    terminal !== undefined && !(allowSessions?.type === "boolean" && allowSessions.value)

  return (
    <section
      className="grid gap-2 rounded-md border p-3 text-sm"
      aria-label={t("workspace:terminal.programModes.preview.title")}
      data-slot="terminal-run-preview"
    >
      <h3 className="text-xs font-medium text-muted-foreground">
        {t("workspace:terminal.programModes.preview.title")}
      </h3>
      <dl className="grid gap-1.5">
        <Row label={t("workspace:terminal.programModes.preview.program")}>
          {programProblem ? (
            <span className="text-destructive">{programProblem}</span>
          ) : programNote ? (
            <NoteText note={programNote} />
          ) : programText ? (
            <code className="break-all" data-testid="preview-program">
              {check?.status === "checked" ? displayPath(check.program.path) : programText}
            </code>
          ) : (
            <span className="text-muted-foreground">
              {t("workspace:terminal.programModes.preview.notSet")}
            </span>
          )}
        </Row>
        <Row label={t("workspace:terminal.programModes.preview.arguments")}>
          {args.length === 0 ? (
            <span className="text-muted-foreground">
              {t("workspace:terminal.programModes.preview.noArguments")}
            </span>
          ) : (
            <ol className="grid gap-0.5" data-testid="preview-arguments">
              {args.map((arg, index) => (
                // One argument per row: its spaces stay inside it.
                <li key={index}>
                  <code className="break-all whitespace-pre-wrap">{arg}</code>
                </li>
              ))}
            </ol>
          )}
        </Row>
        <Row label={t("workspace:terminal.programModes.preview.folder")}>
          {folderProblem ? (
            <span className="text-destructive">{folderProblem}</span>
          ) : folderNote ? (
            <NoteText note={folderNote} />
          ) : folderText ? (
            <code className="break-all">{folderText}</code>
          ) : (
            <span className="text-muted-foreground">
              {t("workspace:terminal.programModes.preview.home")}
            </span>
          )}
        </Row>
        {permission && (
          <Row label={t("workspace:terminal.programModes.preview.permission")}>
            <span
              className={permission === "allowed" ? "text-success" : "text-destructive"}
              data-permission={permission}
            >
              {t(PERMISSION_LABELS[permission])}
            </span>
          </Row>
        )}
      </dl>
      {!loading &&
        scope?.live &&
        unresolved
          .filter((reference) => !inRows.has(reference))
          .map((reference) => (
            <p key={reference} className="text-xs text-destructive" role="alert">
              {t("workspace:terminal.programModes.preview.unresolved", {
                reference: `{{ ${reference} }}`,
              })}
            </p>
          ))}
      {sessionsOff && (
        <p className="text-xs text-destructive" role="alert">
          {t("workspace:terminal.programModes.preview.sessionsOff")}
        </p>
      )}
      {place?.project && (
        <p className="text-xs text-muted-foreground">
          {t("workspace:terminal.programModes.preview.projectNote", {
            project: place.project.key,
          })}
        </p>
      )}
    </section>
  )
}

interface Note {
  tone: "error" | "muted"
  text: string
}

function NoteText({ note }: { note: Note }) {
  return (
    <span className={note.tone === "error" ? "text-destructive" : "text-muted-foreground"}>
      {note.text}
    </span>
  )
}

function Row({ label, children }: { label: string; children: React.ReactNode }) {
  return (
    <div className="grid grid-cols-[8rem_1fr] gap-2 max-sm:grid-cols-1">
      <dt className="text-xs text-muted-foreground">{label}</dt>
      <dd className="min-w-0">{children}</dd>
    </div>
  )
}
