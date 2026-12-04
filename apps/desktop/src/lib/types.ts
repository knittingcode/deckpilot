// TypeScript mirrors of the serialized Rust types (camelCase serde names).

import type { FaceLabel, KeyLabel, LabelBox } from "./key-labels"
import type { ActionContext, ContextIncompatibility } from "./action-context"
import type { ProfileCompleteness } from "./action-completeness"

export type Os = "linux" | "macOs" | "windows" | "other"

export type ResourceKind =
  "directory" | "application" | "terminal" | "dockerEnvironment" | "service" | "url" | "other"

export type ResourceRef = { type: "fixed"; key: string } | { type: "projectRole"; role: string }

export type ParameterKind =
  | { type: "text"; multiline: boolean; maxLength?: number }
  | { type: "integer"; min?: number; max?: number }
  | { type: "boolean" }
  | { type: "choice"; options: string[] }
  | {
      type: "resource"
      kind?: ResourceKind
      /**
       * Also takes a path on this computer as text (`terminal.run`'s System
       * program and folder). Spelt as the agent sends it.
       */
      local_path?: boolean
    }
  /** A project of the profile the action belongs to. */
  | { type: "project" }
  /** A list stored as one item per line, e.g. command arguments. */
  | { type: "lines"; itemLabel?: string; maxItems?: number; maxLength?: number }
  /** Rows stored as one `name<separator>value` per line, e.g. headers. */
  | {
      type: "pairs"
      separator: string
      nameLabel?: string
      valueLabel?: string
      maxItems?: number
      caseInsensitive?: boolean
      noSecrets?: boolean
    }
  /** Source text such as a JSON body. */
  | { type: "code"; language: string; maxLength?: number }
  /** The name of a credential stored on this computer. */
  | { type: "credential" }
  /** A script of the profile, by id (the Scripts plugin's `script` parameter). */
  | { type: "script" }

export type ParameterValue =
  | { type: "text"; value: string }
  | { type: "integer"; value: number }
  | { type: "boolean"; value: boolean }
  | { type: "choice"; value: string }
  | { type: "resource"; value: ResourceRef }
  | { type: "project"; value: string }
  /**
   * The whole value from one reference, without braces, e.g.
   * `shared.projects.favorite`; keeps the native type. Resolved by the agent
   * when the action runs.
   */
  | { type: "reference"; value: string }
  /**
   * Text with `{{ … }}` references, for text kinds only. Literal `text`
   * values are never parsed for `{{`.
   */
  | { type: "template"; value: string }

export type ActionParameters = Record<string, ParameterValue>

export interface ParameterSpec {
  key: string
  label: string
  description?: string
  kind: ParameterKind
  required: boolean
  default?: ParameterValue
}

export interface ActionType {
  id: string
  name: string
  description: string
  category: string
  parameters: ParameterSpec[]
  requiresProject: boolean
  /** Always sent by the backend; optional for fixtures. */
  node?: NodeSpec
  /**
   * Replaced by another type: saved actions of this type keep working, but
   * it is not offered for new ones. Omitted when false.
   */
  deprecated?: boolean
  /**
   * Per control kind, the inputs the action can be bound to
   * (docs/device-controls.md). Omitted: keys only, with press, release,
   * click, double click and long press.
   */
  controls?: ActionControls
  /**
   * Where the type can run: a key's press, a Multi Action step, a workflow
   * node, a key's display, a gesture (`lib/action-context.ts`). Omitted:
   * everywhere, as before contexts existed.
   */
  contexts?: ActionContext[]
}

/** An input a control can produce, as actions declare them. */
export type InputCapability =
  | "press"
  | "release"
  | "rotate-clockwise"
  | "rotate-counter-clockwise"
  | "tap"
  | "long-touch"
  | "swipe"
  | "click"
  | "double-click"
  | "long-press"

/** A kind that is absent is not supported. */
export type ActionControls = Partial<Record<ControlId["kind"], InputCapability[]>>

/**
 * Why an action cannot run from a binding (`IncompatibilityReason` of
 * deckpilot-core, docs/device-controls.md section 2).
 */
export type IncompatibilityReason =
  | {
      type: "controlKindUnsupported"
      kind: ControlId["kind"]
      /** The kinds the action supports. */
      supported: ControlId["kind"][]
    }
  | {
      type: "inputUnsupportedByAction"
      kind: ControlId["kind"]
      input: InputCapability
      /** The inputs the action supports on the kind. */
      supported: InputCapability[]
    }
  | { type: "inputUnsupportedByControl"; kind: ControlId["kind"]; input: InputCapability }

/**
 * A use of an action outside its type's contexts, as `save_layout` and
 * `save_workflow` report it (`ContextIssue` of deckpilot-core). Reported
 * only: the save went through and the use still runs. `stored`: the same
 * use was saved before.
 */
export interface ContextIssue {
  site:
    | { kind: "binding"; page: string; pageName: string; control: ControlId; trigger: Trigger }
    | { kind: "step"; index: number }
    | { kind: "node"; node: string }
  action: string
  reason: ContextIncompatibility
  stored: boolean
}

export interface ActionInstance {
  id: string
  name: string
  actionType: string
  parameters: ActionParameters
  description?: string
  icon?: string | null
  label?: string | null
}

export type StepCondition =
  | { type: "always" }
  | { type: "previousSucceeded" }
  | { type: "previousFailed" }
  | { type: "activeProject"; project: string }

export interface WorkflowStep {
  action: string
  onFailure: "stop" | "continue"
  condition?: StepCondition
  overrides?: ActionParameters
}

export interface Workflow {
  id: string
  name: string
  description?: string
  steps: WorkflowStep[]
  /** The visual form; when present it is what runs (crates/deckpilot-core/src/graph). */
  graph?: WorkflowGraph
  /**
   * Whether runs may change DeckPilot's active project (`application`) or
   * keep project changes to themselves (`execution`). Unset for workflows
   * saved before the setting existed; see `effectiveProjectScope`.
   */
  projectScope?: ProjectScope
  /** Values the workflow takes when a Sub-workflow node calls it (graph workflows). */
  inputs?: WorkflowInput[]
  /** Values the workflow returns to a Sub-workflow node, set by its Output nodes. */
  outputs?: WorkflowOutput[]
  /** Values that live for one run, set by Set variable nodes (graph workflows). */
  variables?: WorkflowVariable[]
  /** Schedules and lifecycle events that start the workflow in the agent. */
  triggers?: WorkflowTrigger[]
  /** None of the triggers starts the workflow. */
  triggersPaused?: boolean
  /** An icon name of the UI icon set (`lib/workflow-icons.ts`). */
  icon?: string
  /**
   * `false`: the workflow does not start, from a key, a trigger or the app
   * (`workflowDisabled`); its paused runs can still be answered or
   * cancelled. Left out: enabled.
   */
  enabled?: boolean
  /** The business states of a run and the transitions between them. */
  states?: StateMachine
}

/**
 * One revision of a workflow (protocol 26, `deckpilot_ipc::workflows::
 * WorkflowRevisionInfo`), newest first in a list.
 * Published revisions never change; at most one draft per workflow.
 */
export interface WorkflowRevision {
  revision: number
  state: "published" | "draft"
  /** SHA-256 of the definition (`definition_version`). */
  definitionVersion: string
  /** Milliseconds since the Unix epoch. */
  createdAt: number
  publishedAt?: number
  note?: string
  /** The published revision new runs start on. */
  head?: boolean
  /** Runs paused on this revision now. */
  pausedRuns?: number
}

/** One revision with its definition (`getWorkflowRevision`). */
export interface WorkflowRevisionDetail {
  info: WorkflowRevision
  workflow: Workflow
}

/** What importing a workflow file did (`deckpilot.workflow` format 1). */
/**
 * What importing a workflow file kept (`deckpilot_ipc::workflows::
 * WorkflowFileImport`): always a draft (revision 0), never published.
 */
export interface WorkflowFileImport {
  /** The workflow whose draft the file became. */
  workflow: string
  /** Always 0: the draft. */
  revision: number
  /** Whether it is the draft of a workflow the profile has (`replace`). */
  existing: boolean
  /** Sub-workflows kept as drafts too. */
  subWorkflows?: string[]
  /** Action types the profile has no action of. */
  missingActions?: string[]
  /** Project variables the profile does not define. */
  missingProjectVariables?: string[]
  /**
   * Nodes (`<workflow id>/<node id>`) whose command is set on this
   * computer: an exported file never carries a program or its arguments.
   */
  commandsToSet?: string[]
}

/** A business state of a run (`deckpilot_core::graph::states::BusinessState`). */
export interface BusinessState {
  key: string
  label: string
  /** Leaving it needs a transition marked `reopen`. */
  terminal?: boolean
}

/** A transition a Transition node may take. */
export interface StateTransition {
  from: string
  to: string
  /** It may be taken only when this holds. */
  when?: GraphPredicate
  /** Leaves a terminal state. */
  reopen?: boolean
}

/** A workflow's business states (`StateMachine`), per run (`workflow.state`). */
export interface StateMachine {
  initial: string
  states: BusinessState[]
  transitions?: StateTransition[]
  /** A non-interactive workflow run when a state is entered, by state key. */
  onEnter?: Record<string, string>
  onExit?: Record<string, string>
}

export type Weekday = "mon" | "tue" | "wed" | "thu" | "fri" | "sat" | "sun"

/** When a scheduled trigger is due; times are local `HH:MM`. */
export type Schedule =
  | { every: "interval"; minutes: number }
  | { every: "daily"; at: string }
  | { every: "weekly"; days: Weekday[]; at: string }

export type LifecycleEvent =
  "agentStarted" | "profileActivated" | "projectChanged" | "deviceConnected" | "deviceDisconnected"

/** What a firing knows, offered to workflow inputs. */
export type EventField =
  | "firedAt"
  | "profileName"
  | "projectKey"
  | "projectName"
  | "previousProjectKey"
  | "deviceId"
  | "deviceModel"
  /** The occurrence's id (event triggers). */
  | "eventId"

export type TriggerValue = { type: "fixed"; value: string } | { type: "event"; field: EventField }

/** Something that starts a workflow by itself (crates/deckpilot-core/src/trigger.rs). */
export type WorkflowTrigger = TriggerKind & {
  /** Values for the workflow's inputs, by input key. */
  inputs?: Record<string, TriggerValue>
}

/**
 * A value a workflow takes from the Sub-workflow node that calls it; its
 * nodes read it as an output of the start node.
 */
export interface WorkflowInput {
  key: string
  label?: string
  kind: ValueKind
  /** A calling node must give it a value. */
  required?: boolean
  /** Used when the calling node gives none, and when the workflow runs on its own. */
  default?: string
  /** May be secret: only sensitive outputs may take it. */
  sensitive?: boolean
}

/**
 * A value that lives for one run of the workflow. Set by Set variable nodes
 * and read as `steps.vars.output.<key>`; never shared with other runs or
 * sub-workflows.
 */
export interface WorkflowVariable {
  key: string
  label?: string
  kind: ValueKind
  /** The value when a run starts. */
  initial?: string
  /** May hold a secret: never shown in history. */
  sensitive?: boolean
}

/** A value a workflow returns to the Sub-workflow node that calls it. */
export interface WorkflowOutput {
  key: string
  label?: string
  kind: ValueKind
  /** Kept out of history and live events. */
  sensitive?: boolean
}

export type ProjectScope = "execution" | "application"

/** What a finished run did to the active project. */
export type ProjectOutcome =
  | { type: "unchanged" }
  | { type: "keptInRun"; project?: string | null }
  | { type: "applied"; project: string }
  | { type: "notApplied"; project?: string | null; reason: string }

/**
 * An output port. `option<n>`: the option at index `n` of a branching
 * choice question (`deckpilot_core::graph::Port::Option`).
 */
export type GraphPort =
  | "out"
  | "error"
  | "true"
  | "false"
  | `option${number}`
  /** Graph format 2: a Dynamic Choice without options. */
  | "empty"
  /** Graph format 2: a Wait for Event whose time ran out. */
  | "timeout"
  /** Graph format 2: a checklist past its deadline (fires once, it keeps waiting). */
  | "overdue"
  /** Graph format 2: an optional or hidden question that was not answered. */
  | "skipped"

export interface GraphReference {
  node: string
  output: string
}

/**
 * One side of a comparison (`Operand`): a reference of any root
 * (`steps.…`, `workflow.vars.…`, `projects.current.…`, `shared.…`,
 * `system.…`) or a literal value.
 */
export type GraphOperand = { reference: string } | { value: string }

export type CompareOp = "eq" | "ne" | "lt" | "le" | "gt" | "ge" | "contains" | "startsWith" | "in"

export type GraphPredicate =
  | { type: "equals"; reference: GraphReference; value: string }
  | { type: "notEmpty"; reference: GraphReference }
  | { type: "succeeded"; node: string }
  | { type: "activeProject"; key: string }
  /* Graph format 2 (`Predicate::Compare` …): at most 4 deep, 16 leaves. */
  | { type: "compare"; left: GraphOperand; op: CompareOp; right: GraphOperand }
  | { type: "isEmpty"; operand: GraphOperand }
  | { type: "all"; of: GraphPredicate[] }
  | { type: "any"; of: GraphPredicate[] }
  | { type: "not"; of: GraphPredicate }

export type GraphMapping =
  | { type: "output"; reference: GraphReference; default?: string }
  | { type: "template"; template: string }
  /** The whole value of a shared, system, workflow or step reference, with
   * its native type. */
  | { type: "variable"; reference: string; default?: VariableValue }

export interface ErrorPolicy {
  /** `ask` (graph format 2): the run pauses and the user retries, continues or cancels. */
  onError: "stop" | "continue" | "ask"
  retry: { attempts: number; backoffMs: number }
  timeoutMs?: number
}

