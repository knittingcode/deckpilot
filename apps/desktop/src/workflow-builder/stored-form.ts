/**
 * A workflow's parts as the agent stores them and gives them back: serde
 * leaves a field out where `skip_serializing_if` says (an empty map, list
 * or text, `false`, an unset option, a default) and writes a
 * `#[serde(default)]` field it was not given. The editor builds the same
 * documents in another shape (`values: {}` on a new Set variable node,
 * `inputs: {}` once a Sub-workflow input changes source, …), so the
 * unsaved-changes check compares both in this form.
 *
 * Mirrors, field by field, `crates/deckpilot-core/src/graph/` (`mod.rs`,
 * `interactive.rs`, `decision.rs`, `command.rs`, `url.rs`, `states.rs`),
 * `trigger.rs` and `workflow.rs`. Values the user gives (a node's
 * overrides, a mapping's template) are kept as they are. An edge's
 * `port` (`default_port`) is always written by the editor too.
 */
import type {
  AnswerSpec,
  ChecklistItem,
  ChoiceFormat,
  DynamicSource,
  ErrorPolicy,
  GraphMapping,
  GraphNode,
  StateMachine,
  WorkflowGraph,
  WorkflowInput,
  WorkflowOutput,
  WorkflowTrigger,
  WorkflowVariable,
} from "@/lib/types"

type Skip = (value: unknown) => boolean

/** `Option::is_none` (JSON `null` reads as `None`). */
const none: Skip = (value) => value === undefined || value === null
/** `String::is_empty`. */
const emptyText: Skip = (value) => value === undefined || value === ""
/** `Vec::is_empty`. */
const emptyList: Skip = (value) => value === undefined || (Array.isArray(value) && !value.length)
/** `BTreeMap::is_empty`, `ActionParameters::is_empty`. */
const emptyMap: Skip = (value) =>
  value === undefined ||
  (typeof value === "object" &&
    value !== null &&
    !Array.isArray(value) &&
    Object.keys(value).length === 0)
/** `std::ops::Not::not`: `false`, the default. */
const isFalse: Skip = (value) => value === undefined || value === false
/** `Clone::clone` on a `default_true` flag: `true`, the default. */
const isTrue: Skip = (value) => value === undefined || value === true

/** `value` without the fields serde skips. */
function without<T extends object>(value: T, skips: Partial<Record<keyof T, Skip>>): T {
  const rules = skips as Record<string, Skip | undefined>
  return Object.fromEntries(
    Object.entries(value).filter(([key, field]) => !rules[key]?.(field)),
  ) as T
}

function mapValues<T>(values: Record<string, T>, each: (value: T) => T): Record<string, T> {
  return Object.fromEntries(Object.entries(values).map(([key, value]) => [key, each(value)]))
}

/** `Mapping`: `default` of an output or variable mapping when set. */
export function storedMapping(mapping: GraphMapping): GraphMapping {
  return mapping.type === "template" ? mapping : without(mapping, { default: none })
}

const storedMappings = (mappings: Record<string, GraphMapping> | undefined) =>
  mappings && mapValues(mappings, storedMapping)

/** `ErrorPolicy`: `onError` and `retry` default, `timeoutMs` when set. */
function storedPolicy(policy: Partial<ErrorPolicy> | undefined): ErrorPolicy {
  return without(
    {
      ...policy,
      onError: policy?.onError ?? "stop",
      retry: policy?.retry ?? { attempts: 0, backoffMs: 0 },
    },
    { timeoutMs: none },
  )
}

/** `ChoiceFormat`: `items` and `skipLines` are written with their defaults. */
function storedFormat(format: ChoiceFormat): ChoiceFormat {
  return format.type === "json"
    ? { ...format, items: format.items ?? "" }
    : { ...format, skipLines: format.skipLines ?? 0 }
}

/** `DynamicSource` (`ChoiceMap`'s optional parts). */
function storedSource<T extends DynamicSource>(source: T): T {
  return {
    ...source,
    format: storedFormat(source.format),
    map: without(source.map, { description: none, group: none, metadata: emptyMap }),
  }
}

/** `AnswerSpec`. */
function storedAnswer(answer: AnswerSpec): AnswerSpec {
  switch (answer.type) {
    case "choice":
      return without(answer, {
        options: emptyList,
        fromProjects: isFalse,
        multiple: isFalse,
        min: none,
        max: none,
        branch: isFalse,
      })
    case "text":
      return without(
        { ...answer, minLength: answer.minLength ?? 0 },
        { maxLength: none, multiline: isFalse, sensitive: isFalse, pattern: none },
      )
    case "number":
      return without(answer, { min: none, max: none, step: none })
    case "dateTime":
      return without(answer, { min: none, max: none })
    default:
      return answer
  }
}

