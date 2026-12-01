import { FileUp, ListOrdered, Plus, Workflow as WorkflowIcon } from "lucide-react"
import { useMemo, useState } from "react"
import { toast } from "sonner"

import { ErrorNotice, Loading, Page } from "@/components/page"
import { RequireProfile } from "@/components/require-profile"
import { Button } from "@/components/ui/button"
import {
  Select,
  SelectContent,
  SelectItem,
  SelectSeparator,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select"
import { useAsync } from "@/hooks/use-async"
import { useEditingProfile } from "@/hooks/use-profile"
import { useTitlebar } from "@/hooks/use-titlebar"
import { useTranslation } from "@/i18n"
import { api, errorMessage } from "@/lib/api"
import { useActionModules, useAppContext } from "@/lib/app-context"
import { withPluginTypes } from "@/lib/plugin-actions"
import { useFocusTarget } from "@/lib/focus"
import type { ActionType, Conversion, ProfileView, Workflow } from "@/lib/types"
import { type WorkflowSelection, shownWorkflow } from "@/lib/workflow-model"
import { StepEditor } from "@/pages/workflow-steps"
import { emptyGraph } from "@/workflow-builder/graph"
import { PendingTasksEntry } from "@/workflow-builder/pending-tasks"
import { WorkflowRun } from "@/workflow-builder/workflow-run"
import { ActionIcon } from "@/components/action-icon"
import { useDecisionWorkflows } from "@/workflow-builder/decision-support"
import type { ImportedDraft } from "@/workflow-builder/builder"
import { importWorkflowFile } from "@/workflow-builder/workflow-file"

export function WorkflowsPage() {
  const { t } = useTranslation()
  return (
    <Page
      title={t("workflows:page.title")}
      description={t("workflows:page.description")}
      profileScoped
    >
      <RequireProfile>{() => <Workflows />}</RequireProfile>
    </Page>
  )
}

function Workflows() {
  const { state, reload, profileId } = useEditingProfile()
  const types = useAsync(() => api.listActionTypes(), "types").state
  if (state.status === "loading" || types.status === "loading") return <Loading />
  if (state.status === "error") return <ErrorNotice error={state.error} />
  if (types.status === "error") return <ErrorNotice error={types.error} />
  if (!profileId) return null
  return (
    <>
      <PendingTasksEntry />
      <WorkflowsView view={state.data} types={types.data} profileId={profileId} reload={reload} />
    </>
  )
}

const NEW = "new"
const NEW_STEPS = "new-steps"

function newWorkflow(name: string): Workflow {
  // New workflows keep project changes to their runs.
  return {
    id: crypto.randomUUID(),
    name,
    description: "",
    steps: [],
    projectScope: "execution",
  }
}

/** Switches between the profile's workflows. */
function WorkflowSwitcher({
  workflows,
  value,
  onChange,
}: {
  workflows: Workflow[]
  value: string
  onChange: (id: string) => void
}) {
  const { t } = useTranslation()
  return (
    <Select value={value} onValueChange={onChange}>
      <SelectTrigger className="h-7 w-64 text-sm" aria-label={t("workflows:page.switcher")}>
        <WorkflowIcon className="size-3.5" />
        <SelectValue />
      </SelectTrigger>
      <SelectContent>
        {workflows.map((w) => (
          <SelectItem key={w.id} value={w.id}>
            {w.icon && <ActionIcon name={w.icon} className="size-3.5" />}
            {w.name}
            {w.enabled === false && (
              <span className="text-muted-foreground">{t("workflows:page.disabledMark")}</span>
            )}
            {!w.graph && (
              <span className="text-muted-foreground">{t("workflows:page.stepsMark")}</span>
            )}
          </SelectItem>
        ))}
        {workflows.length > 0 && <SelectSeparator />}
        <SelectItem value={NEW}>{t("workflows:page.new")}</SelectItem>
        <SelectItem value={NEW_STEPS}>{t("workflows:page.newSteps")}</SelectItem>
      </SelectContent>
    </Select>
  )
}

function WorkflowsView({
  view,
  types: listed,
  profileId,
  reload,
}: {
  view: ProfileView
  types: ActionType[]
  profileId: string
  reload: () => unknown
}) {
  const { t } = useTranslation()
  const { refresh } = useAppContext()
  const decisions = useDecisionWorkflows()
  // Built-in modules and, in builds with plugins, the installed plugins,
  // whose types are the ones available now.
  const modules = useActionModules()
  const types = useMemo(() => withPluginTypes(listed, modules), [listed, modules])
  const workflows = view.profile.workflows
  // Opened from another page (e.g. the references of an action): that workflow.
  const focus = useFocusTarget("workflow")
  const [selection, setSelection] = useState<WorkflowSelection>({
    id: workflows.find((w) => w.id === focus?.workflow)?.id ?? workflows[0]?.id ?? NEW,
  })
  // A new workflow gets a fresh id each time "New workflow" is chosen.
  const [draft, setDraft] = useState(() => newWorkflow(t("workflows:page.defaultName")))
  // A workflow file just imported: its draft is edited until it is
  // published (a new workflow joins the profile only then) or left.
  const [imported, setImported] = useState<ImportedDraft | null>(null)
  const select = (id: string) => {
    if (id === NEW || id === NEW_STEPS) setDraft(newWorkflow(t("workflows:page.defaultName")))
    setImported(null)
    setSelection({ id })
  }
  // Step workflows opened in the graph editor; stored only when saved.
  const [conversions, setConversions] = useState<Record<string, Conversion>>({})
  const shown = shownWorkflow(selection, workflows, view, [NEW, NEW_STEPS])
  const current = workflows.find((w) => w.id === shown)
  // After a change the requested workflow may only arrive with the reload;
  // until then the editor keeps what it shows.
  const changed = (id?: string) => {
    setImported(null)
    setSelection({
      id: id ?? workflows.find((w) => w.id !== shown)?.id ?? NEW,
      waiting: { data: view, shown },
    })
    void reload()
    refresh()
  }
  useTitlebar({
    actions: [
      {
        id: "workflows.new",
        label: t("workflows:page.new"),
        icon: Plus,
        placement: "secondary",
        order: 10,
        onSelect: () => {
          select(NEW)
        },
      },
      // A workflow file (protocol 26) lands as a draft: never published
      // and its triggers paused until the user publishes it.
      ...(decisions
        ? [
            {
              id: "workflows.import",
              label: t("workflows:file.import"),
              icon: FileUp,
              placement: "overflow" as const,
              order: 12,
              onSelect: () => {
                void importWorkflowFile(profileId).then((draft) => {
                  if (draft) setImported(draft)
                })
              },
            },
          ]
        : []),
      {
        id: "workflows.new-steps",
        label: t("workflows:page.newSteps"),
        icon: ListOrdered,
        placement: "overflow",
        order: 11,
        onSelect: () => {
          select(NEW_STEPS)
        },
      },
    ],
  })
  const switcher = (
    <WorkflowSwitcher
      workflows={workflows}
      value={current ? current.id : shown === NEW_STEPS ? NEW_STEPS : NEW}
      onChange={select}
    />
  )

  if (!current && shown === NEW_STEPS) {
    return (
      <div className="grid gap-4">
        <div className="flex flex-wrap items-center gap-3 border-b pb-3">
          {switcher}
          <p className="flex-1 text-caption text-muted-foreground">
            {t("workflows:page.stepsIntro")}
          </p>
        </div>
        <StepEditor
          key={draft.id}
          view={view}
          types={types}
          profileId={profileId}
          initial={draft}
          isNew
          onChanged={changed}
        />
      </div>
    )
  }

  if (current && !current.graph && !conversions[current.id]) {
    return (
      <div className="grid gap-4">
        <div className="flex flex-wrap items-center gap-3 border-b pb-3">
          {switcher}
          <p className="flex-1 text-caption text-muted-foreground">
            {t("workflows:page.stepsHint")}
          </p>
          <Button
            size="sm"
            onClick={() => {
              api
                .convertWorkflow(profileId, current)
                .then((conversion) => {
                  setConversions((c) => ({ ...c, [current.id]: conversion }))
                })
                .catch((e: unknown) =>
                  toast.error(t("workflows:page.convertFailed"), {
                    description: errorMessage(e),
                  }),
                )
            }}
          >
            {t("workflows:page.openInGraph")}
          </Button>
        </div>
        <StepEditor
          key={current.id}
          view={view}
          types={types}
          profileId={profileId}
          initial={current}
          isNew={false}
          onChanged={changed}
        />
      </div>
    )
  }

  if (imported) {
    const existing = workflows.find((w) => w.id === imported.result.workflow)
    return (
      <WorkflowRun
        key={`import:${imported.result.workflow}`}
        profileId={profileId}
        view={view}
        types={types}
        modules={modules}
        initial={existing ?? imported.workflow}
        graph={(existing ?? imported.workflow).graph ?? emptyGraph()}
        isNew={false}
        notes={[]}
        toolbar={switcher}
        imported={imported}
        onImported={setImported}
        onSaved={changed}
        onDeleted={() => {
          changed()
        }}
        onActionsChanged={async () => {
          await reload()
        }}
      />
    )
  }

  const workflow = current ?? draft
  const conversion = current ? conversions[current.id] : undefined
  return (
    <WorkflowRun
      key={workflow.id}
      profileId={profileId}
      view={view}
      types={types}
      modules={modules}
      initial={workflow}
      graph={workflow.graph ?? conversion?.graph ?? emptyGraph()}
      isNew={!current}
      notes={workflow.graph ? [] : (conversion?.notes ?? [])}
      toolbar={switcher}
      // The conversion stays until the reloaded profile has the saved
      // graph, so the editor is not replaced by the step editor meanwhile.
      onSaved={changed}
      onImported={setImported}
      onDeleted={() => {
        changed()
      }}
      onActionsChanged={async () => {
        await reload()
      }}
    />
  )
}