export type GraphNodeKind =
  | { type: "trigger" }
  | {
      type: "action"
      action: string
      overrides?: ActionParameters
      mappings?: Record<string, GraphMapping>
      policy: ErrorPolicy
      /** Graph format 2: the run asks before the action runs (Open URL: shows the URL). */
      confirm?: ConfirmSpec
    }
  | { type: "condition"; predicate: GraphPredicate }
  | { type: "parallel" }
  | { type: "join" }
  | { type: "loop"; workflow: string; times: number }
  | {
      type: "call"
      workflow: string
      /** Values for the called workflow's inputs, by input key. */
      inputs?: Record<string, GraphMapping>
      policy: ErrorPolicy
    }
  | { type: "output"; values?: Record<string, GraphMapping> }
  | { type: "setVariable"; values?: Record<string, GraphMapping> }
  | { type: "delay"; ms: number }
  | ({ type: "question" } & GraphQuestion)
  | ({ type: "checklist" } & GraphChecklist)
  /** Without `minutes` (graph format 2): until the user continues (Wait for User). */
  | { type: "wait"; minutes?: number }
  | { type: "stop"; outcome?: "succeeded" | "failed"; message?: string }
  | ({ type: "dynamicChoice" } & DynamicChoice)
  | ({ type: "command" } & CommandNode)
  /**
   * Interactive Terminal (graph format 2): the program in a terminal session
   * the user works in; the run waits until it ends or the user continues.
   * The same fields as Run Command, without a time limit or output limit.
   */
  | ({ type: "terminal" } & TerminalNode)
  | ({ type: "buildUrl" } & BuildUrl)
  | {
      type: "waitEvent"
      /** The event's name (`calls.meetingEnded`). */
      source: string
      /** Event fields that must have these values. */
      match?: Record<string, string>
      /** Without: waits until the event or a cancel (at most 7 days). */
      timeoutMinutes?: number
    }
  | { type: "transition"; to: string }

/** A question before a side effect (`ConfirmSpec`). */
export interface ConfirmSpec {
  prompt: string
}

/** Where a Dynamic Choice or a dynamic checklist reads its items (`ChoiceSource`). */
export type ChoiceSource =
  { type: "output"; reference: GraphReference } | { type: "variable"; reference: string }

export type ChoiceDelimiter = "tab" | "pipe" | "comma" | "whitespace"

/** How the source text is read (`ChoiceFormat`). */
export type ChoiceFormat =
  /** `items`: an RFC 6901 pointer to the array (`""`: the whole document). */
  | { type: "json"; items?: string }
  | { type: "lines"; skipLines?: number; delimiter: ChoiceDelimiter; columns: string[] }

/** Where each item's fields are: JSON pointers, `/<column>` for lines (`ChoiceMap`). */
export interface ChoiceMap {
  value: string
  label: string
  description?: string
  group?: string
  metadata?: Record<string, string>
}

/** Items from data (`DynamicSource`). */
export interface DynamicSource {
  source: ChoiceSource
  format: ChoiceFormat
  map: ChoiceMap
}

/** A choice whose options come from an earlier step or a variable. */
export interface DynamicChoice extends DynamicSource {
  prompt: string
  description?: string
  multiple?: boolean
  min?: number
  max?: number
  /** Shows values derived from a sensitive output as options (an explicit choice). */
  showsSensitiveSource?: boolean
}

/** Runs a program and captures its output (`CommandNode`). */
export interface CommandNode {
  /** The program and its arguments, one item per line; item 0 is the program. */
  command: GraphMapping
  /** A folder (path or folder variable). */
  workingDirectory?: GraphMapping
  /** At most 600; default 60. */
  timeoutSeconds?: number
  /** At most 256; default 64. */
  maxOutputKib?: number
  /** Exit codes that count as success; default `[0]`. */
  acceptExitCodes?: number[]
  confirm?: ConfirmSpec
  policy: ErrorPolicy
}

/** Interactive Terminal: Run Command's fields minus the limits (the user ends it). */
export type TerminalNode = Omit<CommandNode, "timeoutSeconds" | "maxOutputKib">

export interface QueryParameter {
  name: string
  value: GraphMapping
}

/** Builds a URL from a base and encoded parts (`BuildUrl`). */
export interface BuildUrl {
  /** An absolute http(s) URL, from a variable or a literal. */
  base: GraphMapping
  path?: GraphMapping[]
  query?: QueryParameter[]
  fragment?: GraphMapping
  /** `http://` too (`https://` only otherwise). */
  allowHttp?: boolean
}

/** An option of a choice question; `label` may hold `{{ … }}` placeholders. */
export interface ChoiceOption {
  key: string
  label: string
}

/** What a question asks for (`deckpilot_core::graph::interactive::AnswerSpec`). */
export type AnswerSpec =
  | { type: "yesNo" }
  | { type: "confirm" }
  | {
      type: "choice"
      options?: ChoiceOption[]
      /** Options are the profile's projects; `options` are the fallback without projects. */
      fromProjects?: boolean
      multiple?: boolean
      min?: number
      max?: number
      /** One choice: an output port per option (`option0`, …). */
      branch?: boolean
    }
  | {
      type: "text"
      minLength?: number
      maxLength?: number
      multiline?: boolean
      sensitive?: boolean
      /** Graph format 2: a regular expression the whole answer is checked against. */
      pattern?: string
    }
  | { type: "number"; min?: number; max?: number; step?: number }
  /** Graph format 2: `YYYY-MM-DD`, `HH:MM` or `YYYY-MM-DDTHH:MM`, local. */
  | { type: "dateTime"; mode: "date" | "time" | "dateTime"; min?: string; max?: string }

export interface GraphQuestion {
  prompt: string
  description?: string
  answer: AnswerSpec
  /** Graph format 2: `false` offers Skip (output `skipped`). Left out: required. */
  required?: boolean
  /** Graph format 2: pre-filled, never answered for the user. */
  default?: GraphMapping
  /** Graph format 2: asked only when this holds; otherwise skipped. */
  visibleWhen?: GraphPredicate
}

export interface ChecklistItem {
  key: string
  label: string
  optional?: boolean
  /** Shown only when this holds when the checklist is reached. */
  condition?: GraphPredicate
}

export type ChecklistCompletion =
  { type: "allRequired" } | { type: "all" } | { type: "atLeast"; count: number }

export interface GraphChecklist {
  title?: string
  items: ChecklistItem[]
  completion?: ChecklistCompletion
  /** Continue as soon as complete (default `true`). */
  autoContinue?: boolean
  /** Graph format 2: items from data (at most 32), after the fixed ones. */
  itemsFrom?: DynamicSource
  /** Graph format 2: `overdue` fires once after this; the checklist keeps waiting. */
  deadlineMinutes?: number
}

export type GraphNode = GraphNodeKind & {
  id: string
  label?: string
  position: { x: number; y: number }
}

export interface GraphEdge {
  from: string
  port: GraphPort
  to: string
}

export interface WorkflowGraph {
  version: number
  nodes: GraphNode[]
  edges: GraphEdge[]
}

/** A problem the engine found in a graph; `node` is missing for the graph as a whole. */
export interface GraphIssue {
  node?: string
  severity: "error" | "warning"
  message: string
  /**
   * `configuration-incomplete`: a required parameter of the node has no
   * value yet (`parameter`). The workflow can be saved but does not run
   * until it is filled in (`lib/action-completeness.ts`). The other codes
   * (graph format 2, `GraphIssueCode`) say what is wrong in a stable way.
   */
  code?: GraphIssueCode
  parameter?: string
}

/** Stable codes of graph issues (`crates/deckpilot-core/src/graph/validate.rs`). */
export type GraphIssueCode =
  | "configuration-incomplete"
  | "action-unsupported"
  | "branch-unconnected"
  | "choice-sensitive-source"
  | "command-denied-class"
  | "command-secret"
  | "command-shell-interpolation"
  | "condition-invalid"
  | "graph-version-unsupported"
  | "pointer-invalid"
  | "reference-undefined"
  | "state-unknown"
  | "transition-invalid"
  | "url-base-invalid"
  | "permission-commands-off"
  | "permission-consent-needed"
  | "revision-incompatible"
  | (string & Record<never, never>)

/** The graph form of a step workflow, with notes where it behaves differently. */
export interface Conversion {
  graph: WorkflowGraph
  notes: string[]
}

export type ValueKind = "text" | "integer" | "boolean" | "path" | "url" | "projectKey"

/** How an action type behaves as a workflow node (module SDK contract). */
export interface NodeSpec {
  version: number
  icon: string | null
  /** `sensitive` outputs reach later nodes but are never kept in history. */
  outputs: { key: string; label: string; kind: ValueKind; always: boolean; sensitive?: boolean }[]
  timeoutMs: number
  retrySafe: boolean
  idempotent: boolean
  changesContext: boolean
  /** The action stops promptly when cancelled or at its timeout. */
  cancellable?: boolean
  /** What running it does: only reads, opens something, or changes state. */
  effect?: ActionEffect
}

export type ActionEffect = "readOnly" | "opens" | "modifies"

/** A notification an action asked the agent to show; plain text. */
export interface ActionNotification {
  title: string
  body?: string
  severity: "info" | "success" | "warning" | "error"
  desktop: boolean
  statusBar: boolean
  /**
   * A stable code for what the agent itself reports, e.g. a key whose
   * workflow did not start: `workflowMissing`, `workflowNotInProfile`,
   * `workflowPluginOff`, `workflowInvalid`, `workflowIncomplete`, `workflowNeedsInputs`,
   * `workflowAlreadyRunning`, `workflowLimit`; a run paused for the user:
   * `workflowWaiting`. Title and body are English.
   */
  code?: string
}

/** A credential stored on this computer; the secret is never sent to the app. */
export interface CredentialInfo {
  id: string
  description?: string
  /** Milliseconds since the Unix epoch. */
  updatedAt: number
}

export interface Project {
  id: string
  key: string
  name: string
  resources: Record<string, string>
  /** In order; left out when there are none (docs/data-model.md, "Repositories"). */
  repositories?: Repository[]
  defaultRepository?: string
  /** The IDE its repositories open in unless they name their own; left out: the system default. */
  defaultIde?: IdeSettings
  /**
   * This project's own values of project variables, by key: an entry is an
   * override (an empty text too); a variable left out inherits its default.
   */
  variables?: Record<string, VariableValue>
}

/** The IDEs this version knows (`deckpilot_core::ide::IdeKind`). */
export type KnownIdeKind = "phpstorm" | "vscode" | "system"

/**
 * An IDE kind as stored: a known one, or a name a newer DeckPilot wrote,
 * kept as it is and opened like `system` (`IdeKind::Unknown`).
 */
export type IdeKind = KnownIdeKind | (string & Record<never, never>)

/** Which IDE opens a repository, and how (docs/data-model.md, "Repositories"). */
export interface IdeSettings {
  kind: IdeKind
  /**
   * An absolute path to the program (a `.app` on macOS) instead of the
   * detected one. Set on this computer only: never exported.
   */
  executable?: string
  /** Passed before the folder, each as one argument (never split, no shell). */
  args?: string[]
}

/** A command a repository offers; it runs as a Terminal session (docs/terminal.md). */
export interface RepositoryCommand {
  id: string
  name: string
  /** An absolute path or a program name on the agent's PATH; never a command line. */
  program: string
  args?: string[]
  /** Relative to the repository's folder, `/`-separated. */
  workingDirectory?: string
}

/** A repository of a project; its folder is the machine binding of `resource`. */
export interface Repository {
  id: string
  key: string
  name: string
  resource: string
  description?: string
  /**
   * Linked by the app (Git Providers) or typed by hand (a remote without
   * `connectionId`); a save keeps them unless it names a new URL.
   */
  remotes?: RepositoryRemote[]
  /** Overrides the project's `defaultIde`. */
  ide?: IdeSettings
  /** Where its IDE and commands start, relative to its folder, `/`-separated. */
  workingDirectory?: string
  commands?: RepositoryCommand[]
}

export interface RepositoryRemote {
  name: string
  primary?: boolean
  connectionId?: string
  remoteRepositoryId?: string
  remoteUrl?: string
  defaultBranch?: string
}

export type TouchGesture = "tap" | "longPress" | "swipe"

export type ControlId =
  | { kind: "key"; index: number }
  | { kind: "encoder"; index: number }
  | { kind: "touchZone"; index: number }

/**
 * `press`/`release` are raw edges and fire at once. `click`,
 * `doubleClick` and `longPress` are gestures (see
 * docs/gestures-and-work-session.md); a control uses one kind or the other
 * on a page, never both.
 */
export type Trigger =
  | { type: "press" }
  | { type: "release" }
  | { type: "rotateClockwise" }
  | { type: "rotateCounterClockwise" }
  | { type: "touch"; gesture: TouchGesture }
  | { type: "click" }
  | { type: "doubleClick" }
  | { type: "longPress" }

/**
 * A gesture a preset assigns (`deckpilot_core::PresetGesture`). A single
 * press is a raw `press` on a key without double or long press, a `click`
 * otherwise; `release` never goes next to a double or long press.
 */
export type PresetGesture =
  "click" | "doubleClick" | "longPress" | "release" | "rotateClockwise" | "rotateCounterClockwise"

/** What one gesture of a preset does: an action type with set parameters. */
export interface GestureAssignment {
  gesture: PresetGesture
  /** An action type of the module (or plugin) that declares the preset. */
  action: string
  parameters: ActionParameters
  /** What the gesture does in words: the name of the action it creates. */
  label: string
}

/**
 * A library item that puts several existing actions on the gestures of one
 * control at once (`deckpilot_core::GesturePreset`,
 * docs/gestures-and-work-session.md §3.4). Applying it makes ordinary
 * actions and bindings; nothing of the preset is stored.
 */
export interface GesturePreset {
  /** `<module>.<name>`, e.g. `deck.brightness-control`. */
  id: string
  name: string
  description: string
  category: string
  icon?: string | null
  /** Whether a control may take the gestures it supports and skip the others. */
  allowPartial: boolean
  gestures: GestureAssignment[]
}

export type BindingTarget =
  /** `overrides` replace some of the instance's parameters for this binding only. */
  | { type: "action"; action: string; overrides?: ActionParameters }
  | { type: "workflow"; workflow: string }
  | { type: "openPage"; page: string }
  | { type: "back" }
  /** Asks a state machine for the operation its rules pick (see `StatefulBinding`). */
  | ({ type: "stateful" } & StatefulBinding)

