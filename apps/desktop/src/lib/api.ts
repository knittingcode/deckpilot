import { invoke } from "@tauri-apps/api/core"

import type { IncompleteUse, SavedAction } from "./action-completeness"
import { errorCode, rawErrorMessage } from "./backend-error"

import type {
  EffectLimits,
  EffectProfileEntry,
  EffectProfileInput,
  EffectSpec,
  KeyEffectPreview,
  Script,
  ScriptCommandClass,
  TerminalAttached,
  TerminalProgram,
  TerminalSession,
  TerminalSize,
  TerminalStart,
  ScriptGrants,
  ScriptReview,
  ScriptSettings,
  ScriptUsage,
  StoredScript,
  ActionInstance,
  ContextIssue,
  ActionReference,
  ActionParameters,
  ActionResult,
  ActionType,
  AgentConnection,
  CatalogEntry,
  CatalogFilter,
  ControlFace,
  ControlId,
  FolderCountdown,
  IconInfo,
  VisualLibrary,
  LivePreview,
  MarqueePreview,
  PageChange,
  PageTree,
  CredentialInfo,
  Conversion,
  GraphIssue,
  ExecutionRecord,
  ExecutionSummary,
  DeviceLayout,
  DeviceModel,
  ExportResult,
  GestureTimings,
  ImportOptions,
  ImportPreview,
  ImportSummary,
  LaunchView,
  LogView,
  DiagnosticsPreview,
  SavedDiagnostics,
  SecurityPolicy,
  SecurityView,
  WindowSpec,
  InstalledApp,
  MachineConfig,
  MigrationNote,
  ModuleInfo,
  Overview,
  ProfileLayoutEntry,
  ProfileSummary,
  ProfilesView,
  ProfileView,
  PreviewItem,
  DetectedIdes,
  IdeSettings,
  OpenedRepository,
  Project,
  ProjectVariableDefinition,
  ProjectVariableState,
  RepositoryCommand,
  ReferencePreview,
  ResolutionContext,
  ResourceCheck,
  ResourceKind,
  Saved,
  ScopeKey,
  SharedLayoutSummary,
  SharedVariable,
  UpdateInfo,
  UpdatePreferences,
  ReferenceChangeResult,
  ReferenceSelection,
  UpdateState,
  VariableDefinition,
  VariableValue,
  Workflow,
  WorkflowFileImport,
  WorkflowRevision,
  WorkflowRevisionDetail,
  WorkflowDeleteConfirmation,
  WorkflowReport,
  WorkSessionSettings,
  WorkSessionSnapshot,
  WorkSessionSummary,
  BackToWork,
  CallsPageKind,
  CallsStatus,
  DeviceId,
  InteractionAnswer,
  PendingRun,
  TranscriptEntry,
  WorkflowTest,
} from "./types"

export interface ActionInput {
  name: string
  actionType: string
  parameters: ActionParameters
  description: string
  icon: string | null
  label: string | null
}

export interface ProjectInput {
  key: string
  name: string
  resources: Record<string, string>
  /** Left out: the stored repositories are kept as they are. */
  repositories?: RepositoryInput[]
  defaultRepository?: string | null
  /** Left out: the system default. */
  defaultIde?: IdeSettings
}

/**
 * A repository as the form saves it. Remotes are kept by the backend, by
 * id; `remoteUrl` changes only the one typed by hand.
 */
export interface RepositoryInput {
  id?: string
  key: string
  name: string
  /** Left out for a new one: the backend makes a key no binding uses. */
  resource?: string
  description?: string
  /**
   * The URL of the remote typed by hand (the first without a connection):
   * left out, it stays as stored; `""` removes it; another URL sets it,
   * adding `origin` when there is none.
   */
  remoteUrl?: string
  ide?: IdeSettings
  workingDirectory?: string
  commands?: RepositoryCommand[]
}

