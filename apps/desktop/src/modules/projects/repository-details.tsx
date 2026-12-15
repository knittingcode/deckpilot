// What a repository holds besides its folder (docs/data-model.md,
// "Repositories"): the remote URL typed by hand, the IDE it opens in, the
// working directory and its commands. The checks here only say what to
// fix; deckpilot-core decides on save.
//
// A command runs as a Terminal session (docs/terminal.md) through the same
// request as Terminals › New session: the agent enforces the allowed
// executables, and a program that is not allowed is offered for "Allow and
// start", the user's explicit consent, exactly as there. Nothing runs
// through a shell.

import { open as openDialog } from "@tauri-apps/plugin-dialog"
import { ExternalLink, FileSearch, Play, Plus, Trash2 } from "lucide-react"
import { useId, useState } from "react"
import { toast } from "sonner"

import { FieldError } from "@/components/field-error"
import { Alert, AlertDescription } from "@/components/ui/alert"
import { Button } from "@/components/ui/button"
import { Input } from "@/components/ui/input"
import { Label } from "@/components/ui/label"
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select"
import { Textarea } from "@/components/ui/textarea"
import { useTranslation } from "@/i18n"
import { api } from "@/lib/api"
import { useAppContext } from "@/lib/app-context"
import { failureDetail, failureMessage, toastFailure } from "@/lib/failure"
import type { DetectedIdes, IdeKind, TerminalProgram } from "@/lib/types"
import { TERMINAL_MODULE, refusalReason, withAllowed } from "@/modules/terminal/model"
import { LITERAL_TEXT } from "@/lib/literal-text"

import {
  type CommandRow,
  type IdeRow,
  MAX_COMMANDS,
  IDE_LABEL,
  ideLabel,
  shown,
  commandOf,
  commandProblems,
  ideProblems,
  joined,
  pathProblemText,
  workingDirectoryProblem,
} from "./repositories"

/** The select's value for settings of an IDE kind this version does not know. */
const UNKNOWN = "unknown"

/**
 * The IDE choice: a select, whether the IDE was found on this computer,
 * and (for PhpStorm and VS Code) another program and its arguments.
 * `inherit`: the label of the project's default, offered first; `null` in
 * the project form itself.
 */