/** `#rrggbb`. */
export type Color = string
export type FontSize = "small" | "medium" | "large"
export type TitleAlign = "top" | "middle" | "bottom"

/**
 * How a key's title is laid out (docs/key-text.md): wrapped (the default),
 * on one line, fitted by shrinking, or scrolling sideways.
 */
export type TextMode = "wrap" | "singleLine" | "autoFit" | "marquee"
export type TextOverflow = "ellipsis" | "clip"
export type FitLines = "singleLine" | "multiline"
export type TextAlign = "left" | "center" | "right"

/**
 * A title's text mode and its settings; every field optional. Sizes are in
 * points (pixels on a 72 px key, scaled on other keys), the speed in device
 * pixels per second, the pause in milliseconds.
 */
export interface TextAppearance {
  mode?: TextMode
  size?: number | null
  align?: TextAlign | null
  /** Wrap and multiline auto fit; default: two lines with an icon, three without. */
  maxLines?: number | null
  overflow?: TextOverflow | null
  minSize?: number | null
  fit?: FitLines | null
  speed?: number | null
  pause?: number | null
}

/** How a title comes out on the device (`preview_layout` with `render`). */
export interface TextLayoutReport {
  mode: TextMode
  /** All of it is shown (a scrolling title shows it in turn). */
  fits: boolean
  /** Drawn cut with `…`, clipped, or with lines left out. */
  truncated: boolean
  /** The size it is drawn at, in points. */
  fontSize: number
  lines: number
  /** It scrolls on the device. */
  needsScroll: boolean
}

/** One cycle of a scrolling title as the device shows it (`preview_marquee`). */
export interface MarqueePreview {
  frames: { image: string; durationMs: number }[]
  cycleMs: number
}
/** fit: whole icon, aspect kept; fill: stretched; crop: covers the key. */
export type IconFit = "fit" | "fill" | "crop"

/**
 * A key's background: `#rrggbb`, `"transparent"`, or an asset of the
 * shared library, `"asset:<id>"` (a gradient or an image: DeckPilot's
 * `deckpilot.gradient-…`, a plugin's `<plugin>.<id>`, or a profile image's
 * id). Unset is the device's default.
 */
export type KeyBackground = Color

/** What a plugin's visual asset is (`deckpilot_ipc::plugins::VisualAssetKind`). */
export type VisualAssetKind = "icon" | "imageBackground" | "gradientBackground"

/** One of DeckPilot's own icons (`commands::assets::BuiltinIcon`). */
export interface BuiltinIcon {
  /** `deckpilot.<name>`. */
  id: string
  /** The Lucide name. */
  name: string
  categories: string[]
  tags: string[]
  /** White on transparent (`data:` URL). */
  thumbnail: string
}

/** One of DeckPilot's own gradients. */
export interface BuiltinGradient {
  id: string
  /** Translated as `editor:assets.gradients.<name>`. */
  name: string
  colors: string[]
  thumbnail: string
}

/** A plugin's icon or background, as the agent lists it. */
export interface PluginAsset {
  /** `<plugin>.<id>`. */
  id: string
  plugin: string
  pluginName: string
  /** In the app's language. */
  name: string
  kind: VisualAssetKind
  keywords: string[]
  /** The plugin is enabled: keys draw it. */
  available: boolean
  thumbnail?: string | null
}

/** The shared visual asset library (`visual_library`). */
export interface VisualLibrary {
  categories: string[]
  icons: BuiltinIcon[]
  gradients: BuiltinGradient[]
  plugins: PluginAsset[]
  /** Why plugins' assets are not listed, when they are not. */
  pluginsProblem?: string | null
  /** Changes when the plugin assets the previews draw changed. */
  version: number
}

/**
 * How a device model's keys look when they set no colours (mirrors
 * `deckpilot_device::DefaultAppearance`).
 */
export interface DefaultAppearance {
  keyBackground: KeyBackground
  textColor: Color
  /** The display behind the keys: what a transparent key shows. */
  displayBackground: Color
}

/** How a key looks; every field optional (see docs/data-model.md). */
export interface KeyAppearance {
  /** Unset: the device model's default (`DefaultAppearance`). */
  background?: KeyBackground | null
  textColor?: Color | null
  fontSize?: FontSize | null
  /** Default: middle, or bottom when the key has an icon. */
  titleAlign?: TitleAlign | null
  /** `false` hides the title and the secondary line. Default: shown. */
  showTitle?: boolean | null
  icon?: { id: string; fit?: IconFit } | null
  /** The title's text mode (docs/key-text.md); default: wrapped. */
  text?: TextAppearance | null
  /** A font of `title_fonts` (`TITLE_FONTS`); default: Inter. */
  fontFamily?: string | null
  /** `false` is explicit (it beats a plugin's suggestion); unset: not bold. */
  bold?: boolean | null
  italic?: boolean | null
  underline?: boolean | null
  /** Further texts on the key, at most 8, in paint order (lib/key-labels.ts). */
  labels?: KeyLabel[] | null
}

/** A font key titles may use (`deckpilot_core::TitleFont`). */
export interface TitleFont {
  id: string
  name: string
}

/** Parts of a title's look the editor offers (`deckpilot_core::TitleFeature`). */
export type TitleFeature = "visibility" | "position" | "font" | "style" | "color" | "layout"

/**
 * What an action type suggests for its keys' titles (plugin API 1.8,
 * `deckpilot_core::ActionTitle`); the user's own title and look win.
 */
export interface ActionTitle {
  default?: string
  dynamic?: boolean
  position?: TitleAlign
  /** Omitted: every part. */
  supports?: TitleFeature[]
}

/** An image imported into a profile; `png` is base64. */
export interface Icon {
  id: string
  name: string
  width: number
  height: number
  png: string
}

/** An icon as `list_icons` / `import_icon` return it. */
export interface IconInfo {
  id: string
  name: string
  width: number
  height: number
  bytes: number
  dataUrl: string
  usages: number
}

export interface ControlBinding {
  control: ControlId
  trigger: Trigger
  target: BindingTarget
  label?: string | null
  appearance?: KeyAppearance | null
}

export interface LayoutPage {
  id: string
  name: string
  /** The folder the page is in; Back returns there. See `explicitTree`. */
  parent?: string | null
  bindings: ControlBinding[]
  /** Gesture timings of controls that differ from the machine's defaults. */
  gestures?: KeyGestureSettings[]
  /**
   * "Exit after action completes": once what one of its keys ran (an
   * action, a plugin's action, a workflow or Multi Action) reached its end
   * — succeeded, failed or cancelled — the device returns to the folder's
   * parent; a run that could not start leaves it in the folder. Runs pause
   * the folder's Auto Exit countdown either way. Not stored when off.
   */
  autoReturn?: boolean
  /**
   * Where the Back of a folder page is (`deckpilot_core::folder`): on the
   * reserved, protected first key, or (`legacy`, and when unset) on the
   * first free key as before. Ignored on pages in no folder.
   */
  back?: { position: BackPosition } | null
  /** A folder page that leaves itself after `seconds` (1–3600); unset: off. */
  autoExit?: AutoExit | null
}

export type BackPosition = "reserved" | "legacy"

export interface AutoExit {
  enabled: boolean
  /** Whole seconds, 1–3600. */
  seconds: number
}

export interface DeviceLayout {
  id: string
  name: string
  model: string
  homePage: string
  pages: LayoutPage[]
  /**
   * The page tree is stored: `parent` is the whole truth and a missing
   * parent means top level. Without it, missing parents are inferred from
   * openPage bindings (use `page_tree`). Set it when editing parents.
   */
  explicitTree?: boolean
  /**
   * Bindings set aside from folder keys (`deckpilot_core::folder_control`,
   * migration 12 or an import): stored, never run. Only kept, moved to a
   * free key or discarded; saving refuses new or changed entries.
   */
  recovered?: RecoveredBindings[]
}

/** Bindings a folder key had besides opening its folder (`RecoveredBindings`). */
export interface RecoveredBindings {
  /** The page of the folder key. */
  page: string
  /** The folder key. */
  control: ControlId
  /** The folder it opens. */
  folder: string
  /** Its original bindings other than the one that opens the folder. */
  bindings: ControlBinding[]
  /** Its gesture timings, if it had any. */
  gestures?: KeyGestureSettings | null
  /**
   * `folderControl`: gestures a folder key had besides opening its folder;
   * `folderLabel`: the title of its own it had (schema 13), which differed
   * from the folder's name (the binding as it was, title included).
   */
  reason: "folderControl" | "folderLabel"
}

/** One page of `page_tree`. */
export interface PageNode {
  id: string
  name: string
  /** Stored or inferred folder; null: top level. */
  parent: string | null
  /** Whether `parent` is stored rather than inferred. */
  stored: boolean
  depth: number
  /** The key the runtime adds as Back because the page has none. */
  automaticBack: ControlId | null
  /** The folder's protected system Back key (its reserved key), if it has one. */
  systemBack?: ControlId | null
}

export interface PageTree {
  pages: PageNode[]
  /** Problems that do not prevent saving, e.g. folders without Back. */
  warnings: string[]
}

/** Result of `move_page` / `copy_page`. */
export interface PageChange {
  /** The page in the destination (new id for copies). */
  page: string
  /** Keys removed from the old layout because they opened moved pages. */
  removedKeys: number
  /** Every changed layout, as saved. */
  layouts: DeviceLayout[]
}

export interface Profile {
  id: string
  name: string
  description: string
  actions: ActionInstance[]
  workflows: Workflow[]
  projects: Project[]
  defaultProject?: string | null
  layouts: DeviceLayout[]
  activeLayouts?: Record<string, string>
  icons?: Icon[]
}

/**
 * Where an action or workflow is referenced (`deckpilot_core::Usage`). For
 * a workflow (`ProfileView.workflowReferences`): keys and gestures that
 * start it, nodes of other graphs that call or loop it, steps and actions
 * whose parameters name it (a Random Action's candidates, a Multi Action
 * Switch's states).
 */
export type Usage =
  | { type: "workflowStep"; workflow: string; workflowName: string; position: number }
  | {
      type: "layoutBinding"
      layout: string
      layoutName: string
      page: string
      pageName: string
      control: ControlId
      /** The binding's trigger (press, a gesture…); absent from older agents. */
      trigger?: Trigger
    }
  /** A Call or Loop node of another graph workflow (or one whose overrides name it). */
  | { type: "workflowNode"; workflow: string; workflowName: string; node: string }
  /** An action whose parameters name it: Random Action candidates, Switch states. */
  | { type: "actionParameter"; action: string; actionName: string }
  /** The profile's Work Session settings start or verify sessions with it. */
  | { type: "workSessionSetting"; setting: "startWorkflow" | "verificationWorkflow" }

/**
 * A workflow as the Action Library lists it (`ProfileView.workflowEntries`,
 * derived by the backend, never stored): graph workflows in the Workflows
 * plugin's section, step workflows (Multi Actions) in the core's Sequences.
 */
export interface WorkflowEntry {
  id: string
  name: string
  kind: "graph" | "steps"
  hasTriggers: boolean
  /**
   * Why a key cannot start it. `needsInputs`: it has a required input and
   * cannot be dropped on a key (use it from a Sub-workflow node);
   * `invalidGraph`: it can be placed and fails until fixed;
   * `needsConfiguration`: its only errors are draft nodes that need
   * configuration, so it can be placed and runs once they are filled in.
   */
  block: null | { code: "needsInputs" | "invalidGraph" | "needsConfiguration"; message: string }
  /** How many places refer to it (`workflowReferences[id].length`). */
  references: number
  /** The fingerprint of those references, to confirm deleting it. */
  fingerprint: string
}

/** What the user confirmed when deleting a referenced workflow. */
export interface WorkflowDeleteConfirmation {
  /** `WorkflowEntry.fingerprint`, or the one a refusal returned. */
  fingerprint: string
  /** Also remove the keys and gestures that start it (else they show "Workflow missing"). */
  clearBindings: boolean
  /**
   * Also clear the Work Session settings that name it. Required when one
   * does: without it the delete is refused (`invalid.workflowInWorkSession`).
   */
  clearWorkSession?: boolean
}

/**
 * The `params` of the refusals `invalid.workflowInUse` (no confirmation
 * given), `invalid.workflowReferencesChanged` (the references changed
 * since the confirmation) and `invalid.workflowInWorkSession` (a Work
 * Session setting names it and clearing it was not asked): the references
 * now and their fingerprint.
 */
export interface WorkflowInUseParams {
  count: number
  usages: Usage[]
  fingerprint: string
}

/**
 * A stored key that starts a workflow this profile may not start from a
 * key, kept and not run (`SavedLayout.workflowIssues`). New ones are refused
 * with the reason as `invalid.<reason>`.
 */
export interface WorkflowBindingIssue {
  page: string
  pageName: string
  control: ControlId
  trigger: Trigger
  workflow: string
  reason: "workflowNotInProfile" | "pluginFeatureOff" | "workflowNeedsInputs"
  stored: boolean
}

// Safe deletion of actions (deckpilot_storage::references, workstream E).

/** One place that uses an action. */
export type ReferenceSite =
  /** A key, dial or touch binding of a layout page. */
  | { type: "binding"; layout: string; page: string; control: ControlId; trigger: Trigger }
  /** A step of a step-list workflow (index from 0). */
  | { type: "step"; workflow: string; index: number }
  /** An action node of a graph workflow. */
  | { type: "node"; workflow: string; node: string }
  /**
   * A trigger of a workflow that runs the action. Indirect: it follows the
   * workflow and is never changed by replacing or unbinding.
   */
  | { type: "trigger"; workflow: string; index: number }

export type TriggerKind =
  | { type: "schedule"; schedule: Schedule }
  | { type: "lifecycle"; event: LifecycleEvent }
  /** A named event a part of DeckPilot reports (`calls.meetingEnded`). */
  | { type: "event"; source: string; dedupeMinutes?: number }

/** A use of an action, with names for display. */
export interface ActionReference {
  site: ReferenceSite
  /** The layout or workflow name. */
  ownerName: string
  /** The page name of a binding, the node label of a node, "paused" for paused triggers. */
  detail?: string
  /** The trigger of a `trigger` site. */
  trigger?: TriggerKind
}

