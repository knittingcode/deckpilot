// The Program and Working folder of “Run in terminal” (docs/terminal.md,
// "Program modes"): a mode selector (System program, Active project
// resource, Fixed resource) and the control of the chosen mode, with what it
// resolves to on this computer now and whether it may run.

import { open as openDialog } from "@tauri-apps/plugin-dialog"
import { ChevronsUpDown, FolderOpen } from "lucide-react"
import { type ReactNode, useContext, useEffect, useId, useRef, useState } from "react"
import { toast } from "sonner"

import { ConfirmDialog } from "@/components/confirm-dialog"
import { Badge } from "@/components/ui/badge"
import { Button } from "@/components/ui/button"
import {
  Command,
  CommandEmpty,
  CommandGroup,
  CommandInput,
  CommandItem,
  CommandList,
} from "@/components/ui/command"
import { Input } from "@/components/ui/input"
import { Popover, PopoverContent, PopoverTrigger } from "@/components/ui/popover"
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select"
import { type TranslationKey, useTranslation } from "@/i18n"
import { api } from "@/lib/api"
import { AppContext } from "@/lib/app-context"
import { failureDetail } from "@/lib/failure"
import type { MachineResourceBinding, ParameterValue, Project, TerminalProgram } from "@/lib/types"
import { LITERAL_TEXT } from "@/lib/literal-text"

import { ALLOWED_EXECUTABLES, TERMINAL_MODULE, settingLines, withAllowed } from "./model"
import {
  type AllowedExecutable,
  PROGRAM_MODES,
  type ProgramMode,
  discoverExecutables,
  displayPath,
  hasHiddenCharacters,
  programMode,
  projectRoles,
  resolveResource,
  switchMode,
} from "./program-modes"

const PROGRAM_MODE_LABELS = {
  system: "workspace:terminal.programModes.modes.system",
  projectResource: "workspace:terminal.programModes.modes.projectResource",
  fixedResource: "workspace:terminal.programModes.modes.fixedResource",
} as const satisfies Record<ProgramMode, TranslationKey>

const FOLDER_MODE_LABELS = {
  system: "workspace:terminal.programModes.folderModes.system",
  projectResource: "workspace:terminal.programModes.folderModes.projectResource",
  fixedResource: "workspace:terminal.programModes.folderModes.fixedResource",
} as const satisfies Record<ProgramMode, TranslationKey>

/** This computer's resource bindings and the editing profile's active project. */
export interface TerminalPlace {
  bindings: MachineResourceBinding[]
  project: Project | null
  projects: Project[]
}

/** Loads the bindings and the active project once per field. */
export function useTerminalPlace(): TerminalPlace | null {
  // Outside the app (some editors' tests) there is no profile to read.
  const app = useContext(AppContext)
  const profileId = app?.editingProfileId ?? null
  const revision = app?.revision ?? 0
  const [place, setPlace] = useState<TerminalPlace | null>(null)
  useEffect(() => {
    let cancelled = false
    void Promise.all([
      // Without an answer (no agent, an older one): nothing resolved.
      api
        .getMachineConfig()
        .then((config) => config.bindings)
        .catch(() => [] as MachineResourceBinding[]),
      profileId
        ? api
            .getProfile(profileId)
            .then((view) => ({
              projects: view.profile.projects,
              project: view.profile.projects.find((p) => p.id === view.activeProjectId) ?? null,
            }))
            .catch(() => ({ projects: [] as Project[], project: null }))
        : Promise.resolve({ projects: [] as Project[], project: null }),
    ]).then(([bindings, profile]) => {
      if (!cancelled) setPlace({ bindings, ...profile })
    })
    return () => {
      cancelled = true
    }
  }, [profileId, revision])
  return place
}

/** The terminal module's allowed executables, as listed in its settings. */
function useAllowedEntries(): string[] {
  const modules = useContext(AppContext)?.modules ?? []
  return settingLines(
    modules.find((m) => m.id === TERMINAL_MODULE)?.configValues ?? {},
    ALLOWED_EXECUTABLES,
  )
}