export function IdeFields({
  id,
  value,
  onChange,
  detected,
  inherit,
}: {
  id: string
  value: IdeRow
  onChange: (value: IdeRow) => void
  /** `undefined` while it is asked (or when it could not be). */
  detected: DetectedIdes | undefined
  inherit: string | null
}) {
  const { t } = useTranslation()
  const problems = ideProblems(value)
  const own = value.kind === "phpstorm" || value.kind === "vscode" ? value.kind : null
  const found = own && detected ? detected[own] : undefined
  const chooseProgram = async () => {
    try {
      const picked = await openDialog({ directory: false, multiple: false })
      if (typeof picked === "string") onChange({ ...value, executable: picked })
    } catch (e) {
      toast.error(t("workspace:projects.ide.pickFailed"), { description: failureDetail(e) })
    }
  }
  const executableError =
    problems.executable === "relative"
      ? t("workspace:projects.ide.executableRelative")
      : problems.executable === "script"
        ? t("workspace:projects.ide.executableScript")
        : problems.executable === "invalid"
          ? t("workspace:projects.ide.executableInvalid")
          : null
  const kindError = problems.kind ? t("workspace:projects.ide.kindInvalid") : null
  const argsError =
    problems.args === "tooMany"
      ? t("workspace:projects.ide.argsTooMany", { max: 16 })
      : problems.args === "invalid"
        ? t("workspace:projects.args.invalid")
        : null
  return (
    <div className="grid gap-2">
      <div className="grid gap-1">
        <Label htmlFor={`${id}-kind`}>{t("workspace:projects.ide.label")}</Label>
        <div className="flex flex-wrap items-center gap-2">
          <Select
            // An unknown kind has an option of its own, so that choosing
            // any IDE, System default too, replaces it.
            value={value.unknown ? UNKNOWN : value.kind}
            onValueChange={(kind) => {
              if (kind === UNKNOWN) return
              onChange({
                kind: kind as IdeRow["kind"],
                executable: value.executable,
                args: value.args,
              })
            }}
          >
            <SelectTrigger
              id={`${id}-kind`}
              size="sm"
              className="w-56"
              aria-invalid={kindError ? true : undefined}
              aria-describedby={kindError ? `${id}-kind-error` : undefined}
            >
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {inherit !== null && (
                <SelectItem value="project">
                  {t("workspace:projects.ide.inherit", { ide: inherit })}
                </SelectItem>
              )}
              {value.unknown && (
                <SelectItem value={UNKNOWN}>{t("workspace:projects.ide.asSaved")}</SelectItem>
              )}
              {(["system", "phpstorm", "vscode"] as const).map((kind) => (
                <SelectItem key={kind} value={kind}>
                  {t(IDE_LABEL[kind])}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
          {own && found !== undefined && !value.executable.trim() && (
            <span className="text-xs text-muted-foreground" role="status">
              {found
                ? t("workspace:projects.ide.installedAt", { path: found })
                : t("workspace:projects.ide.notFound", { ide: t(IDE_LABEL[own]) })}
            </span>
          )}
          {value.kind === "system" && value.unknown && (
            <span className="text-xs text-muted-foreground" role="note">
              {t("workspace:projects.ide.unknown", { kind: shown(value.unknown.kind) })}
            </span>
          )}
        </div>
        <FieldError id={`${id}-kind-error`} message={kindError} />
      </div>
      {own && (
        <>
          <div className="grid gap-1">
            <Label htmlFor={`${id}-executable`}>{t("workspace:projects.ide.executable")}</Label>
            <div className="flex gap-2">
              <Input
                {...LITERAL_TEXT}
                id={`${id}-executable`}
                value={value.executable}
                className="font-mono"
                placeholder={found ?? undefined}
                aria-invalid={executableError ? true : undefined}
                aria-describedby={`${id}-executable-hint${executableError ? ` ${id}-executable-error` : ""}`}
                onChange={(e) => {
                  onChange({ ...value, executable: e.target.value })
                }}
              />
              <Button
                type="button"
                variant="outline"
                size="sm"
                aria-label={t("workspace:projects.ide.chooseProgramFor", {
                  ide: t(IDE_LABEL[own]),
                })}
                onClick={() => void chooseProgram()}
              >
                <FileSearch /> {t("workspace:projects.ide.chooseProgram")}
              </Button>
            </div>
            <p id={`${id}-executable-hint`} className="text-caption text-muted-foreground">
              {t("workspace:projects.ide.executableHint")}
            </p>
            <FieldError id={`${id}-executable-error`} message={executableError} />
          </div>
          <div className="grid gap-1">
            <Label htmlFor={`${id}-args`}>{t("workspace:projects.ide.args")}</Label>
            <Textarea
              {...LITERAL_TEXT}
              id={`${id}-args`}
              rows={2}
              className="font-mono"
              value={value.args}
              aria-invalid={argsError ? true : undefined}
              aria-describedby={argsError ? `${id}-args-error` : undefined}
              onChange={(e) => {
                onChange({ ...value, args: e.target.value })
              }}
            />
            <FieldError id={`${id}-args-error`} message={argsError} />
          </div>
        </>
      )}
    </div>
  )
}

/** A repository's folder as a command runs in it: `null` when it is not there. */
export interface RunPlace {
  /** The folder on this computer. */
  folder: string | null
  /** The repository's own working directory (relative). */
  workingDirectory: string
  /** For the session title: `PLG · WWW`. */
  title: string
}

/** The commands of a repository: add, edit, remove, and Run as a Terminal session. */
export function CommandsEditor({
  id,
  commands,
  onChange,
  place,
}: {
  id: string
  commands: CommandRow[]
  onChange: (commands: CommandRow[]) => void
  place: RunPlace
}) {
  const { t } = useTranslation()
  const update = (commandId: string, patch: Partial<CommandRow>) => {
    onChange(commands.map((c) => (c.id === commandId ? { ...c, ...patch } : c)))
  }
  return (
    <div className="grid gap-2" role="group" aria-labelledby={`${id}-title`}>
      <div className="flex flex-wrap items-center justify-between gap-2">
        <span className="text-sm font-medium" id={`${id}-title`}>
          {t("workspace:projects.commands.title")}
        </span>
        <Button
          type="button"
          variant="outline"
          size="sm"
          disabled={commands.length >= MAX_COMMANDS}
          title={
            commands.length >= MAX_COMMANDS
              ? t("workspace:projects.commands.tooMany", { max: MAX_COMMANDS })
              : undefined
          }
          onClick={() => {
            onChange([
              ...commands,
              { id: crypto.randomUUID(), name: "", program: "", args: "", workingDirectory: "" },
            ])
          }}
        >
          <Plus /> {t("workspace:projects.commands.add")}
        </Button>
      </div>
      {commands.length === 0 ? (
        <p className="text-xs text-muted-foreground">{t("workspace:projects.commands.empty")}</p>
      ) : (
        <ul className="grid gap-2">
          {commands.map((command, index) => (
            <CommandItem
              key={command.id}
              command={command}
              number={index + 1}
              place={place}
              onChange={(patch) => {
                update(command.id, patch)
              }}
              onRemove={() => {
                onChange(commands.filter((c) => c.id !== command.id))
              }}
            />
          ))}
        </ul>
      )}
    </div>
  )
}

function CommandItem({
  command,
  number,
  place,
  onChange,
  onRemove,
}: {
  command: CommandRow
  number: number
  place: RunPlace
  onChange: (patch: Partial<CommandRow>) => void
  onRemove: () => void
}) {
  const { t } = useTranslation()
  const ids = useId()
  const { modules, setModules } = useAppContext()
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)
  /** The program is not allowed (it can be) or never runs. */
  const [blocked, setBlocked] = useState<TerminalProgram | null>(null)
  const problems = commandProblems(command)
  const label = command.name.trim() || t("workspace:projects.commands.unnamed", { number })
  // Terminal sessions say where they work (not on Windows until sessions
  // are turned on there).
  const unsupported = modules.find((m) => m.id === TERMINAL_MODULE)?.supported === false
  const why = unsupported
    ? t("workspace:projects.commands.unavailable")
    : place.folder === null
      ? t("workspace:projects.commands.needsFolder")
      : workingDirectoryProblem(place.workingDirectory)
        ? t("workspace:projects.commands.fixWorkingFolder")
        : Object.keys(problems).length > 0
          ? t("workspace:projects.commands.fixFirst")
          : null

  const start = async () => {
    if (place.folder === null) return
    const saved = commandOf(command)
    try {
      await api.terminalStart({
        program: saved.program,
        args: saved.args ?? [],
        cwd: joined(place.folder, place.workingDirectory, saved.workingDirectory ?? ""),
        title: `${place.title} · ${saved.name}`,
        size: { cols: 80, rows: 24 },
      })
      setBlocked(null)
      toast.success(t("workspace:projects.commands.started", { name: saved.name }), {
        description: t("workspace:projects.commands.startedHint"),
      })
    } catch (reason: unknown) {
      const refusal = refusalReason(reason)
      if (refusal === "terminal.notAllowed" || refusal === "terminal.denied") {
        // Which file it is, so exactly that file can be allowed.
        try {
          setBlocked(await api.terminalResolveProgram(saved.program))
          return
        } catch {
          // Shown as the start's failure below.
        }
      }
      setError(
        refusal === "terminal.unavailable"
          ? t("workspace:projects.commands.unavailable")
          : failureMessage(
              t("workspace:projects.commands.startFailed", { name: saved.name }),
              reason,
            ),
      )
    }
  }
  const run = () => {
    setBusy(true)
    setError(null)
    setBlocked(null)
    void start().finally(() => {
      setBusy(false)
    })
  }
  /** The user's explicit consent: the file joins the allowed executables. */
  const allowAndStart = async () => {
    if (!blocked || blocked.denied) return
    setBusy(true)
    setError(null)
    try {
      const terminal = modules.find((m) => m.id === TERMINAL_MODULE)
      const updated = await api.setModuleConfig(
        TERMINAL_MODULE,
        withAllowed(terminal?.configValues ?? {}, blocked.path),
      )
      setModules(updated)
      setBlocked(null)
      await start()
    } catch (reason: unknown) {
      setError(failureMessage(t("workspace:projects.commands.allowFailed"), reason))
    } finally {
      setBusy(false)
    }
  }

  const nameError =
    problems.name === "empty"
      ? t("workspace:projects.commands.nameEmpty")
      : problems.name === "tooLong"
        ? t("workspace:projects.repositories.nameTooLong")
        : null
  const programError =
    problems.program === "empty"
      ? t("workspace:projects.commands.programEmpty")
      : problems.program
        ? t("workspace:projects.commands.programInvalid")
        : null
  const argsError =
    problems.args === "tooMany"
      ? t("workspace:projects.commands.argsTooMany", { max: 32 })
      : problems.args === "invalid"
        ? t("workspace:projects.args.invalid")
        : null
  const directoryError = pathProblemText(problems.workingDirectory)
  return (
    <li
      className="grid gap-2 rounded-md border border-dashed p-2"
      aria-label={t("workspace:projects.commands.item", { name: label })}
    >
      <div className="grid grid-cols-[1fr_1fr] gap-2">
        <div className="grid gap-1">
          <Label htmlFor={`${ids}-name`}>{t("workspace:projects.commands.name")}</Label>
          <Input
            id={`${ids}-name`}
            value={command.name}
            placeholder={t("workspace:projects.commands.namePlaceholder")}
            aria-invalid={nameError ? true : undefined}
            aria-describedby={nameError ? `${ids}-name-error` : undefined}
            onChange={(e) => {
              onChange({ name: e.target.value })
            }}
          />
          <FieldError id={`${ids}-name-error`} message={nameError} />
        </div>
        <div className="grid gap-1">
          <Label htmlFor={`${ids}-program`}>{t("workspace:projects.commands.program")}</Label>
          <Input
            {...LITERAL_TEXT}
            id={`${ids}-program`}
            value={command.program}
            className="font-mono"
            placeholder="composer"
            aria-invalid={programError ? true : undefined}
            aria-describedby={programError ? `${ids}-program-error` : undefined}
            onChange={(e) => {
              onChange({ program: e.target.value })
              // An offer to allow is for the program it named only.
              setBlocked(null)
            }}
          />
          <FieldError id={`${ids}-program-error`} message={programError} />
        </div>
      </div>
      <div className="grid grid-cols-[1fr_1fr] gap-2">
        <div className="grid gap-1">
          <Label htmlFor={`${ids}-args`}>{t("workspace:projects.commands.args")}</Label>
          <Textarea
            {...LITERAL_TEXT}
            id={`${ids}-args`}
            rows={2}
            className="font-mono"
            value={command.args}
            aria-invalid={argsError ? true : undefined}
            aria-describedby={argsError ? `${ids}-args-error` : undefined}
            onChange={(e) => {
              onChange({ args: e.target.value })
            }}
          />
          <FieldError id={`${ids}-args-error`} message={argsError} />
        </div>
        <div className="grid content-start gap-1">
          <Label htmlFor={`${ids}-cwd`}>{t("workspace:projects.commands.workingDirectory")}</Label>
          <Input
            {...LITERAL_TEXT}
            id={`${ids}-cwd`}
            value={command.workingDirectory}
            className="font-mono"
            placeholder={place.workingDirectory || "."}
            aria-invalid={directoryError ? true : undefined}
            aria-describedby={directoryError ? `${ids}-cwd-error` : undefined}
            onChange={(e) => {
              onChange({ workingDirectory: e.target.value })
            }}
          />
          <FieldError id={`${ids}-cwd-error`} message={directoryError ? t(directoryError) : null} />
        </div>
      </div>
      <div className="flex flex-wrap items-center gap-2">
        <Button
          type="button"
          size="sm"
          disabled={busy || why !== null}
          title={why ?? undefined}
          aria-describedby={why ? `${ids}-why` : undefined}
          onClick={run}
        >
          <Play /> {t("workspace:projects.commands.run", { name: label })}
        </Button>
        {why && (
          <span id={`${ids}-why`} className="text-xs text-muted-foreground">
            {why}
          </span>
        )}
        <Button
          type="button"
          variant="ghost"
          size="icon-sm"
          className="ml-auto"
          aria-label={t("workspace:projects.commands.remove", { name: label })}
          onClick={onRemove}
        >
          <Trash2 />
        </Button>
      </div>
      {error && (
        <p className="text-xs text-destructive" role="alert">
          {error}
        </p>
      )}
      {blocked?.denied && (
        <Alert variant="destructive">
          <AlertDescription>
            {t("workspace:terminal.denied", { path: blocked.path })}
          </AlertDescription>
        </Alert>
      )}
      {blocked && !blocked.denied && (
        <Alert>
          <AlertDescription className="flex flex-col gap-2">
            <span>{t("workspace:terminal.notAllowed", { path: blocked.path })}</span>
            <span>{t("workspace:terminal.allowExplain")}</span>
            <span>
              <Button
                type="button"
                size="sm"
                disabled={busy}
                onClick={() => {
                  void allowAndStart()
                }}
              >
                {t("workspace:terminal.allowAndStart")}
              </Button>
            </span>
          </AlertDescription>
        </Alert>
      )}
    </li>
  )
}

/** Opens a saved repository in its IDE (`open_repository`). */
export function OpenInIdeButton({
  profileId,
  projectId,
  repositoryId,
  name,
  ide,
  saved,
  className,
}: {
  profileId: string
  projectId: string | null
  repositoryId: string
  name: string
  /** The IDE it opens in as saved, for the label. */
  ide: IdeKind
  /** Whether the repository is saved (it opens as saved). */
  saved: boolean
  className?: string
}) {
  const { t } = useTranslation()
  const [busy, setBusy] = useState(false)
  const ready = projectId !== null && saved
  return (
    <Button
      type="button"
      variant="outline"
      size="sm"
      className={className}
      disabled={!ready || busy}
      title={ready ? undefined : t("workspace:projects.open.needsSave")}
      aria-label={t("workspace:projects.open.label", { name, ide: t(ideLabel(ide)) })}
      onClick={() => {
        if (projectId === null) return
        setBusy(true)
        api
          .openRepository(profileId, projectId, repositoryId)
          .then(
            (opened) => {
              toast.success(
                t("workspace:projects.open.done", {
                  name: opened.repositoryName,
                  ide: t(ideLabel(opened.ide)),
                }),
              )
            },
            (e: unknown) => {
              toastFailure(t("workspace:projects.open.failed", { name }), e)
            },
          )
          .finally(() => {
            setBusy(false)
          })
      }}
    >
      <ExternalLink /> {t("workspace:projects.open.button")}
    </Button>
  )
}