/** Which uses a replace or unbind acts on. */
export type ReferenceSelection = { type: "all" } | { type: "sites"; sites: ReferenceSite[] }

/** What a replace or unbind changed. */
export interface ReferenceChangeResult {
  changed: ReferenceSite[]
  /** Steps and nodes whose overrides and mappings were removed: the replacement has another type. */
  clearedSettings: ReferenceSite[]
}

export interface ProfileSummary {
  id: string
  name: string
  updatedAt: number
}

export interface ProfilesView {
  profiles: ProfileSummary[]
  activeProfileId: string | null
}

export interface ProfileView extends ProfileCompleteness {
  profile: Profile
  activeProjectId: string | null
  issues: string[]
  actionUsages: Record<string, Usage[]>
  /** Keys and gestures only; kept for one release, use `workflowReferences`. */
  workflowUsages: Record<string, Usage[]>
  /** Every reference of each workflow, by workflow id. Absent from older builds. */
  workflowReferences?: Record<string, Usage[]>
  /** The profile's workflows as library entries, in its order. Absent from older builds. */
  workflowEntries?: WorkflowEntry[]
}

export type ActionStatus = "succeeded" | "failed" | "skipped"

export interface ActionResult {
  status: ActionStatus
  message: string
  /** Structured details, e.g. `projectKey`, `resource`, `value`. */
  data?: Record<string, string>
  /** Why it failed, as the module's stable error code. */
  code?: string
}

export interface StepReport {
  action: string
  result: ActionResult
}

export interface WorkflowReport {
  workflow: string
  status: ActionStatus
  steps: StepReport[]
}

export type NodeStatus = "succeeded" | "failed" | "skipped" | "cancelled"

/** A failure, safe to show: no secrets, no raw output. */
export interface StepError {
  /**
   * `action.failed`, `timeout`, `cancelled`, `mapping`, `parallel-context`,
   * `unavailable`, `loop.failed`, `subworkflow.failed`, `variable-conflict`.
   */
  code: string
  message: string
  retryable: boolean
  /** For `action.failed`: the action's own error code, e.g. `exit-nonzero`. */
  actionCode?: string
}

export interface NodeReport {
  node: string
  status: NodeStatus
  attempts: number
  /** Milliseconds after the start of the run. */
  startedMs: number
  durationMs: number
  message?: string
  /** Outputs the node's action type declares; nothing else is reported. */
  output?: Record<string, string>
  error?: StepError
  action?: string
  /** Sub-workflow nodes: the workflow that ran; Output nodes: their own workflow. */
  workflow?: string
  /** A Set variable node: `output` holds the variables it set. */
  setsVariables?: boolean
}

/**
 * `waiting`: paused at a question, checklist or wait (agent protocol 24,
 * capability `interactiveWorkflows`); it continues when answered. An older
 * agent never sends it, and shows a paused run to an older app as `running`.
 */
export type ExecutionState =
  "running" | "waiting" | "succeeded" | "failed" | "cancelled" | "interrupted"
/** `test`: a test run (protocol 26); an older agent reports it as `other`. */
export type ExecutionTrigger =
  "app" | "device" | "schedule" | "lifecycle" | "workSession" | "event" | "test" | "other"

export interface ExecutionSummary {
  id: string
  workflow: string
  workflowName: string
  profile: string
  trigger: ExecutionTrigger
  /** For schedules and lifecycle events: which one, e.g. `every 15 min`. */
  triggerDetail?: string
  state: ExecutionState
  /** Milliseconds since the Unix epoch. */
  startedAt: number
  finishedAt?: number
  totalNodes: number
  completedNodes: number
  runningNodes?: string[]
  message?: string
  /** The active project when the run started: the run's own initial context. */
  initialProject?: string
  projectScope?: ProjectScope
  project?: ProjectOutcome
  /** The workflow revision the run started on (protocol 26). */
  revision?: number
  /** The run's business state when it ended or paused (its label). */
  businessState?: string
  /** A test run (protocol 26): never from a key or a trigger. */
  test?: boolean
}

export interface ExecutionRecord extends ExecutionSummary {
  nodes: NodeReport[]
}

/** Progress a running action reports. */
export interface NodeProgress {
  percent?: number
  message?: string
}

export type ExecutionEvent =
  | { type: "nodeStarted"; node: string }
  | { type: "retrying"; node: string; attempt: number; waitMs: number }
  | { type: "nodeFinished"; report: NodeReport }
  | { type: "nodeProgress"; node: string; progress: NodeProgress }

/** Payload of {@link EXECUTION_EVENT}: the agent's execution events. */
export type AgentExecutionEvent =
  | { type: "executionStarted"; execution: ExecutionSummary }
  | {
      type: "executionProgress"
      execution: string
      event: ExecutionEvent
      completed: number
      total: number
    }
  | { type: "executionFinished"; execution: ExecutionSummary }

/** A checklist item as a paused run shows it. */
export interface PendingItem {
  key: string
  label: string
  required: boolean
  checked?: boolean
}

/**
 * A date/time question's answer (graph format 2, protocol 26): local ISO-8601
 * text, `YYYY-MM-DD`, `HH:MM` or `YYYY-MM-DDTHH:MM`; `min`/`max` the same.
 */
export interface DateTimeAnswerSpec {
  type: "dateTime"
  mode: "date" | "time" | "dateTime"
  min?: string
  max?: string
}

/** What a question of a paused run asks for: a graph answer, or a date/time. */
export type QuestionAnswerSpec = AnswerSpec | DateTimeAnswerSpec

/**
 * One option of a Dynamic Choice, read from data (protocol 26,
 * `deckpilot_core::graph::decision::DynamicOption`). Plain text, never markup.
 */
export interface DynamicOption {
  value: string
  label: string
  description?: string
  group?: string
  metadata?: Record<string, string>
}

/** What a paused run waits for at a node, its texts resolved (protocol 24; kinds of 26). */
export type Interaction = { node: string; label?: string } & (
  | {
      type: "question"
      prompt: string
      description?: string
      answer: QuestionAnswerSpec
      /** Protocol 26: the question may be skipped (`skip`). */
      optional?: boolean
      /** Protocol 26: pre-filled, resolved when asked; never answered for the user. */
      default?: string
    }
  | {
      type: "checklist"
      title?: string
      items: PendingItem[]
      completion: ChecklistCompletion
      autoContinue: boolean
      /** Protocol 26: minutes after it was asked until it is overdue. */
      deadlineMinutes?: number
      /** Protocol 26: when it is overdue (ms since the Unix epoch); the agent then ends it. */
      dueAt?: number
    }
  | { type: "wait"; minutes: number; dueAt?: number }
  /**
   * Interactive Terminal (protocol 26): a terminal session of the agent runs
   * `program` (never its arguments); the run goes on when the session ends,
   * or when the user continues (`continue`, without an exit code).
   */
  | { type: "terminalSession"; session: number; program: string }
  /** Wait for User (protocol 26): continues when the user says so (`continue`). */
  | { type: "waitForUser"; prompt?: string }
  /** Options read from data (protocol 26); answered with `choice`, never preselected. */
  | {
      type: "dynamicChoice"
      prompt: string
      description?: string
      options: DynamicOption[]
      multiple?: boolean
      min?: number
      max?: number
    }
  /**
   * A Run Command node's program is not allowed on this computer yet
   * (protocol 26): allowing adds exactly this file to the allow-list.
   * Never arguments.
   */
  | { type: "consent"; executable: string; workingDirectory?: string }
  /** A node asks before it acts (protocol 26): `target` is a URL or a program, never secrets. */
  | { type: "confirmAction"; prompt: string; target?: string }
  /** A node failed and asks what to do (`onError: ask`, protocol 26). */
  | { type: "failure"; code: string; message: string }
  /**
   * A node that acts was running when the run stopped (protocol 26):
   * whether it finished is unknown, so it never runs again by itself.
   */
  | { type: "interrupted"; effect: ActionEffect }
  /** Wait for Event (protocol 26): an event of `source`, or `timeout` at `dueAt`. */
  | {
      type: "event"
      source: string
      match?: Record<string, string>
      timeoutMinutes?: number
      dueAt?: number
    }
)

/** An answer to an {@link Interaction} (`deckpilot_core::graph::Answer`). */
export type InteractionAnswer =
  | { type: "yesNo"; value: boolean }
  | { type: "confirm" }
  | { type: "choice"; selected: string[] }
  | { type: "text"; value: string }
  | { type: "number"; value: number }
  | { type: "checklist"; checked: string[] }
  | { type: "continue" }
  /** Protocol 26: a date/time question's answer. */
  | { type: "dateTime"; value: string }
  /** Protocol 26: an optional question is skipped. */
  | { type: "skip" }
  /** Protocol 26: allow (or not) the program of a consent interaction. */
  | { type: "consent"; allow: boolean }
  /** Protocol 26: run the failed or interrupted node again (explicit). */
  | { type: "retry" }
  /** Protocol 26: go on after a failure (through `error` when connected). */
  | { type: "continueAfterFailure" }
  /** Protocol 26: the interrupted node did finish. */
  | { type: "markDone" }

/**
 * Whether a paused run can go back to its previous question (protocol 26,
 * `rewindInteraction`): `to` is that question; `blockedBy` the node that
 * opened or changed something since, which going back would repeat.
 */
export interface PendingBack {
  to?: string
  blockedBy?: string
}

/** A paused run of the active profile (`deckpilot_ipc::interactions::PendingRun`). */
export interface PendingRun {
  execution: string
  workflow: string
  workflowName: string
  trigger: ExecutionTrigger
  startedAt: number
  updatedAt: number
  /** The workflow was edited since; the run keeps the version it started with. */
  definitionChanged?: boolean
  workflowDeleted?: boolean
  interactions: Interaction[]
  /** Protocol 26: the workflow revision the run started on (and keeps). */
  revision?: number
  /** Protocol 26: the label of the run's business state. */
  businessState?: string
  /** Protocol 26: a test run. */
  test?: boolean
  /** Interactions this app cannot show were left out; the run can be cancelled. */
  unsupported?: boolean
  /** Where Back leads (see {@link PendingBack}); absent: there is no earlier question. */
  back?: PendingBack
  /** Protocol 26: terminal sessions the run started, by id (the app offers to open them). */
  terminalSessions?: number[]
  /** Protocol 26: the session an Interactive Terminal node of the run waits for. */
  terminalSessionId?: number
}

/** One step of a run's transcript (`deckpilot_ipc::workflows::TranscriptEntry`, protocol 26). */
export interface TranscriptEntry {
  node: string
  label?: string
  /** The answer as text; `••••` when sensitive; absent while it waits. */
  answer?: string
  sensitive?: boolean
  answeredAt?: number
}

/** The result a node gives in a test run instead of running (`graph::test_mode::Mock`). */
export interface TestMock {
  outputs?: Record<string, string>
  /** A Run Command node's exit code (0 when unset). */
  exitCode?: number
  /** The node fails with this code instead. */
  fail?: string
}

/** A test run as `startWorkflowTest` asks for it (`deckpilot_ipc::workflows::WorkflowTest`). */
export interface WorkflowTest {
  workflow: string
  source: { type: "draft" } | { type: "revision"; revision: number }
  inputs?: Record<string, string>
  mode: {
    mocks?: Record<string, TestMock>
    /** Nodes without a mock that open or change something run for real. */
    allowSideEffects?: boolean
  }
}

export interface MachineResourceBinding {
  key: string
  kind: ResourceKind
  value: string
}

export interface MachineConfig {
  os: Os
  bindings: MachineResourceBinding[]
}

export type ResourceStatus = "ok" | "missing" | "unbound" | "unchecked"

/** What kind of identifier an installed application is bound by (`deckpilot_apps::IdKind`). */
export type ApplicationIdKind = "bundle" | "appPaths" | "aumid" | "desktopFile" | "path"

/** An installed application, as the pickers list it (`list_applications`). */
export interface InstalledApp {
  name: string
  /** What a binding stores: the stable id, or the path when there is none. */
  id: string
  kind: ApplicationIdKind
  path?: string
  /** It opens web pages. */
  browser: boolean
}

/** Where an IDE is installed on this computer, `null` when it was not found (`detect_ides`). */
export type DetectedIdes = Record<Exclude<KnownIdeKind, "system">, string | null>

/** What `open_repository` opened, and with which IDE. */
export interface OpenedRepository {
  repositoryName: string
  ide: IdeKind
}

export interface ResourceCheck {
  key: string
  kind: ResourceKind | null
  value: string | null
  status: ResourceStatus
  usedBy: string[]
}

export type Capability =
  | "profile-read"
  | "project-context"
  | "machine-resources"
  | "open-external"
  | "process-execution"
  | "process-inspect"
  | "process-control"
  | "network"
  | "notifications"
  | "credentials"
  | "variables-read"
  /** Temporary effects on keys (docs/key-effects.md). */
  | "key-effects"

export interface ModulePage {
  id: string
  title: string
  icon: string
  order: number
}

/** A feature module with its state, as reported by the backend. */
export interface ModuleInfo {
  id: string
  version: string
  name: string
  description: string
  /** Supported operating systems; empty means all. */
  platforms: Os[]
  pages: ModulePage[]
  capabilities: Capability[]
  config: ParameterSpec[]
  dependencies: string[]
  enabledByDefault: boolean
  enabled: boolean
  supported: boolean
  configValues: ActionParameters
  actionTypes: ActionType[]
  /** Read-only variables the module declares, in its own namespace. */
  variables?: VariableDeclaration[]
  /**
   * Gesture presets of the module (`ModuleInfo::gesture_presets`), or of a
   * plugin module (`PluginSummary.gesturePresets`, plugin API 1.10); absent
   * when none.
   */
  gesturePresets?: GesturePreset[]
  /**
   * Set only on a module that stands for an installed plugin
   * (experimental builds with `VITE_DECKPILOT_PLUGINS=1`; see
   * `lib/plugin-actions.ts`). Never sent by the backend's `list_modules`.
   */
  plugin?: PluginModuleState
  /**
   * Set only on a built-in module whose legacy action types a plugin
   * replaces (module migrations; see `lib/plugin-actions.ts`), by legacy
   * action type id. Never sent by the backend's `list_modules`.
   */
  legacy?: Record<string, LegacyActionState>
}

