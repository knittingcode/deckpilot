import {
  DndContext,
  KeyboardSensor,
  PointerSensor,
  closestCenter,
  useSensor,
  useSensors,
  type DragEndEvent,
} from "@dnd-kit/core"
import {
  SortableContext,
  sortableKeyboardCoordinates,
  useSortable,
  verticalListSortingStrategy,
} from "@dnd-kit/sortable"
import { CSS } from "@dnd-kit/utilities"
import {
  ArrowDown,
  ArrowLeftRight,
  ArrowUp,
  ChevronDown,
  ChevronRight,
  Copy,
  GripVertical,
  Pencil,
  Plus,
  Trash2,
  X,
} from "lucide-react"
import { useRef, useState } from "react"
import { toast } from "sonner"

import { ConfirmDialog, FormDialog } from "@/components/dialogs"
import { EmptyState, ErrorNotice, Loading, Page } from "@/components/page"
import { RequireProfile } from "@/components/require-profile"
import { Button } from "@/components/ui/button"
import {
  InlineStatus,
  SettingsGroup,
  SettingsRow,
  SettingsSection,
} from "@/components/settings-layout"
import { Input } from "@/components/ui/input"
import { Label } from "@/components/ui/label"
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select"
import { useAsync } from "@/hooks/use-async"
import { useEditingProfile } from "@/hooks/use-profile"
import { Trans, useTranslation } from "@/i18n"
import { api } from "@/lib/api"
import { failureDetail, failureMessage, toastFailure } from "@/lib/failure"
import { useTitlebar } from "@/hooks/use-titlebar"
import { useAppContext } from "@/lib/app-context"
import type {
  DetectedIdes,
  ProjectVariableState,
  Project,
  ProfileView,
  RepositoryRemote,
  ResourceCheck,
  ResourceStatus,
} from "@/lib/types"
import type { ProjectInput } from "@/lib/api"

import { StatusIcon } from "@/components/resource-status-icon"
import { STATUS } from "@/lib/resource-status"
import { LITERAL_TEXT } from "@/lib/literal-text"

import { ProjectSwitcher } from "./project-switcher"
import {
  type IdeRow,
  type RepositoryRow,
  ideProblems,
  ideRow,
  ideSettings,
  repositoryInput,
  repositoryRows,
  rowsValid,
} from "./repositories"
import { RepositoriesEditor } from "./repositories-editor"
import { ProjectVariableOverrides } from "./project-variable-overrides"
import { ProjectVariablesSection } from "./project-variables-editor"
import {
  type OverrideDraft,
  PROJECT_VARIABLES_SECTION,
  effectiveOf,
  parseValue,
  textOf,
  useProjectVariables,
} from "./project-variables"
import { IdeFields } from "./repository-details"

export function ProjectsPage() {
  const { t } = useTranslation()
  return (
    <Page
      title={t("workspace:projects.page.title")}
      description={t("workspace:projects.page.description")}
      profileScoped
    >
      <RequireProfile>{() => <Projects />}</RequireProfile>
    </Page>
  )
}

function Projects() {
  const { t } = useTranslation()
  const { state, reload, profileId } = useEditingProfile()
  const { revision, openSettings } = useAppContext()
  const checks = useAsync(
    () => (profileId ? api.checkResources(profileId) : Promise.resolve([])),
    `${profileId ?? ""}:${revision}`,
  )
  if (state.status === "loading") return <Loading />
  if (state.status === "error") return <ErrorNotice error={state.error} />
  if (!profileId) return null
  const resourceChecks = checks.state.status === "ready" ? checks.state.data : []
  const reloadAll = () => {
    reload()
    checks.reload()
  }
  return (
    <div className="mx-auto grid w-full max-w-3xl content-start gap-8">
      <ProjectCycle
        view={state.data}
        profileId={profileId}
        checks={resourceChecks}
        onChange={reloadAll}
      />
      <ProjectVariablesSection projects={state.data.profile.projects} onChange={reloadAll} />
      {/* This computer's bindings are the core's (Settings › Resources). */}
      <p className="text-sm text-muted-foreground">
        {t("workspace:projects.machine.moved")}{" "}
        <Button
          variant="link"
          size="sm"
          className="h-auto p-0"
          onClick={() => {
            openSettings("resources")
          }}
        >
          {t("workspace:projects.machine.open")}
        </Button>
      </p>
    </div>
  )
}