/** Typed wrappers around the backend commands. */
export const api = {
  /** Opens or focuses a window; a workspace window (the settings) at `page`. */
  openWindow: (id: string, page?: string) =>
    invoke<null>("open_window", page === undefined ? { id } : { id, page }),
  currentWindow: () => invoke<WindowSpec | null>("current_window"),
  fitWindow: (width: number, height: number, viewportWidth: number, viewportHeight: number) =>
    invoke<[number, number]>("fit_window", { width, height, viewportWidth, viewportHeight }),
  closeWindow: () => invoke<null>("close_window"),
  showMainWindow: () => invoke<boolean>("show_main_window"),
  titlebarDoubleClick: () => invoke<null>("titlebar_double_click"),
  /** Right edge of the macOS traffic lights in points; null without overlay controls. */
  windowControlsInset: () => invoke<number | null>("window_controls_inset"),
  finishSecurityPrompt: () => invoke<null>("finish_security_prompt"),
  lastWorkflowReport: () => invoke<WorkflowReport | null>("last_workflow_report"),

  securityStatus: () => invoke<SecurityView>("security_status"),
  setupPassword: (password: string, confirmation: string) =>
    invoke<SecurityView>("setup_password", { input: { password, confirmation } }),
  unlock: (password: string) => invoke<SecurityView>("unlock", { password }),
  /** Opens a system-managed configuration (after a lock: with the system check). */
  systemUnlock: () => invoke<SecurityView>("system_unlock"),
  /** The authentication the security policy asks for; `null` without a password. */
  confirmIdentity: (password: string | null) =>
    invoke<SecurityView>("confirm_identity", { password }),
  /** Authenticates for the next sensitive operation. */
  authenticate: (password: string | null) => invoke<null>("authenticate", { password }),
  usePassword: (password: string, confirmation: string) =>
    invoke<SecurityView>("use_password", { input: { password, confirmation } }),
  useSystemKey: () => invoke<SecurityView>("use_system_key"),
  /** Moves the key file of a missing database aside and starts over. */
  startNewConfiguration: () => invoke<SecurityView>("start_new_configuration"),
  setSecurityPolicy: (policy: SecurityPolicy) =>
    invoke<SecurityView>("set_security_policy", { policy }),
  encryptLegacyDatabase: (password: string, confirmation: string) =>
    invoke<SecurityView>("encrypt_legacy_database", { input: { password, confirmation } }),
  changePassword: (current: string, password: string, confirmation: string) =>
    invoke<SecurityView>("change_password", { input: { current, password, confirmation } }),
  lock: () => invoke<SecurityView>("lock"),
  removeUnencryptedCopies: () => invoke<SecurityView>("remove_unencrypted_copies"),

  exportConfiguration: (request: {
    path: string
    password: string
    confirmation: string
    profiles: string[] | null
    includeModuleSettings: boolean
    includeAppSettings: boolean
  }) => invoke<ExportResult>("export_configuration", { request }),
  readAgentLog: (lines: number) => invoke<LogView>("read_agent_log", { lines }),
  prepareDiagnostics: () => invoke<DiagnosticsPreview>("prepare_diagnostics"),
  /** Opens the save dialog in the app; `null` when the user cancelled. */
  saveDiagnostics: (token: string, title: string, fileType: string) =>
    invoke<SavedDiagnostics | null>("save_diagnostics", { token, title, fileType }),
  discardDiagnostics: () => invoke<null>("discard_diagnostics"),
  previewImport: (path: string, password: string) =>
    invoke<{ token: number; preview: ImportPreview }>("preview_import", { path, password }),
  applyImport: (token: number, options: ImportOptions) =>
    invoke<ImportSummary>("apply_import", { token, options }),
  cancelImport: () => invoke<null>("cancel_import"),

  getOverview: () => invoke<Overview>("get_overview"),
  launchInfo: () => invoke<LaunchView>("launch_info"),
  listActionTypes: () => invoke<ActionType[]>("list_action_types"),
  listDeviceModels: () => invoke<DeviceModel[]>("list_device_models"),
  migrationNotes: () => invoke<MigrationNote[]>("migration_notes"),

  listModules: () => invoke<ModuleInfo[]>("list_modules"),
  setModuleEnabled: (moduleId: string, enabled: boolean) =>
    invoke<ModuleInfo[]>("set_module_enabled", { moduleId, enabled }),
  setModuleConfig: (moduleId: string, config: ActionParameters) =>
    invoke<ModuleInfo[]>("set_module_config", { moduleId, config }),

  /** Stored credentials, never with their secrets. */
  listCredentials: () => invoke<CredentialInfo[]>("list_credentials"),
  /** Without `secret`, only the description of an existing credential changes. */
  setCredential: (id: string, description: string, secret: string | null) =>
    invoke<CredentialInfo[]>("set_credential", { id, description, secret }),
  deleteCredential: (id: string) => invoke<CredentialInfo[]>("delete_credential", { id }),

  /**
   * Shared variables with the values that apply to `profileId` (global
   * ones only without a profile); sensitive values are left out.
   */
  listSharedVariables: (profileId: string | null) =>
    invoke<SharedVariable[]>("list_shared_variables", { profileId }),
  /** Creates or updates a definition; keys cannot be renamed. Refuses retyping a used variable. */
  saveSharedVariable: (definition: VariableDefinition) =>
    invoke<null>("save_shared_variable", { definition }),
  /** Refused while the variable is used. */
  deleteSharedVariable: (key: string) => invoke<null>("delete_shared_variable", { key }),
  setSharedVariableValue: (key: string, scope: ScopeKey, value: VariableValue) =>
    invoke<null>("set_shared_variable_value", { key, scope, value }),
  clearSharedVariableValue: (key: string, scope: ScopeKey) =>
    invoke<null>("clear_shared_variable_value", { key, scope }),

  listProfiles: () => invoke<ProfilesView>("list_profiles"),
  getProfile: (profileId: string) => invoke<ProfileView>("get_profile", { profileId }),
  createProfile: (name: string, description: string) =>
    invoke<ProfileSummary>("create_profile", { name, description }),
  updateProfileDetails: (profileId: string, name: string, description: string) =>
    invoke<null>("update_profile_details", { profileId, name, description }),
  duplicateProfile: (profileId: string, name: string) =>
    invoke<ProfileSummary>("duplicate_profile", { profileId, name }),
  deleteProfile: (profileId: string) => invoke<null>("delete_profile", { profileId }),
  setActiveProfile: (profileId: string) => invoke<null>("set_active_profile", { profileId }),
  setDefaultProject: (profileId: string, projectId: string | null) =>
    invoke<null>("set_default_project", { profileId, projectId }),

  // Shared layouts: stored once, assigned to any number of profiles.
  listSharedLayouts: () => invoke<SharedLayoutSummary[]>("list_shared_layouts"),
  /** `assignTo`: the profile to assign it to; `null` leaves it unassigned. */
  createSharedLayout: (modelId: string, name: string, assignTo: string | null) =>
    invoke<SharedLayoutSummary>("create_shared_layout", { modelId, name, assignTo }),
  renameSharedLayout: (layoutId: string, name: string) =>
    invoke<null>("rename_shared_layout", { layoutId, name }),
  /** An independent copy (new layout and page ids); its keys run the same actions. */
  duplicateSharedLayout: (layoutId: string, name: string, assignTo: string | null) =>
    invoke<SharedLayoutSummary>("duplicate_shared_layout", { layoutId, name, assignTo }),
  /**
   * `confirmedProfiles`: exactly the profiles using it, as shown to the
   * user; refused if they changed meanwhile. Never deletes profiles.
   */
  deleteSharedLayout: (layoutId: string, confirmedProfiles: string[]) =>
    invoke<null>("delete_shared_layout", { layoutId, confirmedProfiles }),
  /** Appends it to the profile's layouts; refused for an unknown device model. */
  assignLayout: (profileId: string, layoutId: string) =>
    invoke<null>("assign_layout", { profileId, layoutId }),
  /** Removes it from the profile; the layout itself is kept. */
  unassignLayout: (profileId: string, layoutId: string) =>
    invoke<null>("unassign_layout", { profileId, layoutId }),
  /** `order`: every assigned layout id once. */
  reorderProfileLayouts: (profileId: string, order: string[]) =>
    invoke<null>("reorder_profile_layouts", { profileId, order }),
  /** Makes it the profile's layout for its device model. */
  setDefaultLayout: (profileId: string, layoutId: string) =>
    invoke<null>("set_default_layout", { profileId, layoutId }),
  /** The profile's layouts, in its order. */
  profileLayouts: (profileId: string) =>
    invoke<ProfileLayoutEntry[]>("profile_layouts", { profileId }),

  createAction: (profileId: string, action: ActionInput) =>
    invoke<SavedAction>("create_action", { profileId, action }),
  updateAction: (profileId: string, action: ActionInstance) =>
    invoke<SavedAction>("update_action", { profileId, action }),
  duplicateAction: (profileId: string, actionId: string, name: string) =>
    invoke<SavedAction>("duplicate_action", { profileId, actionId, name }),
  deleteAction: (profileId: string, actionId: string) =>
    invoke<null>("delete_action", { profileId, actionId }),
  runAction: (profileId: string, actionId: string) =>
    invoke<ActionResult>("run_action", { profileId, actionId }),
  /**
   * Presses `control` of a connected device in the agent as the user would,
   * while it shows `page` of `layout` in `profile`; `confirmed` after the
   * user approved a `confirmationRequired` answer.
   */
  simulatePress: (
    device: import("./types").DeviceId,
    profile: string,
    layout: string,
    page: string,
    control: import("./types").ControlId,
    kind: import("./types").PressKind,
    confirmed = false,
  ) =>
    invoke<import("./types").SimulatePressResult>("simulate_press", {
      device,
      profile,
      layout,
      page,
      control,
      kind,
      confirmed,
    }),
  /** Every place that uses an action, triggers of workflows that run it included. */
  actionReferences: (profileId: string, actionId: string) =>
    invoke<ActionReference[]>("action_references", { profileId, actionId }),
  /** Points the selected uses of an action at `replacement`. */
  replaceActionReferences: (
    profileId: string,
    actionId: string,
    replacement: string,
    selection: ReferenceSelection,
  ) =>
    invoke<ReferenceChangeResult>("replace_action_references", {
      profileId,
      actionId,
      replacement,
      selection,
    }),
  /** Clears the selected key bindings and removes the selected steps; refuses graph nodes. */
  unbindActionReferences: (profileId: string, actionId: string, selection: ReferenceSelection) =>
    invoke<ReferenceChangeResult>("unbind_action_references", { profileId, actionId, selection }),

  /**
   * Resolves once the agent has read the workflow, so it can be started right away.
   * `contextIssues`: steps or nodes whose action is not meant for them; reported only.
   */
  saveWorkflow: (profileId: string, workflow: Workflow) =>
    invoke<Saved<Workflow & { contextIssues?: ContextIssue[]; incomplete?: IncompleteUse[] }>>(
      "save_workflow",
      {
        profileId,
        workflow,
      },
    ),
  duplicateWorkflow: (profileId: string, workflowId: string, name: string) =>
    invoke<Workflow>("duplicate_workflow", { profileId, workflowId, name }),
  /**
   * Deletes a workflow. Without `confirm`, one that something refers to is
   * refused with `invalid.workflowInUse` ({@link WorkflowInUseParams}); with
   * it, the delete fails with `invalid.workflowReferencesChanged` when the
   * references are no longer those the fingerprint names. Keys and gestures
   * that start it stay ("Workflow missing") unless `clearBindings`.
   */
  deleteWorkflow: (profileId: string, workflowId: string, confirm?: WorkflowDeleteConfirmation) =>
    invoke<Saved<{ cleared: number; clearedWorkSession: number }>>("delete_workflow", {
      profileId,
      workflowId,
      confirm: confirm ?? null,
    }),
  validateWorkflowGraph: (profileId: string, workflow: Workflow) =>
    invoke<GraphIssue[]>("validate_workflow_graph", { profileId, workflow }),
  // Workflow revisions (protocol 26, docs/workflow-graphs.md "Revisions"):
  // Save publishes a new revision (as `saveWorkflow` always did); a draft
  // is kept apart and never runs from a key or a trigger. Published
  // revisions never change; restoring one publishes a copy of it.
  // Each answers the workflow's revisions as they are afterwards, newest
  // first (the active profile's workflows only).
  listWorkflowRevisions: (profileId: string, workflowId: string) =>
    invoke<WorkflowRevision[]>("list_workflow_revisions", { profileId, workflowId }),
  /** One revision (the draft too) with its definition. */
  getWorkflowRevision: (profileId: string, workflowId: string, revision: number) =>
    invoke<WorkflowRevisionDetail>("get_workflow_revision", { profileId, workflowId, revision }),
  /** Keeps `workflow` as the workflow's draft; nothing that runs changes. */
  saveWorkflowDraft: (profileId: string, workflow: Workflow) =>
    invoke<WorkflowRevision[]>("save_workflow_draft", { profileId, workflow }),
  /** Publishes the draft as the next revision; new runs start on it. */
  publishWorkflowDraft: (profileId: string, workflowId: string, note?: string) =>
    invoke<WorkflowRevision[]>("publish_workflow_draft", {
      profileId,
      workflowId,
      note: note ?? null,
    }),
  discardWorkflowDraft: (profileId: string, workflowId: string) =>
    invoke<WorkflowRevision[]>("discard_workflow_draft", { profileId, workflowId }),
  /** Publishes a copy of `revision` as the next one (history is never rewritten). */
  restoreWorkflowRevision: (profileId: string, workflowId: string, revision: number) =>
    invoke<WorkflowRevision[]>("restore_workflow_revision", {
      profileId,
      workflowId,
      revision,
    }),
  /** A disabled workflow does not start; its paused runs can still be answered. */
  setWorkflowEnabled: (profileId: string, workflowId: string, enabled: boolean) =>
    invoke<WorkflowRevision[]>("set_workflow_enabled", { profileId, workflowId, enabled }),
  /**
   * Writes the workflow as a `deckpilot.workflow` file at `path`: its head,
   * or `revision` (0: the draft). The file never holds a program, its
   * arguments or a secret.
   */
  exportWorkflowFile: (profileId: string, workflowId: string, path: string, revision?: number) =>
    invoke<null>("export_workflow_file", {
      profileId,
      workflowId,
      revision: revision ?? null,
      path,
    }),
  /**
   * Reads a `deckpilot.workflow` file into a draft (revision 0, never
   * published, triggers paused): of the workflow `replace`, or of a new
   * one, which joins the profile when its draft is published.
   */
  importWorkflowFile: (profileId: string, path: string, replace?: string) =>
    invoke<WorkflowFileImport>("import_workflow_file", {
      profileId,
      path,
      replace: replace ?? null,
    }),
  convertWorkflow: (profileId: string, workflow: Workflow) =>
    invoke<Conversion>("convert_workflow", { profileId, workflow }),
  startWorkflow: (profileId: string, workflowId: string) =>
    invoke<ExecutionSummary>("start_workflow", { profileId, workflowId }),
  cancelExecution: (executionId: string) => invoke<null>("cancel_execution", { executionId }),
  listExecutions: (workflowId?: string, limit?: number) =>
    invoke<ExecutionSummary[]>("list_executions", { workflowId, limit }),
  getExecution: (executionId: string) => invoke<ExecutionRecord>("get_execution", { executionId }),
  clearExecutionHistory: (workflowId?: string) =>
    invoke<null>("clear_execution_history", { workflowId }),
  // Paused workflow runs (protocol 24, docs/workflow-graphs.md "Interactive
  // nodes"): empty without an agent of protocol 24.
  listPendingInteractions: () => invoke<PendingRun[]>("list_pending_interactions"),
  /** Rejects with the agent's reason when the answer does not fit. */
  answerInteraction: (executionId: string, node: string, answer: InteractionAnswer) =>
    invoke<null>("answer_interaction", { executionId, node, answer }),
  /** The run as it is now; `null` when the tick completed a checklist that continued. */
  setChecklistItem: (executionId: string, node: string, item: string, checked: boolean) =>
    invoke<PendingRun | null>("set_checklist_item", { executionId, node, item, checked }),
  // Decision workflows (protocol 26, docs/workflow-graphs.md "Decision
  // nodes"): going back in a paused run, its transcript and test runs.
  /** Back to the earlier question `node`; refused (`rewindRefused`) after a side effect. */
  rewindInteraction: (executionId: string, node: string) =>
    invoke<null>("rewind_interaction", { executionId, node }),
  /** What the run asked and the answers given; sensitive answers masked by the agent. */
  getRunTranscript: (executionId: string) =>
    invoke<TranscriptEntry[]>("get_run_transcript", { executionId }),
  /** A test run: mocked side effects; never a normal run (`startWorkflow`). */
  startWorkflowTest: (profileId: string, test: WorkflowTest) =>
    invoke<ExecutionSummary>("start_workflow_test", { profileId, test }),
  runWorkflow: (profileId: string, workflowId: string) =>
    invoke<WorkflowReport>("run_workflow", { profileId, workflowId }),

  listScripts: (profileId: string) => invoke<StoredScript[]>("list_scripts", { profileId }),
  /** A new script: trusted (made here), with no permissions. */
  createScript: (
    profileId: string,
    script: { name: string; source?: string; settings?: ScriptSettings },
  ) => invoke<Script>("create_script", { profileId, script }),
  /** The editor's save, from `script.revision`; refused when it is older. */
  saveScript: (profileId: string, script: Script) =>
    invoke<Script>("save_script", { profileId, script }),
  /** A copy with a new id and no trust or permissions. */
  duplicateScript: (profileId: string, scriptId: string) =>
    invoke<Script>("duplicate_script", { profileId, scriptId }),
  scriptUsages: (profileId: string, scriptId: string) =>
    invoke<ScriptUsage[]>("script_usages_of", { profileId, scriptId }),
  deleteScript: (profileId: string, scriptId: string, clearKeys: boolean) =>
    invoke<null>("delete_script", { profileId, scriptId, clearKeys }),
  reviewScript: (profileId: string, scriptId: string) =>
    invoke<ScriptReview>("review_script", { profileId, scriptId }),
  /** Names the hash of the source and the permissions the review showed. */
  trustScript: (profileId: string, scriptId: string, sourceSha256: string, grants: ScriptGrants) =>
    invoke<null>("trust_script", { profileId, scriptId, sourceSha256, grants }),
  setScriptGrants: (profileId: string, scriptId: string, grants: ScriptGrants) =>
    invoke<null>("set_script_grants", { profileId, scriptId, grants }),
  revokeScriptGrants: (profileId: string, scriptId: string) =>
    invoke<null>("revoke_script_grants", { profileId, scriptId }),
  scriptCommandClass: (command: string) =>
    invoke<ScriptCommandClass>("script_command_class", { command }),

  createProject: (profileId: string, project: ProjectInput) =>
    invoke<Project>("create_project", { profileId, project }),
  updateProject: (profileId: string, projectId: string, project: ProjectInput) =>
    invoke<Project>("update_project", { profileId, projectId, project }),
  moveProject: (profileId: string, projectId: string, index: number) =>
    invoke<null>("move_project", { profileId, projectId, index }),
  deleteProject: (profileId: string, projectId: string) =>
    invoke<null>("delete_project", { profileId, projectId }),
  /** Marks the default repository and points the `repository` role at it (R2). */
  setDefaultRepository: (profileId: string, projectId: string, repositoryId: string | null) =>
    invoke<Project>("set_default_repository", { profileId, projectId, repositoryId }),
  // Project variables (docs/variables.md, "Project variables"): the
  // definitions are database-wide, each project's own values per profile.
  listProjectVariables: () => invoke<ProjectVariableDefinition[]>("list_project_variables"),
  /**
   * Replaces every definition, in order; one left out is deleted with its
   * values. `expected`: the list as loaded; refused
   * (`invalid.projectVariablesChanged`) when the stored one differs.
   */
  saveProjectVariables: (
    definitions: ProjectVariableDefinition[],
    expected?: ProjectVariableDefinition[],
  ) => invoke<ProjectVariableDefinition[]>("save_project_variables", { definitions, expected }),
  projectVariableValues: (profileId: string, projectId: string) =>
    invoke<ProjectVariableState[]>("project_variable_values", { profileId, projectId }),
  /** Sets a project's own value (an override; `""` is a value) or removes it (`null`). */
  setProjectVariableValue: (
    profileId: string,
    projectId: string,
    key: string,
    value: VariableValue | null,
  ) =>
    invoke<ProjectVariableState>("set_project_variable_value", {
      profileId,
      projectId,
      key,
      value,
    }),
  /** Where PhpStorm and VS Code are installed on this computer. */
  detectIdes: () => invoke<DetectedIdes>("detect_ides"),
  /** Opens a saved repository in its IDE (repository, then project, then the system default). */
  openRepository: (profileId: string, projectId: string, repositoryId: string) =>
    invoke<OpenedRepository>("open_repository", { profileId, projectId, repositoryId }),
  copyProject: (profileId: string, projectId: string, targetProfileId: string) =>
    invoke<Project>("copy_project", { profileId, projectId, targetProfileId }),
  cycleProject: (profileId: string, direction: "next" | "previous") =>
    invoke<string | null>("cycle_project", { profileId, direction }),
  selectProject: (profileId: string, projectId: string) =>
    invoke<null>("select_project", { profileId, projectId }),

  /**
   * References the variable picker can insert in `context`: metadata only,
   * never values. Forwarded to the agent (protocol 7); rejects with "not
   * supported" for an older agent.
   */
  listVariables: (context: ResolutionContext, filter: CatalogFilter) =>
    invoke<CatalogEntry[]>("list_variables", { context, filter }),
  /**
   * What the agent's resolver makes of each reference in `context`. The only
   * source of variable values in the app; sensitive values come back redacted.
   */
  previewReferences: (context: ResolutionContext, items: PreviewItem[]) =>
    invoke<ReferencePreview[]>("preview_references", { context, items }),

  getMachineConfig: () => invoke<MachineConfig>("get_machine_config"),
  setResourceBinding: (key: string, kind: ResourceKind, value: string) =>
    invoke<MachineConfig>("set_resource_binding", { key, kind, value }),
  removeResourceBinding: (key: string) => invoke<MachineConfig>("remove_resource_binding", { key }),
  /** This computer's installed applications, for the application and browser pickers. */
  listApplications: () => invoke<InstalledApp[]>("list_applications"),
  /** The installed browsers and the system's default (its id). */
  listBrowsers: () => invoke<{ browsers: InstalledApp[]; default?: string }>("list_browsers"),
  /** A listed application's icon as a small PNG data URL, or `null`. */
  applicationIcon: (id: string) => invoke<string | null>("application_icon", { id }),
  /**
   * Whether a bound application is still installed on this computer; `null`
   * when that cannot be checked (an AppUserModelID, a bare name).
   */
  applicationPresent: (id: string) => invoke<boolean | null>("application_present", { id }),
  /**
   * Whether what resource `key` is bound to on this computer is still there
   * (a picked file, folder or application): `missing` when it was moved or
   * deleted, `unchecked` when it cannot be checked.
   */
  resourceStatus: (key: string) => invoke<ResourceStatus>("resource_status", { key }),
  /** A picked application file as a binding stores it (bundle id, App Paths name, desktop id, path). */
  describeApplication: (path: string) => invoke<InstalledApp>("describe_application", { path }),
  /** This computer's default gesture timings (`gestures.defaults`). */
  getGestureDefaults: () => invoke<GestureTimings>("get_gesture_defaults"),
  setGestureDefaults: (timings: GestureTimings) =>
    invoke<GestureTimings>("set_gesture_defaults", { timings }),
  checkResources: (profileId: string) => invoke<ResourceCheck[]>("check_resources", { profileId }),

  createLayout: (profileId: string, modelId: string, name: string, generate: boolean) =>
    invoke<DeviceLayout>("create_layout", { profileId, modelId, name, generate }),
  /**
   * Resolves once the agent has read the layout, so its keys work right away.
   * `incompatible`: stored bindings kept although their action cannot run
   * from their control (new ones are refused). `contextIssues`: bindings
   * whose action is not meant for their context; reported only, they are
   * saved and run.
   */
  saveLayout: (profileId: string, layout: DeviceLayout) =>
    invoke<
      Saved<
        DeviceLayout & {
          incompatible?: string[]
          contextIssues?: ContextIssue[]
          incomplete?: IncompleteUse[]
        }
      >
    >("save_layout", {
      profileId,
      layout,
    }),
  duplicateLayout: (profileId: string, layoutId: string, name: string) =>
    invoke<string>("duplicate_layout", { profileId, layoutId, name }),
  deleteLayout: (profileId: string, layoutId: string) =>
    invoke<null>("delete_layout", { profileId, layoutId }),
  activateLayout: (profileId: string, layoutId: string) =>
    invoke<null>("activate_layout", { profileId, layoutId }),
  previewLayout: (
    profileId: string,
    layout: DeviceLayout,
    pageId: string,
    projectId: string | null,
    render?: boolean,
    /** Live key states the agent reported (`watchKeyStates`). */
    live?: LivePreview | null,
    /**
     * With `render`: the width a key is shown at in device pixels (CSS
     * pixels times the display's pixel ratio); the images are drawn at that
     * size. Without it, at the device's own size.
     */
    keyPixels?: number | null,
    /**
     * The agent's Auto Exit countdown of this page (live preview: the
     * device shows it): drawn on the folder's protected Back key.
     */
    folderCountdown?: FolderCountdown | null,
  ) =>
    invoke<ControlFace[]>("preview_layout", {
      profileId,
      layout,
      pageId,
      projectId,
      render,
      live: live ?? null,
      keyPixels: keyPixels ?? null,
      folderCountdown: folderCountdown ?? null,
    }),
  /**
   * One cycle of the scrolling title of `control` as the device shows it,
   * drawn `keyPixels` wide (as `previewLayout`); `null` when it does not
   * scroll (docs/key-text.md).
   */
  previewMarquee: (
    profileId: string,
    layout: DeviceLayout,
    pageId: string,
    control: ControlId,
    live?: LivePreview | null,
    keyPixels?: number | null,
  ) =>
    invoke<MarqueePreview | null>("preview_marquee", {
      profileId,
      layout,
      pageId,
      control,
      projectId: null,
      live: live ?? null,
      keyPixels: keyPixels ?? null,
    }),
  /**
   * Watches the agent's live states of these actions' keys, replacing the
   * previous watch; none stops. Returns the watch's number, which its
   * `key-states` events carry (layout-editor/use-live-key-states.ts).
   */
  watchKeyStates: (profileId: string, actions: string[]) =>
    invoke<number>("watch_key_states", { profileId, actions }),

  // Key effects (IPC protocol 28, docs/key-effects.md). Profiles go through
  // the agent; previews are drawn by the app with the device's timing.
  listEffectProfiles: () => invoke<EffectProfileEntry[]>("list_effect_profiles"),
  /** Creates (no id, no revision) or changes (the revision it was edited from) a profile. */
  saveEffectProfile: (profile: EffectProfileInput, expectedRevision: number | null) =>
    invoke<EffectProfileEntry>("save_effect_profile", { profile, expectedRevision }),
  /** Refused while an action, layout or workflow uses it. */
  deleteEffectProfile: (id: string) => invoke<null>("delete_effect_profile", { id }),
  /** The engine's bounds of every effect parameter. */
  keyEffectLimits: () => invoke<EffectLimits>("key_effect_limits"),
  /**
   * The frames of `spec` as the device shows them, `keyPixels` wide: over a
   * sample key, or with `overlay` only the border, to lay over a key image.
   */
  previewKeyEffect: (spec: EffectSpec, keyPixels: number | null, overlay = false) =>
    invoke<KeyEffectPreview>("preview_key_effect", { spec, keyPixels, overlay }),
  /**
   * Watches the effects on the keys of a page of a device, replacing the
   * previous watch; no device stops. Returns the watch's number, which its
   * `key-effects` events carry (settings/key-effects/use-key-effect-overlays.tsx).
   */
  watchKeyEffects: (
    device: { model: string; serial: string } | null,
    layoutId: string | null,
    pageId: string | null,
  ) => invoke<number>("watch_key_effects", { device, layoutId, pageId }),
  /**
   * Begins the live preview of `layoutId` on `device` (IPC protocol 16),
   * replacing the running one; returns the session's number, which its
   * `live-preview` events carry (layout-editor/use-live-preview.ts).
   */
  livePreviewBegin: (device: import("./types").DeviceId, profileId: string, layoutId: string) =>
    invoke<number>("live_preview_begin", { device, profileId, layoutId }),
  /** The editor's latest draft (`revision` grows) and/or its navigation. */
  livePreviewUpdate: (
    session: number,
    update: {
      revision?: number
      layout?: DeviceLayout
      navigation?: import("./types").LiveNavigation
    },
  ) =>
    invoke<boolean>("live_preview_update", {
      session,
      revision: update.revision ?? null,
      layout: update.layout ?? null,
      navigation: update.navigation ?? null,
    }),
  /** Ends the session: the device shows the saved configuration again. */
  livePreviewEnd: (session: number) => invoke<null>("live_preview_end", { session }),
  pageTree: (layout: DeviceLayout) => invoke<PageTree>("page_tree", { layout }),
  reorderPages: (profileId: string, layoutId: string, order: string[]) =>
    invoke<DeviceLayout>("reorder_pages", { profileId, layoutId, order }),
  /** Without a target layout: into another folder (null parent: top level). */
  movePage: (
    profileId: string,
    layoutId: string,
    pageId: string,
    targetLayoutId?: string | null,
    parentId?: string | null,
  ) => invoke<PageChange>("move_page", { profileId, layoutId, pageId, targetLayoutId, parentId }),
  copyPage: (
    profileId: string,
    layoutId: string,
    pageId: string,
    targetLayoutId?: string | null,
    parentId?: string | null,
  ) => invoke<PageChange>("copy_page", { profileId, layoutId, pageId, targetLayoutId, parentId }),
  listIcons: (profileId: string) => invoke<IconInfo[]>("list_icons", { profileId }),
  /** DeckPilot's icons and gradients, and the installed plugins' assets. */
  visualLibrary: () => invoke<VisualLibrary>("visual_library"),
  /** The fonts key titles may use: those built into the renderer. */
  titleFonts: () => invoke<import("./types").TitleFont[]>("title_fonts"),
  /** `data`: the PNG or JPEG file as base64 (at most 2 MiB). */
  importIcon: (profileId: string, name: string, data: string) =>
    invoke<IconInfo>("import_icon", { profileId, name, data }),
  deleteIcon: (profileId: string, iconId: string) =>
    invoke<null>("delete_icon", { profileId, iconId }),

  agentStatus: () => invoke<AgentConnection>("agent_status"),
  startAgent: () => invoke<AgentConnection>("start_agent"),
  stopAgent: () => invoke<null>("stop_agent"),
  /** Refused while workflows run unless `interruptRunning` confirms ending them. */
  restartAgent: (interruptRunning = false) =>
    invoke<AgentConnection>("restart_agent", { interruptRunning }),
  refreshDevices: () => invoke<null>("refresh_devices"),
  setBrightness: (percent: number) => invoke<null>("set_brightness", { percent }),
  getAutostart: () => invoke<boolean>("get_autostart"),
  setAutostart: (enabled: boolean) => invoke<boolean>("set_autostart", { enabled }),

  updateState: () => invoke<UpdateState>("update_state"),
  checkForUpdates: () => invoke<UpdateInfo | null>("check_for_updates"),
  downloadUpdate: () => invoke<null>("download_update"),
  installUpdate: () => invoke<null>("install_update"),
  setUpdatePreferences: (preferences: UpdatePreferences) =>
    invoke<UpdateState>("set_update_preferences", { preferences }),

  // Work sessions (protocol 8, docs/gestures-and-work-session.md §9). There
  // is deliberately no command that starts, verifies or finishes a session:
  // only its key does (D11). With an agent below protocol 8 they reject with
  // "not supported".
  getWorkSession: () => invoke<WorkSessionSnapshot>("get_work_session"),
  /** Newest first; `before`: only sessions requested before this time (ms). */
  listWorkSessions: (limit: number, before?: number) =>
    invoke<WorkSessionSummary[]>("list_work_sessions", { limit, before }),
  /** Keeps a flagged gap counted (`count`) or excludes it from the session (D8). */
  resolveWorkSessionReview: (session: string, review: number, count: boolean) =>
    invoke<WorkSessionSummary>("resolve_work_session_review", { session, review, count }),
  clearWorkSessionNotices: (session: string | null) =>
    invoke<WorkSessionSnapshot>("clear_work_session_notices", { session }),
  getWorkSessionSettings: (profileId: string) =>
    invoke<WorkSessionSettings>("get_work_session_settings", { profileId }),
  /** Validates the workflows against their contracts before it writes. */
  saveWorkSessionSettings: (profileId: string, settings: WorkSessionSettings) =>
    invoke<WorkSessionSettings>("save_work_session_settings", { profileId, settings }),

  // Calls (protocol 19, docs/calls.md). The agent owns Calls; with an agent
  // below protocol 19 they reject with "callsAgentTooOld".
  getCallsStatus: () => invoke<CallsStatus>("get_calls_status"),
  setCallsOverlay: (device: DeviceId, on: boolean) =>
    invoke<CallsStatus>("set_calls_overlay", { device, on }),
  /** Keeps the user's version as `copyName` first; answers the copy's id. */
  restoreCallsLayout: (model: string, copyName: string) =>
    invoke<string | null>("restore_calls_layout", { model, copyName }),
  setCallsBackToWork: (model: string, back: BackToWork) =>
    invoke<CallsStatus>("set_calls_back_to_work", { model, back }),
  // The editor's preview of a call page on a device (fixed content, no
  // call): on a connection of its own in the backend, one at a time.
  callsPreviewBegin: (device: DeviceId, page: CallsPageKind) =>
    invoke<null>("calls_preview_begin", { device, page }),
  callsPreviewEnd: () => invoke<null>("calls_preview_end"),

  // Terminal sessions (protocol 23, docs/terminal.md). The agent owns them;
  // these go over the backend's viewer connection, and with an agent below
  // protocol 23 they reject with "terminalAgentTooOld".
  terminalList: () => invoke<TerminalSession[]>("terminal_list"),
  terminalStart: (start: TerminalStart) => invoke<TerminalSession>("terminal_start", { start }),
  /** The session's output follows as `agent-terminal` events, from what it kept on. */
  terminalAttach: (session: number) => invoke<TerminalAttached>("terminal_attach", { session }),
  terminalDetach: (session: number) => invoke<null>("terminal_detach", { session }),
  terminalInput: (session: number, data: string) =>
    invoke<null>("terminal_input", { session, data }),
  /** A password: written to the program only, never logged or kept. */
  terminalSecureInput: (session: number, data: string) =>
    invoke<null>("terminal_secure_input", { session, data }),
  terminalResize: (session: number, size: TerminalSize) =>
    invoke<null>("terminal_resize", { session, size }),
  terminalInterrupt: (session: number) => invoke<null>("terminal_interrupt", { session }),
  terminalTerminate: (session: number) => invoke<null>("terminal_terminate", { session }),
  terminalClose: (session: number) => invoke<null>("terminal_close", { session }),
  /** Which file a program is and whether sessions may run it. */
  terminalResolveProgram: (program: string) =>
    invoke<TerminalProgram>("terminal_resolve_program", { program }),
}