/** What the agent reports about the plugin behind a plugin module. */
export interface PluginModuleState {
  /** The plugin's lifecycle state (`enabled`, `disabled`, `broken`, …). */
  state: string
  /**
   * Why an action type cannot be placed or run now, by action type id.
   * Types without an entry are available.
   */
  unavailable: Record<string, string>
  /**
   * Of the unavailable types, those that only wait for permissions the
   * user can grant: the plugin's declared optional permissions naming the
   * action and not granted, by action type id. Read from the agent's
   * structured grants (`getPlugin`), never from `unavailable`'s words;
   * absent when they were not read.
   */
  grantable?: Record<string, string[]>
  /** The legacy action types of the built-in module this plugin replaces. */
  aliases?: LegacyAlias[]
  /**
   * The view kinds of the plugin's navigation entries. The host views
   * among them (`workflows`, `projects`, plugin API 1.9, `hostViews`) are
   * the app's own screens the plugin activates; the agent lists those only
   * while the plugin is enabled. See `lib/plugin-features.ts`.
   */
  hostViews?: string[]
  /** Status-bar items the app draws for the plugin (`activeProject`). */
  statusItems?: string[]
  /** Dashboard cards the app draws for the plugin (`activeProject`). */
  dashboardCards?: string[]
  /**
   * Where the agent routes the built-in module this plugin replaces
   * (`listModuleMigrations`); absent without a migration.
   */
  route?: LegacyAlias["route"]
}

/** A legacy action type and the plugin action type that replaces it. */
export interface LegacyAlias {
  /** `github.pull-requests`. */
  legacy: string
  /** `deckpilot.github.pull-requests`. */
  target: string
  /** The built-in module (`github`). */
  module: string
  /** The plugin (`deckpilot.github`). */
  plugin: string
  pluginName: string
  /** Where the agent routes the legacy type now. */
  route: "builtin" | "plugin" | "pluginWithdrawn"
  /** Why it is unavailable (`pluginWithdrawn`). */
  routeReason?: string
}

/** A legacy action type a plugin replaces, as the editors show it. */
export interface LegacyActionState {
  /** The plugin's action type that replaces it. */
  target: string
  plugin: string
  pluginName: string
  /** Why it cannot be placed or run (the user withdrew the plugin); `null` when it can. */
  unavailable: string | null
}

export interface MigrationNote {
  schemaVersion: number
  profile: string | null
  message: string
  createdAt: number
}

export interface Overview {
  appVersion: string
  os: Os
  databasePath: string
  development: boolean
  profileCount: number
  activeProfile: ProfileSummary | null
  activeProject: Project | null
  actionTypeCount: number
  deviceModelCount: number
  resourceBindingCount: number
}

export interface ImageSpec {
  width: number
  height: number
  format: "jpeg" | "bmp"
}

export interface DeviceModel {
  id: string
  vendor: string
  name: string
  usb: { vendorId: number; productId: number } | null
  capabilities: {
    keys: { rows: number; columns: number; image: ImageSpec | null } | null
    encoders: { count: number; pressable: boolean } | null
    touch: { zones: number; image: ImageSpec | null; gestures: TouchGesture[] } | null
    /** Adjustable brightness; absent in data from older versions. */
    brightness?: boolean
  }
  /** Legacy single value; `verification` is authoritative. */
  support: "descriptorOnly" | "unverified" | "verified"
  /** Per-platform verification status with evidence (docs/devices.md). */
  verification: PlatformVerification[]
  /** Colours of keys that set none; absent: the built-in defaults. */
  defaultAppearance?: DefaultAppearance | null
}

export type Platform = "macos" | "windows" | "linux"

export type VerificationLevel =
  | "unsupported"
  | "experimental"
  | "defined"
  | "driverImplemented"
  | "automatedTests"
  | "physicallyVerified"

export interface PlatformVerification {
  platform: Platform
  level: VerificationLevel
  /** `YYYY-MM-DD` */
  evidenceDate: string | null
  evidence: string
}

/** Vendor-neutral description of a device, as the agent reports it. */
export interface DeviceDescriptor {
  vendorId: string
  vendorName: string
  modelId: string
  displayName: string
  serial: string
  capabilities: DeviceModel["capabilities"]
  driver: { id: string; version: string } | null
  verification: PlatformVerification[]
}

export type FaceStyle = "empty" | "action" | "workflow" | "folder" | "back" | "notice"

/** Live status mark of a key (see "Button state" in docs/modules.md). */
export type Indicator = "ok" | "warning" | "error" | "running" | "unknown" | "loading"

export interface KeyFace {
  style: FaceStyle
  title: string
  detail?: string | null
  highlighted?: boolean
  /** Set only by the agent's live states; previews never have them. */
  indicator?: Indicator | null
  progress?: number | null
  toggle?: boolean | null
  appearance?: KeyAppearance | null
  /** Marks of a live state, drawn by the renderer (as the others above). */
  accent?: string | null
  glyph?: string | null
  badge?: string | null
  series?: number[] | null
  /** The key's icon by name (lib/icons.ts), drawn by the renderer. */
  symbol?: string | null
  /**
   * The key's action cannot run now (its plugin is missing, disabled or
   * unavailable): the compact missing-plugin face, with the `plug` icon in
   * place of any icon and the key's title. Never stored; the Inspector
   * says why (lib/action-availability.ts).
   */
  unavailable?: boolean
  /** The labels the key shows, resolved (lib/key-labels.ts); omitted when none. */
  labels?: FaceLabel[]
}

/** What the agent knows about a key's live state (`StateSnapshot`). */
export type StateSnapshot =
  | { type: "loading" }
  | {
      type: "ready"
      state: {
        label?: string | null
        detail?: string | null
        indicator?: Indicator | null
        progress?: number | null
      }
    }
  | { type: "failed"; error: { code: string; message: string } }

/** A watched key's state, as the agent reported it. */
export interface KeyStateEntry {
  action: string
  snapshot: StateSnapshot
}

/** Live states for `preview_layout`: current, or the last known ones (stale). */
export interface LivePreview {
  connected: boolean
  states: KeyStateEntry[]
}

/** The backend's `key-states` event (commands/key_states.rs). */
export type KeyStatesEvent = { watch: number } & (
  | { kind: "snapshot"; live: boolean; states: KeyStateEntry[] }
  | { kind: "changed"; states: KeyStateEntry[] }
  | { kind: "disconnected" }
  | { kind: "unsupported" }
)

export interface ControlFace {
  control: ControlId
  face: KeyFace
  /** With `render`: the key image as a PNG data URL. */
  image?: string
  /**
   * Bindings of this control on the page whose action cannot run from it,
   * with the reason (docs/device-controls.md). Omitted when there are none.
   */
  incompatible?: { trigger: Trigger; reason: IncompatibilityReason; message: string }[]
  /** With `render`: how the title comes out on the device. */
  text?: TextLayoutReport
  /**
   * With `render`: where the renderer put each label shown, in canvas units
   * (lib/key-labels.ts); omitted when the key shows no labels.
   */
  labelBoxes?: LabelBox[]
}

export type ConnectionState = "connected" | "disconnected"

/**
 * Why a device is, or is not, usable (IPC protocol 21, DP-USB-01); finer
 * than `ConnectionState`. A device that is present is never
 * `notConnected`. A value from a newer agent arrives as `unknown`.
 */
export type DeviceAvailability =
  | "connected"
  | "notConnected"
  | "usbPresentHidUnavailable"
  | "permissionDenied"
  | "unsupported"
  | "busy"
  | "communicationError"
  | "reconnecting"
  | "unknown"

export type LayoutStatus =
  | { type: "noProfile" }
  | { type: "unknownModel" }
  | { type: "missing" }
  | { type: "compatible"; layout: string; name: string }
  | { type: "invalid"; layout: string; name: string; issues: string[] }

export interface DeviceId {
  model: string
  serial: string
}

export interface DeviceInfo {
  id: DeviceId
  modelName: string
  state: ConnectionState
  layout: LayoutStatus
  page: string | null
  source: string
  /** Absent from older agents. */
  descriptor?: DeviceDescriptor
  /**
   * The layout *Back to previous layout* returns this device to, in the
   * active profile; absent when there is none (and from older agents).
   */
  previousLayout?: string
  /** The id of the page shown (`page` is its name); absent from older agents. */
  pageId?: string
  /** Why the device is (not) usable; absent from agents before protocol 21. */
  availability?: DeviceAvailability
}

/**
 * Where the editor shows the device in a live preview (IPC protocol 16,
 * docs/editor-navigation-and-simulation.md): a page stack of a layout, or
 * Back to previous layout.
 */
export type LiveNavigation =
  { type: "show"; layout: string; stack: string[] } | { type: "layoutBack" }

/** What a device shows, as the agent reports it to a live preview session. */
export interface DeviceNavigation {
  profile: string | null
  layout: string | null
  /** The pages it went through, the page shown last. */
  stack: string[]
  connected: boolean
  /** It shows the session's profile and layout (the editor's draft). */
  inScope: boolean
  /** Grows with every state reported: the higher of two is newer. */
  seq: number
  /**
   * The Auto Exit countdown of the folder shown, as its protected Back key
   * shows it; absent without one (and from older agents).
   */
  folderCountdown?: FolderCountdown
}

/** A folder's Auto Exit countdown on its Back key (`deckpilot_core::FolderCountdown`). */
export interface FolderCountdown {
  /** Whole seconds left, rounded up. */
  seconds: number
  /** Paused while a run started from the folder is not over. */
  paused?: boolean
}

/** What the live preview session reports (`commands/live_preview.rs`). */
export type LiveSyncUpdate =
  | { kind: "started"; navigation: DeviceNavigation; resumed: boolean }
  | { kind: "applied"; revision: number }
  | { kind: "navigated"; navigation: DeviceNavigation; own: boolean }
  | { kind: "refused"; reason: string | null; message: string }
  | { kind: "ended"; reason: string }
  | { kind: "disconnected" }
  | { kind: "unsupported" }

export type LiveSyncEvent = LiveSyncUpdate & { session: number }

export interface ProfileInfo {
  id: string
  name: string
}

export interface AgentStatus {
  version: string
  protocol: number
  /** Workflows running in the background; absent from older agents. */
  runningExecutions?: number
  pid: number
  startedAt: number
  dataDir: string
  logDir: string
  endpoint: string
  backend: string
  profiles: ProfileInfo[]
  activeProfile: ProfileInfo | null
  activeProject: Project | null
  devices: DeviceInfo[]
  brightness: number
  lastInputAt: number | null
  /** The agent build's distribution record; absent from 0.6.0-alpha.3 and older agents. */
  distribution?: DistributionRecord
  /** Whether the agent's tray icon exists and is shown; absent before protocol 22. */
  tray?: TrayState
}

/**
 * Whether the agent's tray icon (macOS: its menu bar item) exists and is
 * shown (IPC protocol 22, DP-TRAY-01). `noHost`: Linux, created but no
 * StatusNotifier host on the session bus (GNOME without an AppIndicator
 * extension). `hostUnknown`: Linux, created, not known whether shown.
 * `unavailable`: could not be created. `disabled`: started `--headless`.
 * A value from a newer agent arrives as `unknown`.
 */
export type TrayState = "shown" | "noHost" | "hostUnknown" | "unavailable" | "disabled" | "unknown"

/** Who delivered a build, its version and target (docs/distribution/README.md, section 1). */
export interface DistributionRecord {
  /** `github`, `apt`, `mac_app_store`, ... */
  distributionChannel: string
  updateProvider: string
  packageFormat?: string | null
  releaseChannel: string
  applicationVersion: string
  platform: string
  architecture: string
  developmentOverride?: boolean
}

export type AgentCompatibility =
  | { type: "compatible" }
  | { type: "agentOutdated"; agent: string; app: string }
  | { type: "agentNewer"; agent: string; app: string }
  | { type: "unknown"; agent: string; app: string }
  /** The agent is too old for any protocol this app speaks; replace it. */
  | { type: "updateRequired"; agent: string; app: string }
  /** The agent came from another distribution channel; `agent` and `app` are channel names. */
  | { type: "otherDistribution"; agent: string; app: string }

/** What a connection to the agent can do, from its negotiated protocol. */
export type AgentCapability =
  | "workflows"
  | "prepareForUpdate"
  | "moduleNamespaces"
  | "encryptedDatabase"
  | "backgroundExecutions"
  | "notifications"
  | "variables"
  | "workSession"
  | "variableRegistry"
  | "plugins"
  | "keyStates"
  | "pluginDialogs"
  | "locale"
  | "simulateInput"
  | "restoreBundled"
  | "livePreview"
  | "displayTemplates"
  | "keyLabels"
  /** `object`/`map` value types, member entries, `structured` previews (protocol 18). */
  | "structuredVariables"
  | "calls"
  /** `DeviceInfo.availability` and devices present but never opened (protocol 21). */
  | "deviceStates"
  /** `AgentStatus.tray` (protocol 22). */
  | "trayStatus"
  /** Interactive terminal sessions (protocol 23, docs/terminal.md). */
  | "terminal"
  /** Paused runs, answers and checklist ticks (protocol 24). */
  | "interactiveWorkflows"
  /**
   * Decision workflows (protocol 26): graph format 2, workflow revisions,
   * enable/disable, workflow files and test runs.
   */
  | "decisionWorkflows"
  /**
   * The Workday confirmation window (protocol 27): the work session
   * settings `confirmWindowMs`, `countFrom` and `verifyGesture`, and the
   * snapshot's `counting`, `confirmation`, `completed` and `waiting`.
   */
  | "workSessionConfirmation"
  /**
   * The trigger context (protocol 28): the runtime-only
   * `workflow.trigger.…` variables and the reason `noTriggerKey`.
   */
  | "triggerContext"
  /**
   * Key effects (protocol 28): the user's effect profiles and the effects a
   * device's keys show (`watchKeyEffects`).
   */
  | "keyEffects"

/**
 * Calls as the agent reports it (protocol 19, `deckpilot_ipc::calls`):
 * never a meeting title, participant or process name.
 */