const storedItem = (item: ChecklistItem) => without(item, { optional: isFalse, condition: none })

/** `Node` and its `NodeKind`. */
export function storedNode(node: GraphNode): GraphNode {
  const base = without(node, { label: emptyText })
  switch (base.type) {
    case "action":
      return without(
        { ...base, mappings: storedMappings(base.mappings), policy: storedPolicy(base.policy) },
        { overrides: emptyMap, mappings: emptyMap, confirm: none },
      )
    case "call":
      return without(
        { ...base, inputs: storedMappings(base.inputs), policy: storedPolicy(base.policy) },
        { inputs: emptyMap },
      )
    case "setVariable":
    case "output":
      return without({ ...base, values: storedMappings(base.values) }, { values: emptyMap })
    case "wait":
      return without(base, { minutes: none })
    case "stop":
      return without(base, {
        outcome: (value) => value === undefined || value === "succeeded",
        message: emptyText,
      })
    case "question":
      return without(
        {
          ...base,
          answer: storedAnswer(base.answer),
          default: base.default && storedMapping(base.default),
        },
        { description: emptyText, required: isTrue, default: none, visibleWhen: none },
      )
    case "checklist":
      return without(
        {
          ...base,
          items: base.items.map(storedItem),
          completion: base.completion ?? { type: "allRequired" },
          autoContinue: base.autoContinue ?? true,
          itemsFrom: base.itemsFrom && storedSource(base.itemsFrom),
        },
        { title: emptyText, itemsFrom: none, deadlineMinutes: none },
      )
    case "dynamicChoice":
      return without(storedSource(base), {
        description: emptyText,
        multiple: isFalse,
        min: none,
        max: none,
        showsSensitiveSource: isFalse,
      })
    case "command":
    case "terminal":
      return without(
        {
          ...base,
          command: storedMapping(base.command),
          workingDirectory: base.workingDirectory && storedMapping(base.workingDirectory),
          policy: storedPolicy(base.policy),
        },
        {
          workingDirectory: none,
          timeoutSeconds: none,
          maxOutputKib: none,
          acceptExitCodes: emptyList,
          confirm: none,
        } as Partial<Record<keyof typeof base, Skip>>,
      )
    case "buildUrl":
      return without(
        {
          ...base,
          base: storedMapping(base.base),
          path: base.path?.map(storedMapping),
          query: base.query?.map((part) => ({ ...part, value: storedMapping(part.value) })),
          fragment: base.fragment && storedMapping(base.fragment),
        },
        { path: emptyList, query: emptyList, fragment: none, allowHttp: isFalse },
      )
    case "waitEvent":
      return without(base, { match: emptyMap, timeoutMinutes: none })
    default:
      return base
  }
}

/** `WorkflowGraph` as the agent stores it. */
export function storedGraph(graph: WorkflowGraph): WorkflowGraph {
  return { ...graph, nodes: graph.nodes.map(storedNode) }
}

/** `WorkflowInput`. */
export const storedInput = (input: WorkflowInput) =>
  without(input, { label: emptyText, required: isFalse, default: none, sensitive: isFalse })

/** `WorkflowOutput`. */
export const storedOutput = (output: WorkflowOutput) =>
  without(output, { label: emptyText, sensitive: isFalse })

/** `WorkflowVariable`. */
export const storedVariable = (variable: WorkflowVariable) =>
  without(variable, { label: emptyText, initial: none, sensitive: isFalse })

/** `WorkflowTrigger` and its `TriggerKind`. */
export function storedTrigger(trigger: WorkflowTrigger): WorkflowTrigger {
  const kept = without(trigger, { inputs: emptyMap })
  return kept.type === "event" ? without(kept, { dedupeMinutes: none }) : kept
}

/** `StateMachine`. */
export function storedStates(states: StateMachine): StateMachine {
  return without(
    {
      ...states,
      states: states.states.map((state) => without(state, { terminal: isFalse })),
      transitions: states.transitions?.map((transition) =>
        without(transition, { when: none, reopen: isFalse }),
      ),
    },
    { transitions: emptyList, onEnter: emptyMap, onExit: emptyMap },
  )
}
