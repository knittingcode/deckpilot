// Single-workflow files (`deckpilot.workflow`, format 1; docs/workflow-graphs.md
// "Workflow files"). The agent writes and reads them (`export_workflow_file`,
// `import_workflow_file`): an import always becomes a draft, never published
// and with its triggers paused, and it can never name a program (programs
// stay unbound on this computer). The window only picks the file.

import { open, save } from "@tauri-apps/plugin-dialog"
import { toast } from "sonner"

import { i18n } from "@/i18n"
import { api } from "@/lib/api"
import { errorMessage, isBackendError } from "@/lib/backend-error"
import type { Workflow, WorkflowFileImport } from "@/lib/types"

/** The extension of workflow files. */
export const WORKFLOW_FILE_EXTENSION = "deckpilot-workflow.json"

/** A file name for the workflow `name`: letters, digits and `-`, then the extension. */
export function workflowFileName(name: string): string {
  const slug = name
    .normalize("NFKD")
    .replace(/[̀-ͯ]/g, "")
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-+|-+$/g, "")
    .slice(0, 64)
  return `${slug || "workflow"}.${WORKFLOW_FILE_EXTENSION}`
}

const FILTERS = [{ name: "DeckPilot workflow", extensions: ["json"] }]

/** Where to write the workflow `name`, or `null` when the dialog was cancelled. */
export async function chooseExportPath(name: string): Promise<string | null> {
  const path = await save({ defaultPath: workflowFileName(name), filters: FILTERS })
  return typeof path === "string" ? path : null
}

/** Which workflow file to read, or `null` when the dialog was cancelled. */
export async function chooseImportPath(): Promise<string | null> {
  const path = await open({ multiple: false, directory: false, filters: FILTERS })
  return typeof path === "string" ? path : null
}

/**
 * Why a file was not imported, in words: a newer format asks for an update,
 * a damaged or foreign file says so; anything else as the backend says it.
 */
export function importErrorText(error: unknown): string {
  if (isBackendError(error)) {
    const reason = error.params?.reason
    if (reason === "workflowFileFormat") return i18n.t("workflows:file.newerFormat")
    if (reason === "workflowFileInvalid" || error.code === "invalid.workflowFileInvalid") {
      return i18n.t("workflows:file.invalid")
    }
  }
  return errorMessage(error)
}

/** A `commandsToSet` entry (`<workflow id>/<node id>`) as its parts. */
export function commandNode(entry: string): { workflow: string; node: string } {
  const slash = entry.indexOf("/")
  return slash < 0
    ? { workflow: "", node: entry }
    : { workflow: entry.slice(0, slash), node: entry.slice(slash + 1) }
}

/**
 * Asks for a workflow file and imports it as a draft: of the workflow
 * `replace`, or of a new one. The draft's definition comes back with what
 * the import kept, or `null` when the dialog was cancelled or it failed
 * (said in a toast).
 */
export async function importWorkflowFile(
  profileId: string,
  replace?: string,
): Promise<{ workflow: Workflow; result: WorkflowFileImport } | null> {
  const path = await chooseImportPath()
  if (!path) return null
  try {
    const result = await api.importWorkflowFile(profileId, path, replace)
    const draft = await api.getWorkflowRevision(profileId, result.workflow, 0)
    toast.success(i18n.t("workflows:file.imported", { name: path.split(/[\\/]/).pop() ?? path }), {
      description: i18n.t("workflows:file.importedHint"),
    })
    return { workflow: draft.workflow, result }
  } catch (e: unknown) {
    toast.error(i18n.t("workflows:file.importFailed"), { description: importErrorText(e) })
    return null
  }
}