export interface CallsStatus {
  /** A provider is installed with the user's consent. */
  installed: boolean
  /** `idle`, `incoming`, `outgoing`, `connecting`, `active`, `ending`, `ended`, `failed`, `unknown`. */
  state: string
  provider?: string
  /** Whether any control is possible (false for detection-only Teams). */
  controls: boolean
  devices: CallsDevice[]
  layouts: CallsLayout[]
  /**
   * Counts up whenever the rest changes, within one run of the agent. An
   * answer and an event may arrive in either order: the higher one wins.
   */
  revision: number
}

export interface CallsDevice {
  device: DeviceId
  overlay: boolean
  shown: boolean
  suspended: boolean
  /** The page the device previews for the editor; absent once the agent ended it. */
  preview?: CallsPageKind
}

export interface CallsLayout {
  model: string
  layout: string
  name: string
  edited: boolean
  templateVersion: string
  /** The call pages, each control with whether the provider supports it now. */
  pages: CallsPage[]
  /** Absent when the layout has no "Back to work" key: nothing to set. */
  back?: BackToWork
}

export type CallsPageKind = "incoming" | "outgoing" | "active"

export interface CallsPage {
  page: CallsPageKind
  /** The page's name in the layout. */
  name: string
  controls: CallsControl[]
}

export interface CallsControl {
  control: ControlId
  /** `answer`, `reject`, `cancel-outgoing`, `end`, `mic-toggle`, `camera-toggle`, `return-to-work`, ... */
  action: string
  supported: boolean
  /** Why not: `provider-has-no-api`, `platform-not-supported`, ... */
  reason?: string
}

/** When a device that went back to work shows the call again. */
export type BackToWorkMode =
  | { kind: "timer"; seconds: number }
  | { kind: "completion" }
  | { kind: "completionOrMax"; maxSeconds: number }

export interface BackToWork {
  mode: BackToWorkMode
  onFailure: "resume" | "stay"
  onCancel: "resume" | "stay"
  allDevices: boolean
}

/** What became of the agent's reload after a save (`commands/reload.rs`). */
export type AgentReload =
  | { state: "applied" }
  | { state: "notRunning" }
  | { state: "timedOut" }
  | { state: "failed"; message: string }

/** A saved value, returned once the agent has read it (or could not). */
export type Saved<T> = T & { agentReload: AgentReload }

export interface AgentConnection {
  running: boolean
  status: AgentStatus | null
  canStart: boolean
  compatibility: AgentCompatibility | null
  appVersion: string
  /** Protocol of the connection: the lower of the app's and the agent's. */
  protocol?: number | null
  capabilities?: AgentCapability[]
  /** While no agent runs: an agent this app started exited unexpectedly. */
  supervision?: AgentSupervision | null
}

/** How an agent process ended. */
export interface AgentExit {
  success: boolean
  /** None if a signal ended it. */
  code: number | null
  /** The signal that ended it (Unix). */
  signal: number | null
}

/**
 * An agent this app started exited unexpectedly (supervisor.rs): it is
 * restarted after a delay, at most `max` times in 10 minutes, then it stays
 * stopped until the user restarts it.
 */
export type AgentSupervision =
  | { state: "restarting"; restart: number; max: number; delayMs: number; exit: AgentExit }
  | { state: "stopped"; restarts: number; windowMinutes: number; exit: AgentExit }

export type UpdateMode = "notifyOnly" | "downloadAndAsk" | "installWhenIdle"

/** Stable releases only (default), or also alpha, beta and rc builds. */
export type UpdateChannel = "stable" | "prerelease"

export interface UpdatePreferences {
  mode: UpdateMode
  automaticChecks: boolean
  checkIntervalHours: number
  lastCheck: number | null
  channel: UpdateChannel
}

export interface UpdateInfo {
  version: string
  notes: string | null
  date: string | null
}

/** Who delivered a build (docs/distribution/README.md, section 1). */
export type DistributionChannel =
  "github" | "homebrew" | "winget" | "apt" | "flathub" | "mac_app_store" | "microsoft_store"

/**
 * Who updates the installation, from the channel; `none` also for a GitHub
 * build that cannot update itself (see `notConfiguredReason`).
 */
export type UpdateProviderKind =
  "github_release" | "external_package_manager" | "store_managed" | "none"

/** The class of the build's own version. */
export type ReleaseChannel = "stable" | "beta" | "alpha"

export type PackageFormat =
  "app" | "msi" | "nsis" | "deb" | "rpm" | "appimage" | "flatpak" | "mas_pkg" | "msix"

/** What the update provider of the build may do. */
export interface UpdateCapabilities {
  /** Download and install updates in the app. */
  selfUpdate: boolean
  /** Check, download and install in the background. */
  automaticUpdates: boolean
  /** Choose between the stable and prerelease channel. */
  channelChoice: boolean
  /** Check for a newer version (for package managers: the version notice). */
  versionCheck: boolean
}

/**
 * The backend's update state (`UpdateState` in
 * `apps/desktop/src-tauri/src/updates.rs`). `src/test/fixtures/update-states.json`
 * is written by a Rust test from that type and checked against this one.
 */
export interface UpdateState {
  currentVersion: string
  /** Whether this build updates itself: a GitHub build with a key. */
  configured: boolean
  target: string
  endpoint: string
  preferences: UpdatePreferences
  phase: "idle" | "checking" | "downloading" | "ready" | "installing"
  available: UpdateInfo | null
  progress: { downloaded: number; total: number | null } | null
  error: string | null
  distributionChannel: DistributionChannel
  updateProvider: UpdateProviderKind
  releaseChannel: ReleaseChannel
  supportsAutomaticUpdates: boolean
  /** The installed format, where known. */
  packageFormat: PackageFormat | null
  capabilities: UpdateCapabilities
  /** The channel that updates the installation when the app does not. */
  managedBy: DistributionChannel | null
  /** How the user updates then: a command (package managers) or a sentence (stores). */
  updateInstruction: string | null
  /** Why the build has no updates, for the `none` provider. */
  notConfiguredReason: string | null
  /** A debug build's development override replaced the compiled channel. */
  developmentOverride: boolean
}

export interface LaunchView {
  launch: {
    previousVersion: string | null
    currentVersion: string
    firstAfterUpdate: boolean
  } | null
  encryption: { enabled: boolean; passwordRequired: boolean }
}

export type WindowSize = "fit" | "compact" | "medium" | "large" | "fullscreen"

/** A native window as the window manager knows it. */
export interface WindowSpec {
  id: string
  title: string
  size: WindowSize
  blocking: boolean
}

export type DatabaseState = "missing" | "plaintext" | "encrypted"

/** How the database key is protected; see `docs/security.md`. */
export type ProtectionMode = "systemManaged" | "password"

export type LockReason =
  "startup" | "requested" | "idle" | "sleep" | "screenLocked" | "keyUnavailable"

/**
 * How the user is verified for sensitive operations and after a lock:
 * the DeckPilot password, the operating system (Touch ID / login
 * password), or — with a system key and no system check — only an
 * explicit confirmation.
 */
export type Verification = "password" | "touchId" | "devicePassword" | "confirmationOnly"

export type AutoLock = "never" | "sleep" | "screenLock" | "idle15Minutes" | "idle1Hour"
export type Reauthentication = "sensitiveOnly" | "afterUpdate" | "everyLaunch"

export interface SecurityPolicy {
  autoLock: AutoLock
  reauthentication: Reauthentication
}

/** Whether the configuration can be used; see `docs/security.md`. */
export interface SecurityView {
  database: DatabaseState
  protection: ProtectionMode | null
  unlocked: boolean
  /** The user must authenticate before continuing (security policy). */
  confirmationRequired: boolean
  lockReason: LockReason | null
  /** The agent is reading the key; the credential store may show a prompt. */
  waitingForKeyStore: boolean
  /** A key file exists but its database is missing; nothing is created. */
  databaseMissing: boolean
  /** Whether the agent can detect this computer's screen lock. */
  screenLockDetection: boolean
  /** Why the configuration could not be opened automatically. */
  problem: string | null
  /** Name of the credential store, e.g. "macOS Keychain". */
  keyStore: string
  verification: Verification
  /** Stored policy; present while unlocked. */
  policy: SecurityPolicy | null
  agentRunning: boolean
  appVersion: string
  /** Unencrypted copies kept after encrypting a legacy database. */
  legacyCopies: string[]
  backupDir: string
}

export interface ExportResult {
  path: string
  profiles: number
  modules: number
  bytes: number
}

export type ImportConflict = { type: "sameId"; name: string } | { type: "sameName"; id: string }

export interface ImportProfilePreview {
  id: string
  name: string
  actions: number
  workflows: number
  projects: number
  layouts: number
  conflict: ImportConflict | null
  modules: string[]
}

export interface ImportModulePreview {
  id: string
  name: string | null
  status: "ready" | "missing" | "incompatible"
  enabled: boolean
  skippedSettings: string[]
  problem: string | null
}

export interface MissingResource {
  key: string
  kind: ResourceKind | null
  profiles: string[]
}

export interface ImportPreview {
  exportedAt: number
  appVersion: string
  profiles: ImportProfilePreview[]
  modules: ImportModulePreview[]
  unknownActionTypes: string[]
  missingResources: MissingResource[]
  warnings: string[]
  localProfiles: [string, string][]
  /** Portable application settings in the export. */
  settings: AppSettings
  /** Shared variables in the export (deckpilot_portability::VariablesPreview). */
  variables: ImportVariablesPreview
  /**
   * Close Application actions of the export. Each is imported unbound (it
   * closes nothing) unless confirmed in `ImportOptions.confirmedCloseActions`.
   */
  closeActions?: ImportCloseAction[]
  /**
   * Scripts of the export (deckpilot_portability::ScriptPreview). Each arrives
   * untrusted, with no grants, and never runs until reviewed; nothing runs on
   * import.
   */
  scripts?: ImportScriptPreview[]
}

/** A script an import brings. */
export interface ImportScriptPreview {
  profile: string
  id: string
  name: string
  /** Size of its source, in bytes. */
  bytes: number
}

/**
 * A Close Application action an import brings (deckpilot_portability::CloseActionPreview):
 * one entry per copy, a profile's or the layout library's. Confirmation is by
 * `action` id and covers every copy.
 */
export interface ImportCloseAction {
  /** Its profile; `null` for a copy in the layout library. */
  profile: string | null
  profileName: string | null
  inLibrary: boolean
  /** Its id in the export. */
  action: string
  name: string
  /** A resource key, or `role:<name>` for a project role. */
  application: string | null
  /** The key is bound on this computer: confirming it closes a real application here. */
  boundHere: boolean
  /** It force-quits (its own setting or an override). */
  force: boolean
}

/** The shared variables an import brings. */
export interface ImportVariablesPreview {
  /** Variables that do not exist here and would be created. */
  new: string[]
  /** Variables that exist here with the same type; the local definition is kept. */
  existing: string[]
  /** Variables whose type differs from the local one; their values are not imported. */
  incompatible: string[]
  /** Values of profiles and projects. */
  values: number
  /** Global values, applied only with the application settings. */
  globalValues: number
}

export type ImportMode = "merge" | "replace"
export type ConflictResolution = "keepBoth" | "replace" | "skip"

export interface ImportOptions {
  mode: ImportMode
  profiles: string[]
  conflicts: Record<string, ConflictResolution>
  moduleSettings: boolean
  appSettings: boolean
  /** Close Application actions (ids as in the export) the user confirmed. */
  confirmedCloseActions?: string[]
}

/** Application settings that mean the same on every computer. */
export interface AppSettings {
  updates?: { mode: UpdateMode; automaticChecks: boolean; checkIntervalHours: number }
}

/** The end of the agent's log. */
export interface LogView {
  directory: string
  file: string | null
  lines: string[]
  truncated: boolean
}

/** One log in a diagnostics bundle. */
export interface DiagnosticsLogSummary {
  file: string
  lines: number
  truncated: boolean
}

/** A prepared diagnostics bundle: shown in full before it is saved. */
export interface DiagnosticsPreview {
  token: string
  fileName: string
  /** The whole bundle, exactly as it will be saved. */
  text: string
  bytes: number
  logs: DiagnosticsLogSummary[]
  findings: number
}

export interface SavedDiagnostics {
  path: string
  bytes: number
}

export interface ImportSummary {
  imported: [string, string][]
  removed: [string, string][]
  skipped: string[]
  renamed: string[]
  modules: string[]
  settings: string[]
  /** Shared variables that were created. */
  variables: string[]
  /** Number of shared variable values that were set. */
  variableValues: number
  /** Values that were not imported, and why. */
  skippedValues: string[]
  /** Close Application actions imported unbound because they were not confirmed. */
  unboundCloseActions?: string[]
  /** Scripts written, each untrusted until reviewed on the Scripts page. */
  scripts?: string[]
  /** Key effect profiles added (payload version 10). */
  effectProfiles?: string[]
  /** Key effect profiles of the export kept as they are here (same id). */
  keptEffectProfiles?: string[]
  /**
   * The import was committed, but the app could not reload the imported
   * module settings; they take effect when it starts next.
   */
  reloadFailed?: boolean
}

// Shared variables and references (deckpilot_core::variables). Contract
// only: nothing sends or receives these yet. See docs/action-architecture.md.

export type VariableType =
  | { type: "string" }
  | { type: "integer" }
  | { type: "boolean" }
  | { type: "projectId" }
  | { type: "profileId" }
  | { type: "resource"; kind?: ResourceKind }
  | { type: "json" }
  /** The name of a stored credential, never the secret. */
  | { type: "secretRef" }
  /**
   * One object of a shape (protocol 18). Never text: read its members
   * (`….repository.name`), or pass it whole to a JSON parameter.
   */
  | { type: "object"; shape: Shape }
  /** Objects of a shape by key, in order (protocol 18). Never text. */
  | { type: "map"; of: Shape }
  /**
   * A program and its arguments, one item each (project variables only,
   * protocol 25). Never text: it fills a one-argument-per-line parameter
   * whole, one line per item.
   */
  | { type: "argv" }