/** The allowed executables of Settings › Terminal, as the agent resolves them. */
export function useAllowedExecutables(): AllowedExecutable[] | null {
  const entries = useAllowedEntries()
  const key = entries.join("\n")
  const [found, setFound] = useState<{ key: string; list: AllowedExecutable[] } | null>(null)
  useEffect(() => {
    let cancelled = false
    void discoverExecutables(key.split("\n"), (program) =>
      api.terminalResolveProgram(program),
    ).then((list) => {
      if (!cancelled) setFound({ key, list })
    })
    return () => {
      cancelled = true
    }
  }, [key])
  return found?.key === key ? found.list : null
}

/** What the agent says about a program value now (`resolveTerminalProgram`). */
export type ProgramCheck =
  | { status: "checking" }
  | { status: "variable" }
  | { status: "notFound" }
  | { status: "unknown" }
  | { status: "checked"; program: TerminalProgram }

/** The agent's verdict on `program` (a path or a name), refreshed as it changes. */
export function useProgramCheck(program: string | null, template = false): ProgramCheck | null {
  // A change of the allowed executables changes the verdict.
  const allowed = useAllowedEntries().join("\n")
  const value = program?.trim() ?? ""
  const key = `${value}|${allowed}`
  const [check, setCheck] = useState<{ key: string; check: ProgramCheck } | null>(null)
  useEffect(() => {
    if (value === "" || template) return
    let cancelled = false
    const timer = setTimeout(() => {
      api.terminalResolveProgram(value).then(
        (resolved: TerminalProgram | undefined) => {
          if (cancelled) return
          setCheck({
            key,
            check: resolved ? { status: "checked", program: resolved } : { status: "unknown" },
          })
        },
        (error: unknown) => {
          const reason = (error as { params?: { reason?: unknown } } | null)?.params?.reason
          if (!cancelled) {
            setCheck({
              key,
              check: {
                status: reason === "terminal.programNotFound" ? "notFound" : "unknown",
              },
            })
          }
        },
      )
    }, 250)
    return () => {
      cancelled = true
      clearTimeout(timer)
    }
  }, [key, value, template])
  if (value === "") return null
  if (template) return { status: "variable" }
  return check?.key === key ? check.check : { status: "checking" }
}

/**
 * The Program or Working folder of “Run in terminal”. `folder` draws the
 * Working folder (a folder, no permission); `textControl` draws the path
 * of the System program mode (the editor's text control, which takes
 * `{{ … }}` variables).
 */