/** Backend event carrying the latest {@link AgentConnection}. */
/** The backend's answer to a sensitive operation without a fresh authentication. */
export const AUTHENTICATION_REQUIRED = "authentication required"
/** Its code (`CommandError::AuthenticationRequired`). */
export const AUTHENTICATION_REQUIRED_CODE = "authenticationRequired"

/** Whether the backend asks for a fresh authentication (by code; the text from older builds). */
export function isAuthenticationRequired(error: unknown): boolean {
  const code = errorCode(error)
  if (code !== undefined) return code === AUTHENTICATION_REQUIRED_CODE
  return rawErrorMessage(error) === AUTHENTICATION_REQUIRED
}

/** Sent to every window after imported data was written. */
export const CONFIGURATION_CHANGED_EVENT = "deckpilot://configuration-changed"
/** Asks the main window to show a page (payload: the page id). */
export const NAVIGATE_EVENT = "deckpilot://navigate"

/** Sent to every window when the configuration was locked or unlocked. */
export const SECURITY_CHANGED_EVENT = "deckpilot://security-changed"
export const AGENT_STATUS_EVENT = "agent-status"
/** Backend event with an {@link AgentExecutionEvent}. */
export const EXECUTION_EVENT = "workflow-execution"
/** Backend event with an {@link ActionNotification} for the status bar. */
export const NOTIFICATION_EVENT = "agent-notification"
/** Backend event carrying the latest {@link UpdateState}. */
export const UPDATE_STATE_EVENT = "update-state"

/**
 * Errors thrown by `invoke` (`{ code, message, params }`, plain strings
 * from older builds) and other sources, as the user reads them: translated
 * by code where a translation exists (`src/lib/backend-error.ts`).
 */
export { errorCode, errorMessage, rawErrorMessage } from "./backend-error"

/** What `resourceStatus` says about a bound resource on this computer. */
export type ResourceStatus = "ok" | "missing" | "unbound" | "unchecked"