/** The shapes of structured values (docs/variables.md §2.8). */
export type Shape = "repository"

/** Scalar members of a structured value, by name; groups (`remote`) nest. */
export type Members = { [name: string]: string | number | boolean | null | Members }

export type VariableValue =
  | { type: "string"; value: string }
  | { type: "integer"; value: number }
  | { type: "boolean"; value: boolean }
  | { type: "projectId"; value: string }
  | { type: "profileId"; value: string }
  | { type: "resource"; value: ResourceRef }
  | { type: "json"; value: unknown }
  | { type: "secretRef"; value: string }
  | { type: "object"; value: { shape: Shape; members: Members } }
  | { type: "map"; value: { shape: Shape; entries: { key: string; members: Members }[] } }
  | { type: "argv"; value: string[] }

/** The types a project variable can have (`ProjectVariableType`). */
export type ProjectVariableType =
  | { type: "string" }
  | { type: "integer" }
  | { type: "boolean" }
  | { type: "argv" }
  | { type: "secretRef" }

/** Rules a project variable's values must follow, by type; all optional. */
export interface ProjectVariableValidation {
  /** Text: most characters. */
  maxLength?: number
  /** Text: a regular expression the whole value must match somewhere. */
  pattern?: string
  /** Text: the only values allowed. */
  choices?: string[]
  /** Number: smallest and largest value. */
  min?: number
  max?: number
  /** Command: most items. */
  maxItems?: number
}

/**
 * A project variable (`docs/variables.md`, "Project variables"):
 * database-wide; each project of a profile may set its own value.
 */
export interface ProjectVariableDefinition {
  key: string
  label: string
  description?: string
  valueType: ProjectVariableType
  default?: VariableValue
  required?: boolean
  validation?: ProjectVariableValidation
  /** The built-in `environment`: never removed, renamed or retyped. */
  builtin?: boolean
}

/** What is wrong with a value or a rule (`ValueIssue`). */
export type ProjectVariableIssue =
  | "wrongType"
  | "tooLong"
  | "lineBreak"
  | "pattern"
  | "choices"
  | "outOfRange"
  | "items"
  | "item"
  | "notForType"
  | "limit"

/** A project variable's value in one project (`project_variable_values`). */
export interface ProjectVariableState {
  key: string
  state: "overridden" | "inherited" | "missing" | "invalid"
  /** A `secretRef` is the credential's name, never the secret. */
  effective: VariableValue | null
  source: "override" | "default" | null
  requiredWithoutValue?: boolean
  issue?: ProjectVariableIssue
}

/** Most specific first: execution, project, profile, global. */
export type VariableScope = "global" | "profile" | "project" | "execution"

export type ScopeKey =
  | { kind: "global" }
  | { kind: "profile"; profile: string }
  | { kind: "project"; profile: string; project: string }
  | { kind: "execution"; execution: string }

/** A shared variable; `key` is `namespace.name` without `shared.`. */
export interface VariableDefinition {
  key: string
  label?: string
  description?: string
  valueType: VariableType
  scopes: VariableScope[]
  default?: VariableValue
  sensitive?: boolean
  module?: string
}

/** Which project a context uses; previews always say which. */
export type ProjectSource = "application" | "execution" | "explicit"

export type ResolutionPhase = "preview" | "execution"

/** The explicit context references are resolved in. */
export interface ResolutionContext {
  profile: string
  project?: string
  projectSource?: ProjectSource
  device?: DeviceId
  workflow?: string
  execution?: string
  phase?: ResolutionPhase
}

export type ValueSource =
  | { type: "scope"; scope: ScopeKey }
  | { type: "default" }
  | { type: "system" }
  | { type: "stepOutput"; node: string }

export type MissingReason =
  | "unknownVariable"
  | "noValue"
  | "noProject"
  | "noDevice"
  | "noWorkflow"
  | "noExecution"
  | "noOutput"
  | "otherProfile"
  /** Protocol 18: the structured variable has no such member. */
  | "unknownMember"
  /** Protocol 18: the project has no repository with that key. */
  | "repositoryNotInProject"
  /** Protocol 25: a required project variable without a value in the project. */
  | "requiredWithoutValue"
  /** Protocol 25: the project's value does not fit the project variable. */
  | "invalidValue"
  /** Protocol 18: several repositories and none is the default. */
  | "noDefaultRepository"
  /** Protocol 28: a `workflow.trigger.…` key field in a run no key started. */
  | "noTriggerKey"

/** What the agent's resolver reports for one reference. */
export type ReferenceStatus =
  | { status: "resolved"; value: VariableValue; source: ValueSource }
  | { status: "redacted"; valueType: VariableType; source: ValueSource }
  /** A structured value, summarised: how many objects, never a member (protocol 18). */
  | { status: "structured"; valueType: VariableType; entries: number; source: ValueSource }
  | { status: "unavailableUntilRuntime" }
  | { status: "missing"; reason: MissingReason }
  | { status: "typeMismatch"; found: VariableType }
  | { status: "permissionDenied" }
  /** The owning module is disabled or not installed (protocol 9). */
  | { status: "unavailable"; owner: string }
  | { status: "invalid"; message: string }

/** A reference (without braces) to preview, and the parameter it fills. */
export interface PreviewItem {
  reference: string
  expected?: ParameterKind
}

export interface ReferencePreview {
  reference: string
  status: ReferenceStatus
}

export type VariableGroup =
  | "shared"
  | "system"
  | "profile"
  | "project"
  | "workflow"
  | "stepOutput"
  /** Variables a module declares (protocol 9). */
  | "module"

/** `unavailable`: the owning module is disabled or missing (protocol 9). */
export type ReferenceAvailability = "available" | "runtimeOnly" | "notInContext" | "unavailable"

/** Metadata of one reference the picker can insert; never a value. */
export interface CatalogEntry {
  reference: string
  label: string
  description?: string
  group: VariableGroup
  valueType: VariableType
  scope?: VariableScope
  module?: string
  sensitive?: boolean
  dynamic?: boolean
  availability: ReferenceAvailability
  /** Who owns it (protocol 9). */
  owner?: VariableOwner
  /** Core and module variables are read-only (protocol 9). */
  readOnly?: boolean
  /** A legacy id kept as an alias; insert `deprecated.canonical` instead (protocol 9). */
  deprecated?: Deprecation
  /** For core and module variables: what the value depends on (protocol 9). */
  declaredScope?: DeclaredScope
  /** For a structured variable: the scalar members of its shape (protocol 18). */
  members?: CatalogMember[]
  /** For a map: its keys in the context's project, in order (protocol 18). */
  mapKeys?: string[]
  /** Listed for its members only; never offered itself (protocol 18). */
  membersOnly?: boolean
  /**
   * For one member of a structured variable: that variable's reference
   * (protocol 18). Composed by the desktop app from `members` and `mapKeys`.
   */
  memberOf?: string
}

/** One scalar member of a shape (protocol 18). */
export interface CatalogMember {
  path: string
  label: string
  valueType: VariableType
  nullable?: boolean
  /** May be shown on a key; ids and folder paths never are. */
  displaySafe?: boolean
}

// The unified variable registry (deckpilot_core::variables::registry).
// See docs/variables.md.

/** Who owns a variable: the core, a module (in its namespace) or the user. */
export type VariableOwner = { kind: "core" } | { kind: "module"; module: string } | { kind: "user" }

/** What the value of a declared variable depends on. */
export type DeclaredScope =
  "machine" | "profile" | "project" | "device" | "workflow" | "execution" | "workSession"

/** What must be in the context for a declared variable to have a value. */
export type Requirement = "project" | "device" | "workflow" | "execution" | "workSession"

/** A read-only variable the core or a module declares. */
export interface VariableDeclaration {
  /** Canonical id, e.g. `projects.current.id`. */
  id: string
  name: string
  description?: string
  valueType: VariableType
  scope: DeclaredScope
  requires?: Requirement[]
  sensitive?: boolean
  readOnly: boolean
}

/** An older id that still resolves, and the id to use instead. */
export interface Deprecation {
  canonical: string
  since: string
}

export interface CatalogFilter {
  query?: string
  groups?: VariableGroup[]
  compatibleWith?: ParameterKind
  includeUnavailable?: boolean
}

// Gestures and work sessions (deckpilot_core::gesture, ::work_session).
// Contract only: nothing sends or receives these yet. See
// docs/gestures-and-work-session.md.

export type Gesture = "click" | "doubleClick" | "longPress"

export interface GestureTimings {
  doubleClickMs: number
  longPressMs: number
}

/** Timings of one key of a page; unset values use the defaults. */
export interface KeyGestureSettings {
  control: ControlId
  doubleClickMs?: number
  longPressMs?: number
}

export type WorkSessionState =
  "idle" | "starting" | "working" | "verifyingEnd" | "readyToFinish" | "stopping"

export type WorkSessionProblem =
  | "startFailed"
  | "startInterrupted"
  | "verificationFailed"
  | "verificationInterrupted"
  | "notReady"
  | "approvalExpired"
  | "approvalInvalidated"
  | "needsReview"

export interface WorkSessionNotice {
  problem: WorkSessionProblem
  message: string
  atMs: number
}

export interface VerificationOutcome {
  canFinish: boolean
  details?: string
}

export interface VerificationRecord {
  id: string
  outcome?: VerificationOutcome
  atMs: number
}

/** The open confirmation window (protocol 27): one click before `deadlineMs` finishes. */
export interface ConfirmationWindow {
  approval: string
  openedAtMs: number
  deadlineMs: number
  windowMs: number
}

/** While idle: the session that ended last (protocol 27). */
export interface CompletedSession {
  session: string
  elapsedMs: number
  stoppedAtMs: number
}

/**
 * Elapsed time at `asOfMs`; while `counting`, add the time since. An agent
 * before protocol 27 sends no `counting`: the timer runs in working,
 * verifyingEnd and readyToFinish there.
 */
export interface WorkSessionSnapshot {
  state: WorkSessionState
  session?: string
  profile?: string
  project?: string
  startedAtMs?: number
  elapsedMs: number
  asOfMs: number
  verification?: VerificationRecord
  approval?: string
  notices?: WorkSessionNotice[]
  counting?: boolean
  confirmation?: ConfirmationWindow
  completed?: CompletedSession
  /** The start or verification run waits for an answer in the app. */
  waiting?: boolean
}

/**
 * What a work session key shows and which rules it follows: the machine
 * state, refined. `failed` and `expired` follow `working`'s rules and
 * `completed` follows `idle`'s unless a rule names them.
 */
export type WorkSessionKeyState =
  | "idle"
  | "starting"
  | "working"
  | "failed"
  | "verifyingEnd"
  | "readyToFinish"
  | "expired"
  | "stopping"
  | "completed"

/** Where the counted time of a new session begins. */
export type CountFrom = "press" | "started"

/** The gesture that starts the end-of-day check on a key with the default rules. */
export type VerifyGesture = "longPress" | "doubleClick"

/** Operations a work session key can ask for (deckpilot_core::stateful). */
export type WorkSessionOperation =
  | "start"
  | "cancelStart"
  | "verify"
  | "cancelVerification"
  | "finish"
  | "continueWorking"
  | "status"
  | "retry"
  | "acknowledge"

/** In `state`, `gesture` asks for `operation`. */
export interface StatefulRule<S, O> {
  state: S
  gesture: Gesture
  operation: O
}

/**
 * What a stateful key follows. Without `rules`, the machine's default
 * table applies, with the profile's verify gesture (long press unless set
 * to double click): idle and completed click → start; starting long press
 * → cancelStart; working click → status, verify gesture → verify; failed
 * click → acknowledge, verify gesture → retry; verifyingEnd long press →
 * cancelVerification; readyToFinish click → finish, verify gesture →
 * verify again; expired click → acknowledge, verify gesture → verify.
 * Only on click, double click or long press bindings; `finish` only on
 * click; every stateful binding of a key has the same machine and rules.
 */
export type StatefulBinding = {
  machine: "workSession"
  rules?: StatefulRule<WorkSessionKeyState, WorkSessionOperation>[]
}

/** Read-only system variables of the active work session (`missing` without one). */
export type WorkSessionVariable =
  | "system.work.session.id"
  | "system.work.session.state"
  | "system.work.session.startedAt"
  | "system.work.session.elapsedSeconds"
  | "system.work.session.projectId"
  | "system.work.session.canFinish"

// Work sessions over protocol 8 (`deckpilot_ipc::work_session`, the Tauri
// commands in `commands/work_session.rs`). docs/gestures-and-work-session.md §9.
// No request starts, verifies or finishes a session: only its key does (D11).

/** How keys and the page show elapsed time: `h:mm` (D4) or `h:mm:ss`. */
export type ElapsedFormat = "minutes" | "seconds"

/** `work_session_settings` of a profile. */
export interface WorkSessionSettings {
  /** The profile they belong to: set in answers; when saving, `profileId` decides. */
  profile?: string
  /** Runs before the timer starts; `null`: the session starts at once. */
  startWorkflow: string | null
  /** Must declare the output `canFinish` (boolean); `null`: the verify gesture passes at once (D12). */
  verificationWorkflow: string | null
  /** 60–86400. No longer used: the confirmation window replaced it (kept for older agents). */
  approvalTtlSeconds: number
  /** 60–86400. */
  reviewGapSeconds: number
  elapsedFormat: ElapsedFormat
  /** 2000–60000 (default 5000). Absent from an agent before protocol 27. */
  confirmWindowMs?: number
  /** Default `press`. Absent from an agent before protocol 27. */
  countFrom?: CountFrom
  /** Default `longPress`. Absent from an agent before protocol 27. */
  verifyGesture?: VerifyGesture
  /** When last saved; unset for defaults never saved. Ignored when saving. */
  updatedAtMs?: number
}

export type WorkSessionReviewKind = "agentDown" | "sleep" | "clockBack" | "clockForward"

/** A gap of uncertain time; counted until the user excludes it (D8). */
export interface WorkSessionReview {
  id: number
  kind: WorkSessionReviewKind
  fromMs: number
  toMs: number
  /** Unset: not reviewed yet (counted). */
  resolution?: "counted" | "excluded"
  resolvedAtMs?: number
}