type ProjectDialogState =
  | { mode: "create" }
  | { mode: "edit"; project: Project }
  | { mode: "copy"; project: Project }
  | null

function ProjectCycle({
  view,
  profileId,
  checks,
  onChange,
}: {
  view: ProfileView
  profileId: string
  checks: ResourceCheck[]
  onChange: () => void
}) {
  const { t } = useTranslation()
  const { refresh, profiles } = useAppContext()
  const [dialog, setDialog] = useState<ProjectDialogState>(null)
  const otherProfiles = profiles.profiles.filter((p) => p.id !== profileId)
  const projects = view.profile.projects
  const sensors = useSensors(
    useSensor(PointerSensor, { activationConstraint: { distance: 4 } }),
    useSensor(KeyboardSensor, { coordinateGetter: sortableKeyboardCoordinates }),
  )
  const changed = () => {
    onChange()
    refresh()
  }
  const move = (projectId: string, to: number) => {
    api.moveProject(profileId, projectId, to).then(changed, (e: unknown) => {
      toastFailure(t("workspace:projects.cycle.moveFailed"), e)
    })
  }
  const onDragEnd = (event: DragEndEvent) => {
    const to = projects.findIndex((p) => p.id === event.over?.id)
    if (to < 0 || event.active.id === event.over?.id) return
    move(String(event.active.id), to)
  }
  const statusOf = (key: string) => checks.find((c) => c.key === key)?.status ?? "unbound"
  const isActiveProfile = profiles.activeProfileId === profileId
  useTitlebar({
    actions: [
      {
        id: "projects.new",
        label: t("workspace:projects.actions.new"),
        icon: Plus,
        placement: "primary",
        onSelect: () => {
          setDialog({ mode: "create" })
        },
      },
      // Quick access from anywhere on the page; the switcher card also
      // offers previous/next and explains the context.
      ...(isActiveProfile && projects.length > 1
        ? [
            {
              id: "projects.switch",
              label: t("workspace:projects.actions.switch"),
              icon: ArrowLeftRight,
              items: projects.map((project) => ({
                id: project.id,
                label: t("workspace:projects.option", { key: project.key, project: project.name }),
                checked: project.id === view.activeProjectId,
                onSelect: () => {
                  api.selectProject(profileId, project.id).then(changed, (e: unknown) => {
                    toastFailure(
                      t("workspace:projects.actions.selectFailed", { key: project.key }),
                      e,
                    )
                  })
                },
              })),
            },
          ]
        : []),
    ],
  })

  return (
    <>
      <SettingsSection
        title={t("workspace:projects.switcher.title")}
        description={t("workspace:projects.switcher.description")}
      >
        {projects.length > 0 && (
          <SettingsGroup>
            {profiles.activeProfileId === profileId ? (
              <SettingsRow label={t("workspace:projects.switcher.active")}>
                <ProjectSwitcher
                  profileId={profileId}
                  projects={projects}
                  activeProjectId={view.activeProjectId}
                />
              </SettingsRow>
            ) : (
              <SettingsRow
                label={t("workspace:projects.switcher.active")}
                description={(() => {
                  const active = projects.find((p) => p.id === view.activeProjectId)
                  return active
                    ? t("workspace:projects.switcher.inactiveWithProject", {
                        profile: view.profile.name,
                        key: active.key,
                      })
                    : t("workspace:projects.switcher.inactiveNoProject", {
                        profile: view.profile.name,
                      })
                })()}
              />
            )}
            <SettingsRow
              label={t("workspace:projects.default.label")}
              htmlFor="default-project"
              description={t("workspace:projects.default.description")}
            >
              <Select
                value={view.profile.defaultProject ?? "first"}
                onValueChange={(value) => {
                  api
                    .setDefaultProject(profileId, value === "first" ? null : value)
                    .then(() => {
                      toast.success(t("workspace:projects.default.saved"))
                      changed()
                    })
                    .catch((e: unknown) => {
                      toastFailure(t("workspace:projects.default.saveFailed"), e)
                    })
                }}
              >
                <SelectTrigger id="default-project" size="sm" className="w-56">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value="first">{t("workspace:projects.default.first")}</SelectItem>
                  {projects.map((project) => (
                    <SelectItem key={project.id} value={project.id}>
                      {t("workspace:projects.option", { key: project.key, project: project.name })}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </SettingsRow>
          </SettingsGroup>
        )}
      </SettingsSection>
      <SettingsSection
        title={t("workspace:projects.cycle.title")}
        description={
          projects.length > 0
            ? t("workspace:projects.cycle.description", {
                projects: t("common:counts.projects", { count: projects.length }),
              })
            : t("workspace:projects.cycle.descriptionEmpty")
        }
      >
        {projects.length === 0 ? (
          <EmptyState variant="plain" title={t("workspace:projects.cycle.empty")}>
            {t("workspace:projects.cycle.emptyHint")}
          </EmptyState>
        ) : (
          <DndContext sensors={sensors} collisionDetection={closestCenter} onDragEnd={onDragEnd}>
            <SortableContext
              items={projects.map((p) => p.id)}
              strategy={verticalListSortingStrategy}
            >
              <ol className="grid divide-y border-y">
                {projects.map((project, index) => (
                  <SortableProject
                    key={project.id}
                    project={project}
                    index={index}
                    count={projects.length}
                    onMove={(to) => {
                      move(project.id, to)
                    }}
                    active={project.id === view.activeProjectId}
                    isDefault={project.id === view.profile.defaultProject}
                    statusOf={statusOf}
                    onEdit={() => {
                      setDialog({ mode: "edit", project })
                    }}
                    onCopy={
                      otherProfiles.length > 0
                        ? () => {
                            setDialog({ mode: "copy", project })
                          }
                        : undefined
                    }
                    onDelete={async () => {
                      await api.deleteProject(profileId, project.id)
                      toast.success(t("workspace:projects.item.deleted"))
                      changed()
                    }}
                  />
                ))}
              </ol>
            </SortableContext>
          </DndContext>
        )}
      </SettingsSection>
      {dialog?.mode === "copy" && (
        <CopyProjectForm
          profileId={profileId}
          project={dialog.project}
          targets={otherProfiles}
          onClose={() => {
            setDialog(null)
          }}
          onDone={() => {
            setDialog(null)
            changed()
          }}
        />
      )}
      {dialog && dialog.mode !== "copy" && (
        <ProjectForm
          key={dialog.mode === "edit" ? dialog.project.id : "new"}
          profileId={profileId}
          project={dialog.mode === "edit" ? dialog.project : null}
          checks={checks}
          onClose={() => {
            setDialog(null)
          }}
          onDone={() => {
            setDialog(null)
            changed()
          }}
        />
      )}
    </>
  )
}

function SortableProject({
  project,
  index,
  count,
  onMove,
  active,
  isDefault,
  statusOf,
  onEdit,
  onCopy,
  onDelete,
}: {
  project: Project
  index: number
  count: number
  /** Moves it to another place in the cycle (`move_project`), without dragging. */
  onMove: (to: number) => void
  active: boolean
  isDefault: boolean
  statusOf: (key: string) => ResourceStatus
  onEdit: () => void
  onCopy?: () => void
  /** Rejects with the backend's error; the confirmation then shows it. */
  onDelete: () => Promise<void>
}) {
  const { t } = useTranslation()
  const { attributes, listeners, setNodeRef, transform, transition } = useSortable({
    id: project.id,
  })
  const resources = Object.entries(project.resources)
  return (
    <li
      ref={setNodeRef}
      style={{ transform: CSS.Transform.toString(transform), transition }}
      className="flex items-start gap-2 bg-background py-2"
      data-active={active}
    >
      <button
        type="button"
        className="cursor-grab rounded p-1 text-muted-foreground hover:bg-accent focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none"
        aria-label={t("workspace:projects.item.reorder", { key: project.key })}
        {...attributes}
        {...listeners}
      >
        <GripVertical className="size-4" />
      </button>
      <span className="w-5 pt-1 text-right text-sm text-muted-foreground tabular-nums">
        {index + 1}.
      </span>
      <div className="grid flex-1 gap-1">
        <div className="flex flex-wrap items-center gap-2">
          <span className="font-mono text-sm font-semibold">{project.key}</span>
          <span className="text-sm">{project.name}</span>
          {active && (
            <InlineStatus tone="positive">{t("workspace:projects.item.active")}</InlineStatus>
          )}
          {isDefault && (
            <span className="text-caption text-muted-foreground">
              {t("workspace:projects.item.default")}
            </span>
          )}
        </div>
        {(project.repositories?.length ?? 0) > 0 && (
          <p className="text-xs text-muted-foreground">
            {t("workspace:projects.repositories.summary", {
              count: project.repositories?.length ?? 0,
              keys: (project.repositories ?? [])
                .map((r) =>
                  r.id === project.defaultRepository
                    ? t("workspace:projects.repositories.summaryDefault", { key: r.key })
                    : r.key,
                )
                .join(", "),
            })}
          </p>
        )}
        {resources.length > 0 && (
          <ul className="grid gap-0.5 text-xs text-muted-foreground">
            {resources.map(([role, key]) => (
              <li key={role} className="flex items-center gap-1">
                <StatusIcon status={statusOf(key)} />
                {role} → <span className="font-mono">{key}</span>
                <span className="text-muted-foreground/70">
                  {t("workspace:projects.item.resourceStatus", {
                    status: t(STATUS[statusOf(key)].label),
                  })}
                </span>
              </li>
            ))}
          </ul>
        )}
      </div>
      <Button
        variant="ghost"
        size="icon-sm"
        disabled={index === 0}
        aria-label={t("workspace:projects.item.moveUp", { key: project.key })}
        onClick={() => {
          onMove(index - 1)
        }}
      >
        <ArrowUp />
      </Button>
      <Button
        variant="ghost"
        size="icon-sm"
        disabled={index === count - 1}
        aria-label={t("workspace:projects.item.moveDown", { key: project.key })}
        onClick={() => {
          onMove(index + 1)
        }}
      >
        <ArrowDown />
      </Button>
      <Button
        variant="ghost"
        size="icon-sm"
        aria-label={t("workspace:projects.item.edit", { key: project.key })}
        onClick={onEdit}
      >
        <Pencil />
      </Button>
      {onCopy && (
        <Button
          variant="ghost"
          size="icon"
          aria-label={t("workspace:projects.item.copy", { key: project.key })}
          title={t("workspace:projects.item.copyTooltip")}
          onClick={onCopy}
        >
          <Copy />
        </Button>
      )}
      <ConfirmDialog
        trigger={
          <Button
            variant="ghost"
            size="icon-sm"
            aria-label={t("workspace:projects.item.delete", { key: project.key })}
          >
            <Trash2 />
          </Button>
        }
        title={t("workspace:projects.item.deleteTitle", { key: project.key })}
        description={t("workspace:projects.item.deleteDescription")}
        onConfirm={onDelete}
        describeError={(e) =>
          failureMessage(t("workspace:projects.item.deleteFailed", { key: project.key }), e)
        }
      />
    </li>
  )
}

/** Copies a project into another profile as an independent project. */
function CopyProjectForm({
  profileId,
  project,
  targets,
  onClose,
  onDone,
}: {
  profileId: string
  project: Project
  targets: { id: string; name: string }[]
  onClose: () => void
  onDone: () => void
}) {
  const { t } = useTranslation()
  const [target, setTarget] = useState(targets[0]?.id ?? "")
  const name = targets.find((p) => p.id === target)?.name ?? ""
  return (
    <FormDialog
      open
      title={t("workspace:projects.copy.title", { key: project.key })}
      description={t("workspace:projects.copy.description")}
      submitLabel={t("workspace:projects.copy.submit")}
      canSubmit={Boolean(target)}
      onClose={onClose}
      onSubmit={async () => {
        await api.copyProject(profileId, project.id, target)
        toast.success(t("workspace:projects.copy.done", { key: project.key, profile: name }))
        onDone()
      }}
      describeError={(e) =>
        failureMessage(t("workspace:projects.copy.failed", { key: project.key }), e)
      }
    >
      <div className="grid gap-2">
        <Label htmlFor="copy-target">{t("workspace:projects.copy.target")}</Label>
        <Select value={target} onValueChange={setTarget}>
          <SelectTrigger id="copy-target" className="w-full">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {targets.map((p) => (
              <SelectItem key={p.id} value={p.id}>
                {p.name}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      </div>
    </FormDialog>
  )
}

interface ResourceRow {
  role: string
  key: string
}

/** A problem with what was entered, shown as it is (not as a backend failure). */
class InvalidInput extends Error {}

function ProjectForm({
  profileId,
  project,
  checks,
  onClose,
  onDone,
}: {
  profileId: string
  project: Project | null
  checks: ResourceCheck[]
  onClose: () => void
  onDone: () => void
}) {
  const { t } = useTranslation()
  const [initialRepositories] = useState<RepositoryRow[]>(() => repositoryRows(project))
  const initialDefault = project?.defaultRepository ?? null
  const [repositories, setRepositories] = useState<RepositoryRow[]>(initialRepositories)
  const [defaultRepository, setDefaultRepository] = useState<string | null>(initialDefault)
  // Each saved repository's remotes as stored; a link made in this form is
  // written at once (not with the save), so the page reloads when it closes.
  const [remotes, setRemotes] = useState<Record<string, RepositoryRemote[]>>(() =>
    Object.fromEntries((project?.repositories ?? []).map((r) => [r.id, r.remotes ?? []])),
  )
  const [linked, setLinked] = useState(false)
  // A save already reloads the page (`onDone`), linked or not.
  const submitted = useRef(false)
  // The role/key pairs are advanced once a project has repositories.
  const [rolesOpen, setRolesOpen] = useState(initialRepositories.length === 0)
  const initialRows = Object.entries(project?.resources ?? {}).map(([role, resource]) => ({
    role,
    key: resource,
  }))
  const [key, setKey] = useState(project?.key ?? "")
  const [name, setName] = useState(project?.name ?? "")
  const [rows, setRows] = useState<ResourceRow[]>(initialRows)
  const [initialIde] = useState<IdeRow>(() => ideRow(project?.defaultIde, false))
  const [defaultIde, setDefaultIde] = useState<IdeRow>(initialIde)
  // Where PhpStorm and VS Code are, asked once per form; without an answer
  // the form says nothing about it.
  const detection = useAsync<DetectedIdes | undefined>(() => api.detectIdes(), "ides")
  const detected = detection.state.status === "ready" ? detection.state.data : undefined
  // Project variables: their definitions, and this project's own values as
  // the form edits them (written after the project is saved).
  const variables = useProjectVariables()
  const definitions = variables.state.status === "ready" ? variables.state.data.definitions : []
  const credentials = variables.state.status === "ready" ? variables.state.data.credentials : []
  const [initialOverrides] = useState<Record<string, OverrideDraft>>(() =>
    Object.fromEntries(
      Object.entries(project?.variables ?? {}).map(([k, value]) => [
        k,
        { on: true, text: textOf(value) },
      ]),
    ),
  )
  const [overrides, setOverrides] = useState<Record<string, OverrideDraft>>(initialOverrides)
  // The core's verdict on the values as saved, shown while unchanged.
  const storedValues = useAsync(
    async () => (project ? await api.projectVariableValues(profileId, project.id) : []),
    `values:${project?.id ?? "new"}`,
  )
  const stored: Record<string, ProjectVariableState> = Object.fromEntries(
    (storedValues.state.status === "ready" && Array.isArray(storedValues.state.data)
      ? storedValues.state.data
      : []
    ).map((s) => [s.key, s]),
  )
  const OFF: OverrideDraft = { on: false, text: "" }
  /** Keys whose own value the form changed: switched, or another value. */
  const changedOverrides = definitions.filter((d) => {
    const before = initialOverrides[d.key] ?? OFF
    const after = overrides[d.key] ?? OFF
    return before.on !== after.on || (after.on && before.text !== after.text)
  })
  const overridesValid = changedOverrides.every(
    (d) => effectiveOf(d, overrides[d.key] ?? OFF).state !== "invalid",
  )
  const dirty =
    changedOverrides.length > 0 ||
    key !== (project?.key ?? "") ||
    name !== (project?.name ?? "") ||
    JSON.stringify(defaultIde) !== JSON.stringify(initialIde) ||
    JSON.stringify(rows) !== JSON.stringify(initialRows) ||
    JSON.stringify(repositories) !== JSON.stringify(initialRepositories) ||
    defaultRepository !== initialDefault
  const update = (index: number, patch: Partial<ResourceRow>) => {
    setRows((current) => current.map((row, i) => (i === index ? { ...row, ...patch } : row)))
  }
  const submit = async () => {
    const filled = rows
      .map((r) => ({ role: r.role.trim(), key: r.key.trim() }))
      .filter((r) => r.role || r.key)
    // A half-filled row or a repeated role would otherwise be saved silently
    // as an empty role or overwrite the earlier row.
    if (filled.some((r) => !r.role || !r.key)) {
      throw new InvalidInput(t("workspace:projects.form.incompleteResource"))
    }
    const roles = filled.map((r) => r.role)
    const repeated = roles.find((role, index) => roles.indexOf(role) !== index)
    if (repeated) {
      throw new InvalidInput(t("workspace:projects.form.repeatedRole", { role: repeated }))
    }
    const resources = Object.fromEntries(filled.map((r) => [r.role, r.key]))
    // Repositories are sent only when the form changed them; their remotes
    // and other metadata the form does not edit are kept by the backend.
    // Left out, a project whose only repository is the one its role stands
    // for keeps deriving it (from its name and role as saved now), and a
    // folder chosen for an existing repository is bound below without it.
    const saved = (row: RepositoryRow) => initialRepositories.find((r) => r.id === row.id)
    const inputs = repositories.map((r) => repositoryInput(r, saved(r)))
    const comparable = (list: RepositoryRow[]) =>
      JSON.stringify(list.map((r) => repositoryInput(r, r)))
    const withRepositories =
      comparable(repositories) !== comparable(initialRepositories) ||
      inputs.some((r) => r.remoteUrl !== undefined) ||
      defaultRepository !== initialDefault
    const ide = ideSettings(defaultIde)
    const input: ProjectInput = {
      key,
      name,
      resources,
      ...(withRepositories ? { repositories: inputs, defaultRepository } : {}),
      // The system default is what no setting means.
      ...(ide && ide.kind !== "system" ? { defaultIde: ide } : {}),
    }
    const stored = project
      ? await api.updateProject(profileId, project.id, input)
      : await api.createProject(profileId, input)
    // Folders chosen here are bound on this computer now, under the
    // repository's resource key (new ones got theirs when saved).
    const failed: string[] = []
    for (const row of repositories) {
      if (!row.pendingPath) continue
      const resource =
        stored.repositories?.find((r) => r.id === row.id)?.resource ?? row.resource ?? null
      if (!resource) continue
      try {
        await api.setResourceBinding(resource, "directory", row.pendingPath)
      } catch (e) {
        failed.push(`${row.key}: ${failureDetail(e)}`)
      }
    }
    // This project's own values of project variables, one per change: a
    // value (an empty text too) is an override, none inherits the default.
    const unset: string[] = []
    for (const definition of changedOverrides) {
      const draft = overrides[definition.key] ?? OFF
      const parsed = draft.on ? parseValue(definition.valueType.type, draft.text) : null
      if (parsed && "issue" in parsed) continue
      try {
        await api.setProjectVariableValue(
          profileId,
          stored.id,
          definition.key,
          parsed ? parsed.value : null,
        )
      } catch (e) {
        unset.push(`${definition.label}: ${failureDetail(e)}`)
      }
    }
    submitted.current = true
    if (failed.length > 0) {
      toast.error(t("workspace:projects.repositories.bindFailed"), {
        description: failed.join("\n"),
      })
    } else if (unset.length > 0) {
      toast.error(t("workspace:projects.overrides.saveFailed"), {
        description: unset.join("\n"),
      })
    } else {
      toast.success(t("workspace:projects.form.saved"))
    }
    onDone()
  }
  return (
    <FormDialog
      open
      title={
        project
          ? t("workspace:projects.form.editTitle", { key: project.key })
          : t("workspace:projects.form.newTitle")
      }
      description={
        <Trans
          i18nKey="workspace:projects.form.description"
          components={{ role: <code />, key: <code className="mx-1" /> }}
        />
      }
      submitLabel={t("workspace:projects.form.save")}
      size="large"
      canSubmit={
        Boolean(key.trim()) &&
        rowsValid(repositories) &&
        Object.keys(ideProblems(defaultIde)).length === 0 &&
        overridesValid
      }
      dirty={dirty}
      // A link was written already: the list shows it once the form closes.
      onClose={() => {
        if (linked && !submitted.current) onDone()
        else onClose()
      }}
      onSubmit={submit}
      describeError={(e) =>
        e instanceof InvalidInput
          ? e.message
          : failureMessage(t("workspace:projects.form.saveFailed"), e)
      }
    >
      <div className="grid grid-cols-[8rem_1fr] gap-4">
        <div className="grid gap-2">
          <Label htmlFor="project-key">{t("workspace:projects.form.key")}</Label>
          <Input
            {...LITERAL_TEXT}
            id="project-key"
            value={key}
            placeholder="SHOP"
            autoFocus
            onChange={(e) => {
              setKey(e.target.value)
            }}
          />
        </div>
        <div className="grid gap-2">
          <Label htmlFor="project-name">{t("workspace:projects.form.name")}</Label>
          <Input
            id="project-name"
            value={name}
            placeholder={t("workspace:projects.form.namePlaceholder")}
            onChange={(e) => {
              setName(e.target.value)
            }}
          />
        </div>
      </div>
      <section className="grid gap-1" aria-labelledby="project-ide-title">
        <Label id="project-ide-title" asChild>
          <h3>{t("workspace:projects.ide.projectTitle")}</h3>
        </Label>
        <p className="text-xs text-muted-foreground">
          {t("workspace:projects.ide.projectDescription")}
        </p>
        <IdeFields
          id="project-ide"
          value={defaultIde}
          onChange={setDefaultIde}
          detected={detected}
          inherit={null}
        />
      </section>
      <RepositoriesEditor
        rows={repositories}
        detected={detected}
        place={{
          profileId,
          projectId: project?.id ?? null,
          projectKey: key,
          projectIde: defaultIde.kind === "project" ? "system" : defaultIde.kind,
          savedProjectIde: project?.defaultIde?.kind ?? "system",
        }}
        onChange={setRepositories}
        defaultId={defaultRepository}
        onDefault={setDefaultRepository}
        initialDefaultId={initialDefault}
        projectKey={project?.key ?? null}
        savedRows={initialRepositories}
        roleResource={
          // As the form has it now: the advanced section may change the role.
          rows.find((r) => r.role.trim() === "repository")?.key.trim() || null
        }
        checks={checks}
        link={
          project
            ? {
                profileId,
                projectId: project.id,
                remotes,
                onLinked: (repositoryId, saved) => {
                  setRemotes((current) => ({ ...current, [repositoryId]: saved }))
                  setLinked(true)
                },
              }
            : null
        }
      />
      <ProjectVariableOverrides
        definitions={definitions}
        credentials={credentials}
        drafts={overrides}
        stored={stored}
        changed={new Set(changedOverrides.map((d) => d.key))}
        onChange={(variable, draft) => {
          setOverrides((current) => ({ ...current, [variable]: draft }))
        }}
        onManage={() => {
          onClose()
          document.getElementById(PROJECT_VARIABLES_SECTION)?.scrollIntoView({ block: "start" })
        }}
      />
      <div className="grid gap-2">
        <Button
          type="button"
          variant="ghost"
          size="sm"
          className="justify-self-start px-1"
          aria-expanded={rolesOpen}
          onClick={() => {
            setRolesOpen(!rolesOpen)
          }}
        >
          {rolesOpen ? <ChevronDown /> : <ChevronRight />}
          {t("workspace:projects.form.resourcesAdvanced")}
        </Button>
        {rolesOpen && (
          <>
            {rows.map((row, index) => (
              <div
                key={index}
                role="group"
                aria-label={t("workspace:projects.form.resource", { number: index + 1 })}
                className="grid grid-cols-[1fr_1fr_auto] gap-2"
              >
                <Input
                  {...LITERAL_TEXT}
                  aria-label={t("workspace:projects.form.role")}
                  value={row.role}
                  placeholder="repository"
                  onChange={(e) => {
                    update(index, { role: e.target.value })
                  }}
                />
                <Input
                  {...LITERAL_TEXT}
                  aria-label={t("workspace:projects.form.resourceKey")}
                  value={row.key}
                  placeholder="shop.repository"
                  onChange={(e) => {
                    update(index, { key: e.target.value })
                  }}
                />
                <Button
                  type="button"
                  variant="ghost"
                  size="icon-sm"
                  aria-label={t("workspace:projects.form.removeResource")}
                  onClick={() => {
                    setRows((current) => current.filter((_, i) => i !== index))
                  }}
                >
                  <X />
                </Button>
              </div>
            ))}
            <div>
              <Button
                type="button"
                variant="outline"
                size="sm"
                onClick={() => {
                  setRows((current) => [...current, { role: "", key: "" }])
                }}
              >
                <Plus /> {t("workspace:projects.form.addResource")}
              </Button>
            </div>
          </>
        )}
      </div>
    </FormDialog>
  )
}
