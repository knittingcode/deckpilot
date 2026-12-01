// Single-workflow files (`deckpilot.workflow`, format 1; docs/workflow-graphs.md
// "Workflow files"). The agent writes and reads them (`export_workflow_file`,
// `import_workflow_file`): an import always becomes a draft, never published
// and with its triggers paused, and it can never name a program (programs
// stay unbound on this computer). The window only picks the file.

import { open, save } from "@tauri-apps/plugin-dialog"

/**
 * Whether this build offers workflow files: the agent reads and writes
 * them with the portability crate (lane L2, still to land), so until then
 * Export and Import are not offered (`VITE_DECKPILOT_WORKFLOW_FILES=1`
 * turns them on for builds that have it).
 */
export function workflowFilesAvailable(): boolean {
  return import.meta.env.VITE_DECKPILOT_WORKFLOW_FILES === "1"
}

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