export interface WorkSessionInterval {
  seq: number
  startedAtMs: number
  /** Unset while the interval is open. */
  endedAtMs?: number
  endReason?: "stopped" | "gapExcluded"
}

export interface WorkSessionTransition {
  seq: number
  atMs: number
  from: string
  event: string
  to: string
}

/** A stored session: the active one, or a finished or aborted one. */
export type WorkSessionRecordState = Exclude<WorkSessionState, "idle"> | "stopped" | "aborted"

/** One entry of the session history (`listWorkSessions`). */
export interface WorkSessionSummary {
  session: string
  profile: string
  project?: string
  state: WorkSessionRecordState
  requestedAtMs: number
  startedAtMs?: number
  stoppedAtMs?: number
  /** Counted time when the answer was made: the sum of the intervals. */
  elapsedMs: number
  intervals: WorkSessionInterval[]
  reviews: WorkSessionReview[]
  transitions: WorkSessionTransition[]
  verification?: VerificationRecord
  /** The session's last notice, until it is cleared. */
  notice?: WorkSessionNotice
}

// Shared Variables settings page (workstream D). Mirrors of the variable
// store (deckpilot_storage::variables, variable_references); the Tauri
// commands come with the store.

/** One place that uses a shared variable. */
export type VariableUse =
  /** A parameter or the label of an action instance. */
  | { type: "action"; action: string }
  /** A step, node, input or other part of a workflow. */
  | { type: "workflow"; workflow: string; node?: string }
  /** The label (or inline action) of a layout binding. */
  | { type: "binding"; layout: string; page: string; control: ControlId; trigger: Trigger }
  /** A trigger of a workflow that uses the variable; follows the workflow. */
  | {
      type: "trigger"
      workflow: string
      index: number
      kind: TriggerKind
    }

/** A use of a shared variable, with names for display. */
export interface VariableReference {
  profile: string
  profileName: string
  use: VariableUse
  /** The action, workflow or layout name. */
  ownerName: string
  /** Where inside it, e.g. `parameters.project_id`. */
  path: string
}

/** A value of a shared variable at one scope. */
export interface SharedVariableValue {
  scope: ScopeKey
  /** Left out for sensitive variables: their values are never sent. */
  value?: VariableValue
}

/**
 * A shared variable as the settings page shows it: the definition, the
 * values that apply to the profile being edited (global, the profile, its
 * projects) and every use in any profile.
 */
export interface SharedVariable {
  definition: VariableDefinition
  values: SharedVariableValue[]
  references: VariableReference[]
}

/**
 * How a shared layout fits a device model: made for it, fits it, misses
 * controls it binds (and how many triggers on them), or the model is not in
 * the catalog.
 */
export type ModelFit =
  | { type: "native" }
  | { type: "fits" }
  | { type: "missing"; controls: ControlId[]; triggers: number }
  | { type: "unknownModel" }

export interface LayoutCompatibility {
  model: string
  modelName: string
  fit: ModelFit
  /** The fit in words, for a tooltip. */
  explanation: string
}

/** A profile a shared layout is assigned to. */
export interface LayoutAssignment {
  profileId: string
  profileName: string
  /** Position in the profile's order of layouts. */
  position: number
  /** The profile's default layout for the layout's model. */
  isDefault: boolean
}

/**
 * A layout stored once and assigned to any number of profiles; each
 * profile keeps its own order and default layout per device model.
 */
export interface SharedLayoutSummary {
  id: string
  name: string
  model: string
  /** `null`: the model is not in the catalog. */
  modelName: string | null
  pages: number
  bindings: number
  /** Seconds since the epoch. */
  updatedAt: number
  /** The profiles that use it. */
  profiles: LayoutAssignment[]
  /** Its own model first. */
  compatibility: LayoutCompatibility[]
}

/** A layout assigned to a profile, in the profile's order. */
export interface ProfileLayoutEntry {
  layout: SharedLayoutSummary
  position: number
  /** The default (active) layout of the profile for `layout.model`. */
  isDefault: boolean
  /** Keys that cannot run in this profile (a workflow or project of another profile), in words. */
  unavailable: string[]
}

/*
 * Interactive device preview (docs/editor-navigation-and-simulation.md):
 * what a key does to the editor's view, declared as data, and simulated
 * presses that the agent runs through its own pipeline. Added as one block;
 * `ActionType` and `ControlFace` gain their optional fields by interface
 * merging.
 */

/** The navigation operations an action type may declare (an allowlist). */
export type NavigationOperation =
  "folder.open" | "folder.back" | "page.next" | "page.previous" | "layout.switch" | "layout.back"

/** An action type's declared editor navigation: data only, never run by the editor. */
export interface EditorNavigation {
  operation: NavigationOperation
  /** `folder.open`: the parameter holding a page id; `layout.switch`: a layout id. */
  targetParameter?: string
  /** `layout.switch` only: the parameter holding the page of that layout. */
  pageParameter?: string
}

/** What pressing a control does to the editor's view, resolved for a preview face. */
export interface ControlNavigation {
  operation: NavigationOperation
  /** `folder.open` (and `layout.switch` with a page): the page. */
  page?: string
  /** `layout.switch`: the layout. */
  layout?: string
  /** The automatic Back key of a folder page without one; not a binding of the layout. */
  automatic?: boolean
  /** The folder's protected system Back on its reserved key (always with `automatic`). */
  system?: boolean
}

export interface ActionType {
  /** Omitted for actions that do not navigate. */
  editorNavigation?: EditorNavigation
  /** A plugin's title suggestions (plugin API 1.8); omitted for built-in types. */
  title?: ActionTitle
}

export interface ControlFace {
  /** Omitted for controls that do not navigate. */
  navigation?: ControlNavigation
}

export type PressKind = "single" | "double" | "long"

export type SimulatedTrigger = "press" | "release" | "click" | "doubleClick" | "longPress" | "other"

/** The agent's refusals, and the app's own `agentNotRunning` and `unsupported` (agent before protocol 14). */
export type SimulationRefusal =
  | "locked"
  | "noActiveProfile"
  | "deviceNotConnected"
  | "wrongProfile"
  | "wrongLayout"
  | "wrongPage"
  | "unknownControl"
  | "incompatibleControl"
  | "failed"
  | "other"
  | "agentNotRunning"
  | "unsupported"

/** What `simulate_press` did. */
export type SimulatePressResult =
  | { status: "ran"; dispatched: SimulatedTrigger[] }
  | { status: "confirmationRequired"; actionNames: string[]; reason: string }
  | { status: "refused"; code: SimulationRefusal; message: string }

// --- Scripts (docs/data-model.md, "Scripts") --------------------------------

/** A script's own settings (deckpilot_core::script::ScriptSettings). */
export interface ScriptSettings {
  timeoutMs: number
  stopOnError: boolean
  memoryMiB: number
  description: string
}

/** One script of a profile (deckpilot_core::script::Script). */
export interface Script {
  id: string
  name: string
  source: string
  settings: ScriptSettings
  revision: number
}

export type ScriptTrustState = "trusted" | "needsReview"

/** A script on the Scripts page (deckpilot_storage::scripts::StoredScript). */
export interface StoredScript {
  script: Script
  trust: ScriptTrustState
  /** Its grants (dormant while it is not trusted); `null`: none. */
  grants: ScriptGrants | null
  createdAt: number
  updatedAt: number
}

export type ScriptFsAccess = "read" | "write" | "delete"
export type ScriptFsRoot = { repository: string } | { directory: { path: string; label: string } }

export interface ScriptFsScope {
  root: ScriptFsRoot
  access: ScriptFsAccess
  rootDestructive?: boolean
}

export interface ScriptProcessGrant {
  command: string
  cwd?: "repositories" | "fsScopes" | "any"
  env?: "none" | "allowed"
  unrestrictedArgs?: boolean
}

/** A script's machine-local grants (deckpilot_core::script_grants::ScriptGrants). */
export interface ScriptGrants {
  projectsRead?: boolean
  repositoriesPaths?: boolean
  fs?: ScriptFsScope[]
  process?: ScriptProcessGrant[]
  shell?: { shells: string[] } | null
  destructive?: "ask" | "allow"
  limits?: { timeoutMs?: number; memoryMiB?: number; maxOutputKiB?: number }
}

/** What a command a grant names is (deckpilot_core::script_grants::CommandClass). */
export type ScriptCommandClass =
  "containerRuntime" | "elevation" | "shell" | "runsAnyProgram" | "plain"

/** What the review shows before "Trust this script". */
export interface ScriptReview {
  script: Script
  trust: ScriptTrustState
  sourceSha256: string
  grants: ScriptGrants
  /** What each granted command is (a launcher runs any program). */
  commandClasses: Record<string, ScriptCommandClass>
}

/** An action that runs a script, with its uses (deckpilot_storage::scripts::ScriptUsage). */
export interface ScriptUsage {
  action: string
  actionName: string
  references: ActionReference[]
}

/** A terminal's size in character cells (protocol 23). */
export interface TerminalSize {
  cols: number
  rows: number
}

/** What a terminal session runs (`deckpilot_ipc::terminal::TerminalStart`). */
export interface TerminalStart {
  /** An absolute path or a program name on the agent's PATH; never a command line. */
  program: string
  args: string[]
  cwd?: string
  env?: Record<string, string>
  size: TerminalSize
  title?: string
}

/** How a terminal session ended. */
export interface TerminalExit {
  code?: number
  /** The signal that ended it (Unix). */
  signal?: string
  /** The user stopped it, or the agent stopped. */
  terminated: boolean
  endedAt: number
}

/** One terminal session the agent keeps (protocol 23, docs/terminal.md). */
export interface TerminalSession {
  id: number
  title: string
  program: string
  args: string[]
  cwd: string
  /** `app`: started here; `action`: by a key (`terminal.run`); `other`: unknown. */
  origin: "app" | "action" | "other"
  startedAt: number
  size: TerminalSize
  /** Absent while it runs. */
  exit?: TerminalExit
}

/** The answer to attaching: the output from `start` follows as events. */
export interface TerminalAttached {
  session: TerminalSession
  start: number
  end: number
}

/** What the agent sends about an attached session (`agent-terminal`). */
export type TerminalMessage =
  | {
      type: "output"
      session: number
      offset: number
      /** Base64 of the output bytes, escape sequences that reach outside the terminal removed. */
      data: string
      /** Whether the terminal echoed typing when this was read; absent on Windows. */
      echo?: boolean
    }
  | { type: "exited"; session: number; exit: TerminalExit }

/** Which file a program is and whether terminal sessions may run it. */
export interface TerminalProgram {
  /** Absolute, links followed. */
  path: string
  /** Listed in the `terminal` module's allowed executables. */
  allowed: boolean
  /** Why it never runs (privilege escalation, container runtimes); it cannot be allowed. */
  denied?: string
}

// Key effects (IPC protocol 28, docs/key-effects.md).

/** How a pulse moves between its opacities. */
export type EffectEasing = "sine" | "triangle"

/** What a flash leaves when its flashes are over. */
export type FlashRestore = { mode: "restore" } | { mode: "hold"; ms: number }

/**
 * One key effect (deckpilot_core::key_effects::EffectSpec): lengths in
 * units of a 72 px key, times in milliseconds, colours `#rrggbb`.
 */
export type EffectSpec =
  | {
      type: "pulse"
      color: string
      minOpacity: number
      maxOpacity: number
      cycleMs: number
      thickness: number
      radius: number
      easing?: EffectEasing
      timeoutMs?: number
    }
  | {
      type: "flash"
      color: string
      count: number
      onMs: number
      offMs: number
      thickness: number
      radius: number
      restore?: FlashRestore
    }
  | { type: "solid"; color: string; thickness: number; radius: number; durationMs?: number }

export type EffectKind = EffectSpec["type"]

/** The states a profile has an effect for. */
export type EffectState = "running" | "succeeded" | "failed" | "cancelled"

/** A key effect profile: `builtin:<name>` or the user's (a UUID). */
export interface EffectProfile {
  id: string
  name: string
  running?: EffectSpec
  succeeded?: EffectSpec
  failed?: EffectSpec
  cancelled?: EffectSpec
}

/** Where a profile is used. */
export interface EffectProfileUse {
  kind: "action" | "layout" | "workflow"
  name: string
  /** The DeckPilot profile of a workflow. */
  profile?: string
}

/** A profile as listed (deckpilot_core::key_effects::EffectProfileEntry). */
export interface EffectProfileEntry {
  profile: EffectProfile
  builtin: boolean
  /** 0 for a built-in profile. */
  revision: number
  updatedAt?: number
  useCount: number
  uses?: EffectProfileUse[]
}

/** A profile as the page saves it: without an id for a new one. */
export type EffectProfileInput = Omit<EffectProfile, "id"> & { id?: string }

/** The bounds of every effect parameter, the engine's own (`[min, max]`). */
export interface EffectLimits {
  opacity: [number, number]
  minMaxOpacity: number
  cycleMs: [number, number]
  thickness: [number, number]
  flashThickness: [number, number]
  radius: [number, number]
  pulseTimeoutMs: [number, number]
  flashCount: [number, number]
  flashPhaseMs: [number, number]
  flashTotalMs: number
  holdMs: [number, number]
  solidDurationMs: [number, number]
  nameChars: number
}

/** The frames of an effect as the device shows them (`preview_key_effect`). */
export interface KeyEffectPreview {
  frames: { image: string; durationMs: number }[]
  /** The frames repeat (a pulse's cycle) until the effect ends. */
  looping: boolean
  /** When the effect ends by itself; `null`: when it is stopped. */
  durationMs: number | null
  /** The one frame shown when motion is reduced. */
  still: string
}

/** The effect drawn on one key of a watched page now. */
export interface KeyEffectEntry {
  control: ControlId
  instance: string
  layer: "status" | "activity" | "completion"
  spec: EffectSpec
  elapsedMs: number
  endsMs?: number
}

/** The backend's `key-effects` event (commands/key_effects.rs). */
export type KeyEffectsEvent = { watch: number } & (
  | { kind: "effects"; effects: KeyEffectEntry[] }
  | { kind: "disconnected" }
  | { kind: "unsupported" }
)