export function LocalResourceField({
  id,
  label,
  folder,
  value,
  onChange,
  textControl,
  picker,
}: {
  id: string
  label: string
  folder: boolean
  value: ParameterValue
  onChange: (value: ParameterValue) => void
  textControl: (value: { type: "text" | "template"; value: string }) => ReactNode
  /** Picks a resource variable instead (the resource modes). */
  picker?: ReactNode
}) {
  const { t } = useTranslation()
  const mode = programMode(value) ?? "system"
  // What each mode held in this editor, so switching back restores it.
  const remembered = useRef<Partial<Record<ProgramMode, ParameterValue>>>({})
  useEffect(() => {
    remembered.current[mode] = value
  }, [mode, value])
  const place = useTerminalPlace()
  const listId = useId()
  const modeLabels = folder ? FOLDER_MODE_LABELS : PROGRAM_MODE_LABELS
  return (
    <div className="grid min-w-0 gap-2" data-slot="terminal-program" data-mode={mode}>
      <div className="flex min-w-0 flex-wrap items-center gap-1">
        <Select
          value={mode}
          onValueChange={(next) => {
            onChange(switchMode(next as ProgramMode, remembered.current))
          }}
        >
          <SelectTrigger
            aria-label={t(
              folder
                ? "workspace:terminal.programModes.folderModeLabel"
                : "workspace:terminal.programModes.modeLabel",
            )}
            className="w-64 max-w-full"
          >
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {PROGRAM_MODES.map((option) => (
              <SelectItem key={option} value={option}>
                {t(modeLabels[option])}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
        {value.type === "resource" && picker}
      </div>
      {(value.type === "text" || value.type === "template") && (
        <SystemMode
          id={id}
          label={label}
          folder={folder}
          value={value}
          onChange={onChange}
          textControl={textControl}
        />
      )}
      {value.type === "resource" && value.value.type === "projectRole" && (
        <div className="grid gap-1">
          <Input
            {...LITERAL_TEXT}
            id={id}
            aria-label={t("workspace:terminal.programModes.role")}
            value={value.value.role}
            list={`${listId}-roles`}
            placeholder={t("workspace:terminal.programModes.rolePlaceholder")}
            onChange={(e) => {
              onChange({ type: "resource", value: { type: "projectRole", role: e.target.value } })
            }}
          />
          <datalist id={`${listId}-roles`}>
            {projectRoles(place?.projects ?? []).map((role) => (
              <option key={role} value={role} />
            ))}
          </datalist>
          <p className="text-xs text-muted-foreground">
            {t("workspace:terminal.programModes.roleHint")}
          </p>
          <ResourceStatus folder={folder} value={value} place={place} />
        </div>
      )}
      {value.type === "resource" && value.value.type === "fixed" && (
        <div className="grid gap-1">
          <Input
            {...LITERAL_TEXT}
            id={id}
            aria-label={t("workspace:terminal.programModes.key")}
            value={value.value.key}
            list={`${listId}-keys`}
            placeholder={t("workspace:terminal.programModes.keyPlaceholder")}
            onChange={(e) => {
              onChange({ type: "resource", value: { type: "fixed", key: e.target.value } })
            }}
          />
          <datalist id={`${listId}-keys`}>
            {(place?.bindings ?? [])
              .filter((b) => (folder ? b.kind === "directory" : b.kind !== "directory"))
              .map((binding) => (
                <option key={binding.key} value={binding.key}>
                  {binding.value}
                </option>
              ))}
          </datalist>
          <p className="text-xs text-muted-foreground">
            {t("workspace:terminal.programModes.keyHint")}
          </p>
          <ResourceStatus folder={folder} value={value} place={place} />
        </div>
      )}
    </div>
  )
}

function SystemMode({
  id,
  label,
  folder,
  value,
  onChange,
  textControl,
}: {
  id: string
  label: string
  folder: boolean
  value: { type: "text" | "template"; value: string }
  onChange: (value: ParameterValue) => void
  textControl: (value: { type: "text" | "template"; value: string }) => ReactNode
}) {
  const { t } = useTranslation()
  const browse = async () => {
    try {
      const picked = await openDialog({ directory: folder, multiple: false })
      if (typeof picked === "string") onChange({ type: "text", value: picked })
    } catch (e) {
      toast.error(t("actions:system.picker.failed"), { description: failureDetail(e) })
    }
  }
  return (
    <div className="grid gap-1.5">
      <div className="flex min-w-0 flex-wrap items-center gap-2">
        {!folder && (
          <AllowedPicker
            label={label}
            onPick={(entry) => {
              onChange({ type: "text", value: entry })
            }}
          />
        )}
        <Button type="button" variant="outline" size="sm" onClick={() => void browse()}>
          <FolderOpen aria-hidden />
          {folder
            ? t("workspace:terminal.programModes.browseFolder")
            : t("workspace:terminal.programModes.browse")}
        </Button>
      </div>
      <div id={`${id}-path`} className="min-w-0">
        {textControl(value)}
      </div>
      <p className="text-xs text-muted-foreground">
        {folder
          ? t("workspace:terminal.programModes.folderHint", {
              example: "{{ projects.current.repositories.www.path }}",
            })
          : t("workspace:terminal.programModes.programHint")}
      </p>
      {!folder && <ProgramStatus program={value.value} template={value.type === "template"} />}
    </div>
  )
}

/** The searchable list of the allowed executables, with where each one is. */
function AllowedPicker({ label, onPick }: { label: string; onPick: (entry: string) => void }) {
  const { t } = useTranslation()
  const [open, setOpen] = useState(false)
  const executables = useAllowedExecutables()
  const title = t("workspace:terminal.programModes.choose")
  return (
    <Popover open={open} onOpenChange={setOpen}>
      <PopoverTrigger asChild>
        <Button
          type="button"
          variant="outline"
          size="sm"
          role="combobox"
          aria-label={`${title} (${label})`}
          aria-expanded={open}
          className="justify-between font-normal"
        >
          {title}
          <ChevronsUpDown className="opacity-50" aria-hidden />
        </Button>
      </PopoverTrigger>
      <PopoverContent className="w-96 max-w-[calc(100vw-2rem)] p-0" align="start">
        <Command>
          <CommandInput
            placeholder={t("workspace:terminal.programModes.search")}
            aria-label={t("workspace:terminal.programModes.search")}
          />
          <CommandList>
            {executables === null ? (
              <p className="p-3 text-sm text-muted-foreground" role="status">
                {t("workspace:terminal.programModes.loading")}
              </p>
            ) : executables.length === 0 ? (
              <p className="p-3 text-sm text-muted-foreground" role="status">
                {t("workspace:terminal.programModes.noneAllowed")}
              </p>
            ) : (
              <>
                <CommandEmpty>{t("workspace:terminal.programModes.noMatches")}</CommandEmpty>
                <CommandGroup heading={t("workspace:terminal.programModes.allowed")}>
                  {executables.map((executable) => (
                    <CommandItem
                      key={executable.entry}
                      value={`${executable.name} ${executable.entry} ${executable.path ?? ""}`}
                      disabled={executable.status !== "available"}
                      onSelect={() => {
                        setOpen(false)
                        onPick(executable.entry)
                      }}
                    >
                      <ExecutableRow executable={executable} />
                    </CommandItem>
                  ))}
                </CommandGroup>
              </>
            )}
          </CommandList>
        </Command>
      </PopoverContent>
    </Popover>
  )
}

function ExecutableRow({ executable }: { executable: AllowedExecutable }) {
  const { t } = useTranslation()
  const notes = [
    executable.link && executable.path
      ? t("workspace:terminal.programModes.linkTo", { path: executable.path })
      : null,
    executable.duplicateOf
      ? t("workspace:terminal.programModes.sameAs", { entry: executable.duplicateOf })
      : null,
  ].filter((note): note is string => note !== null)
  return (
    <span className="flex min-w-0 flex-1 flex-col">
      <span className="flex items-center gap-2">
        <span className="font-medium">{executable.name}</span>
        {executable.status === "unavailable" && (
          <Badge variant="outline">{t("workspace:terminal.programModes.unavailable")}</Badge>
        )}
        {executable.status === "denied" && (
          <Badge variant="destructive">{t("workspace:terminal.programModes.never")}</Badge>
        )}
      </span>
      <code className="truncate text-xs text-muted-foreground">{executable.entry}</code>
      {notes.length > 0 && (
        <span className="text-xs text-muted-foreground">{notes.join(" · ")}</span>
      )}
    </span>
  )
}

/** What a resource resolves to now, and for a program whether it may run. */
function ResourceStatus({
  folder,
  value,
  place,
}: {
  folder: boolean
  value: ParameterValue
  place: TerminalPlace | null
}) {
  const { t } = useTranslation()
  if (!place) return null
  const resolution = resolveResource(value, place.project, place.bindings)
  switch (resolution.status) {
    case "empty":
      return null
    case "noProject":
      return <Problem>{t("workspace:terminal.programModes.status.noProject")}</Problem>
    case "roleMissing":
      return (
        <Problem>
          {t("workspace:terminal.programModes.status.roleMissing", {
            project: resolution.project.key,
            role: resolution.role,
          })}
        </Problem>
      )
    case "unbound":
      return (
        <Problem>
          {t("workspace:terminal.programModes.status.unbound", { key: resolution.key })}
        </Problem>
      )
    case "resolved":
      return (
        <>
          <p className="text-xs" role="status">
            {value.type === "resource" && value.value.type === "projectRole" && place.project
              ? t("workspace:terminal.programModes.status.resolved", {
                  project: place.project.key,
                  value: resolution.value,
                })
              : t("workspace:terminal.programModes.status.bound", { value: resolution.value })}
          </p>
          {!folder && <ProgramStatus program={resolution.value} />}
        </>
      )
  }
}

function Problem({ children }: { children: ReactNode }) {
  return (
    <p className="text-xs text-destructive" role="alert">
      {children}
    </p>
  )
}

/**
 * Whether the program may run, as the agent judges it, and for one that
 * is not allowed yet the user's explicit consent to allow exactly the file
 * it is (the same consent as the Terminals page's “Allow and start”).
 */
export function ProgramStatus({
  program,
  template = false,
}: {
  program: string
  template?: boolean
}) {
  const { t } = useTranslation()
  const app = useContext(AppContext)
  const check = useProgramCheck(program, template)
  if (!check) return null
  switch (check.status) {
    case "checking":
      return (
        <p className="text-xs text-muted-foreground" role="status">
          {t("workspace:terminal.programModes.status.checking")}
        </p>
      )
    case "variable":
      return (
        <p className="text-xs text-muted-foreground" role="status">
          {t("workspace:terminal.programModes.status.variable")}
        </p>
      )
    case "notFound":
      return <Problem>{t("workspace:terminal.programModes.status.notFound")}</Problem>
    case "unknown":
      return (
        <p className="text-xs text-muted-foreground" role="status">
          {t("workspace:terminal.programModes.status.unknown")}
        </p>
      )
    case "checked":
      break
  }
  const { allowed, denied } = check.program
  // Shown without Windows' verbatim prefix; allowed as the agent named it.
  const path = displayPath(check.program.path)
  if (hasHiddenCharacters(check.program.path)) {
    return <Problem>{t("workspace:terminal.programModes.status.hidden")}</Problem>
  }
  if (denied) {
    return (
      <Problem>
        {t("workspace:terminal.programModes.status.denied", { path, reason: denied })}
      </Problem>
    )
  }
  if (allowed) {
    return (
      <p className="text-xs text-success" role="status" data-permission="allowed">
        {t("workspace:terminal.programModes.status.allowed", { path })}
      </p>
    )
  }
  const allow = async () => {
    try {
      // The settings as the agent has them now, never a stale copy.
      const current = (await api.listModules()).find((m) => m.id === TERMINAL_MODULE)
      const updated = await api.setModuleConfig(
        TERMINAL_MODULE,
        withAllowed(current?.configValues ?? {}, check.program.path),
      )
      app?.setModules(updated)
      toast.success(t("workspace:terminal.programModes.allowedNow", { path }))
    } catch (e) {
      toast.error(t("workspace:terminal.programModes.allowFailed"), {
        description: failureDetail(e),
      })
      throw e
    }
  }
  return (
    <div className="flex flex-wrap items-center gap-2" data-permission="notAllowed">
      <p className="text-xs text-destructive" role="alert">
        {t("workspace:terminal.programModes.status.notAllowed", { path })}
      </p>
      <ConfirmDialog
        trigger={
          <Button type="button" variant="outline" size="sm">
            {t("workspace:terminal.programModes.allow")}
          </Button>
        }
        destructive={false}
        title={t("workspace:terminal.programModes.allowTitle", { path })}
        description={t("workspace:terminal.programModes.allowDescription")}
        confirmLabel={t("workspace:terminal.programModes.allowConfirm")}
        onConfirm={allow}
      />
    </div>
  )
}
