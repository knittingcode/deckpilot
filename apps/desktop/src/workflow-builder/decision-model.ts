// Previews of the decision nodes in the inspector (docs/workflow-graphs.md,
// "Decision nodes"): the options a Dynamic Choice would offer for a sample
// of its source, and the URL a Build URL node would make for sample values.
// They mirror deckpilot-core (`graph/decision.rs` `read_options`,
// `graph/url.rs` `build`), which decides when the workflow runs; nothing
// here runs a command or opens a URL.

import { type TranslationKey, i18n } from "@/i18n"
import type {
  ActionInstance,
  ParameterKind,
  WorkflowGraph,
  ChoiceDelimiter,
  ChoiceFormat,
  ChoiceMap,
  CompareOp,
  DynamicSource,
  GraphMapping,
  GraphPredicate,
  BusinessState,
  StateMachine,
  WorkflowRevision,
} from "@/lib/types"

import { translatedLabels } from "./variable-reference"

export const MAX_SOURCE_BYTES = 256 * 1024
export const MAX_DYNAMIC_OPTIONS = 200
const MAX_VALUE_CHARS = 256
const MAX_LABEL_CHARS = 500
const MAX_DESCRIPTION_CHARS = 2000
const MAX_METADATA_CHARS = 500
export const MAX_METADATA = 8
export const MAX_COLUMNS = 16
const MAX_LINES = 10_000
export const MAX_URL_CHARS = 4096
export const MAX_URL_PARTS = 16

/** One option as the run would offer it (`DynamicOption`). */
export interface PreviewOption {
  value: string
  label: string
  description: string
  group: string
  metadata: Record<string, string>
}

/** The stable codes of a Dynamic Choice that cannot offer its options (`ChoiceError::code`). */
export type ChoiceErrorCode =
  | "choice-source-too-large"
  | "choice-invalid-json"
  | "choice-not-array"
  | "choice-missing-field"
  | "choice-duplicate-value"
  | "choice-too-many"
  | "choice-invalid-value"
  | "choice-empty"

export type ChoicePreview =
  { options: PreviewOption[] } | { error: ChoiceErrorCode; index?: number; field?: string }

/** Whether `pointer` is an RFC 6901 JSON pointer (`""` is the whole document). */
export function validPointer(pointer: string): boolean {
  if (pointer === "") return true
  if (!pointer.startsWith("/") || /\p{Cc}/u.test(pointer)) return false
  return !/~(?![01])/.test(pointer)
}

/** The value at `pointer` in `document` (RFC 6901), or `undefined`. */
export function atPointer(document: unknown, pointer: string): unknown {
  if (pointer === "") return document
  let current: unknown = document
  for (const raw of pointer.slice(1).split("/")) {
    const token = raw.replace(/~1/g, "/").replace(/~0/g, "~")
    if (Array.isArray(current)) {
      if (!/^(0|[1-9][0-9]*)$/.test(token)) return undefined
      current = current[Number(token)]
    } else if (current !== null && typeof current === "object") {
      if (!Object.prototype.hasOwnProperty.call(current, token)) return undefined
      current = (current as Record<string, unknown>)[token]
    } else {
      return undefined
    }
  }
  return current
}

/** `line` split into at most `count` columns; the last takes the rest (`split`). */
export function splitLine(line: string, delimiter: ChoiceDelimiter, count: number): string[] {
  const columns = Math.max(1, count)
  if (delimiter === "whitespace") {
    const result: string[] = []
    let rest = line.trim()
    while (result.length + 1 < columns) {
      const end = rest.search(/[ \t]/)
      if (end < 0) break
      result.push(rest.slice(0, end))
      rest = rest.slice(end).trimStart()
    }
    if (rest !== "") result.push(rest)
    return result
  }
  const separator = delimiter === "tab" ? "\t" : delimiter === "pipe" ? "|" : ","
  const parts = line.split(separator)
  const head = parts.slice(0, columns - 1)
  const tail = parts.slice(columns - 1).join(separator)
  return [...head, ...(parts.length >= columns ? [tail] : [])].map((p) => p.trim())
}

/** A text as an option shows it: control characters as spaces, trimmed, cut (`plain`). */
function plain(text: string, max: number): string {
  return Array.from(text.replace(/\p{Cc}/gu, " ").trim())
    .slice(0, max)
    .join("")
}

type Item = { json: unknown } | { columns: string[] }

function field(item: Item, pointer: string, columns: string[]): string | undefined {
  if ("json" in item) {
    const value = atPointer(item.json, pointer)
    if (typeof value === "string") return value
    if (typeof value === "number" || typeof value === "boolean") return String(value)
    return undefined
  }
  const index = pointer.startsWith("/") ? columns.indexOf(pointer.slice(1)) : -1
  return index >= 0 ? item.columns[index] : undefined
}

/**
 * The options `source` would offer for `text` (`read_options`), or why none.
 * A preview of a pasted sample only; the run decides. Known differences
 * from the engine, all in edge cases: JSON numbers are shown as JavaScript
 * formats them (`1.0` as `1`, integers past 2^53 rounded), `JSON.parse`
 * accepts lone surrogates that serde_json refuses, and `trim` also strips
 * U+FEFF.
 */
export function previewOptions(
  source: Pick<DynamicSource, "format" | "map">,
  text: string,
): ChoicePreview {
  if (new TextEncoder().encode(text).length > MAX_SOURCE_BYTES) {
    return { error: "choice-source-too-large" }
  }
  const format: ChoiceFormat = source.format
  let items: Item[]
  if (format.type === "json") {
    let document: unknown
    try {
      document = JSON.parse(text)
    } catch {
      return { error: "choice-invalid-json" }
    }
    const array = atPointer(document, format.items ?? "")
    if (!Array.isArray(array)) return { error: "choice-not-array" }
    if (array.length > MAX_DYNAMIC_OPTIONS) return { error: "choice-too-many" }
    items = array.map((json: unknown) => ({ json }))
  } else {
    items = []
    const lines = text
      .split(/\r?\n/)
      .slice(0, MAX_LINES)
      .slice(format.skipLines ?? 0)
    for (const line of lines) {
      if (line.trim() === "") continue
      if (items.length === MAX_DYNAMIC_OPTIONS) return { error: "choice-too-many" }
      items.push({ columns: splitLine(line, format.delimiter, format.columns.length) })
    }
  }
  if (items.length === 0) return { error: "choice-empty" }
  const columns = format.type === "lines" ? format.columns : []
  const map: ChoiceMap = source.map
  const seen = new Set<string>()
  const options: PreviewOption[] = []
  for (const [index, item] of items.entries()) {
    const value = field(item, map.value, columns)
    if (!value) return { error: "choice-missing-field", index, field: "value" }
    if (
      Array.from(value).length > MAX_VALUE_CHARS ||
      /\p{Cc}/u.test(value) ||
      value.trim() !== value
    ) {
      return { error: "choice-invalid-value", index }
    }
    if (seen.has(value)) return { error: "choice-duplicate-value", index }
    seen.add(value)
    const label = field(item, map.label, columns)
    if (!label) return { error: "choice-missing-field", index, field: "label" }
    const optional = (pointer: string | undefined, max: number) => {
      const found = pointer ? field(item, pointer, columns) : undefined
      return found === undefined ? "" : plain(found, max)
    }
    const metadata: Record<string, string> = {}
    for (const [key, pointer] of Object.entries(map.metadata ?? {})) {
      const found = field(item, pointer, columns)
      if (found !== undefined) metadata[key] = plain(found, MAX_METADATA_CHARS)
    }
    options.push({
      value,
      label: plain(label, MAX_LABEL_CHARS),
      description: optional(map.description, MAX_DESCRIPTION_CHARS),
      group: optional(map.group, MAX_LABEL_CHARS),
      metadata,
    })
  }
  return { options }
}

/** Problems of the configuration itself (`configuration_problems`), as codes for the inspector. */
export function sourceProblems(source: Pick<DynamicSource, "format" | "map">): string[] {
  const { format, map } = source
  const pointers: [string, string][] = [
    ["value", map.value],
    ["label", map.label],
    ...(map.description !== undefined
      ? [["description", map.description] as [string, string]]
      : []),
    ...(map.group !== undefined ? [["group", map.group] as [string, string]] : []),
    ...Object.values(map.metadata ?? {}).map((p) => ["metadata", p] as [string, string]),
  ]
  const problems: string[] = []
  if (Object.keys(map.metadata ?? {}).length > MAX_METADATA) problems.push("metadata")
  if (format.type === "json") {
    if (!validPointer(format.items ?? "")) problems.push("items")
    for (const [what, pointer] of pointers) {
      if (!validPointer(pointer) || (pointer === "" && what !== "metadata")) problems.push(what)
    }
  } else {
    if (format.columns.length === 0 || format.columns.length > MAX_COLUMNS) problems.push("columns")
    const valid = (c: string) => /^[A-Za-z0-9_]{1,64}$/.test(c)
    if (format.columns.some((c, i) => !valid(c) || format.columns.indexOf(c) !== i)) {
      problems.push("columns")
    }
    for (const [what, pointer] of pointers) {
      if (!pointer.startsWith("/") || !format.columns.includes(pointer.slice(1))) {
        problems.push(what)
      }
    }
  }
  return [...new Set(problems)]
}

// --- Build URL ------------------------------------------------------------

/** The stable codes of a URL that is not built (`UrlError::code`). */
export type UrlErrorCode =
  | "url-base-invalid"
  | "url-scheme-not-allowed"
  | "url-origin-changed"
  | "url-too-long"
  | "url-segment-invalid"

/** One path segment, percent-encoded as the core does (`encode_segment`). */
export function encodeSegment(segment: string): string {
  let encoded = ""
  for (const byte of new TextEncoder().encode(segment)) {
    const c = String.fromCharCode(byte)
    if (/[A-Za-z0-9\-_~!$&'()*+,;=:@.]/.test(c) && byte < 0x80) encoded += c
    else encoded += `%${byte.toString(16).toUpperCase().padStart(2, "0")}`
  }
  return encoded
}

/** Like `form_urlencoded` (`query_pairs_mut`): spaces as `+`. */
function formEncode(text: string): string {
  let encoded = ""
  for (const byte of new TextEncoder().encode(text)) {
    const c = String.fromCharCode(byte)
    if (byte === 0x20) encoded += "+"
    else if (/[A-Za-z0-9*\-._]/.test(c) && byte < 0x80) encoded += c
    else encoded += `%${byte.toString(16).toUpperCase().padStart(2, "0")}`
  }
  return encoded
}

/**
 * The fragment as the core writes it (`Url::set_fragment`, url 2.5): tabs
 * and line breaks dropped, then UTF-8 bytes percent-encoded when they are
 * controls (0x00–0x1F, 0x7F), not ASCII, or one of space `"` `<` `>` and
 * backtick; everything else (`#`, `%`, `[`…) is kept. A lone surrogate,
 * which a Rust string cannot hold, becomes U+FFFD as in UTF-8 encoding.
 */
export function encodeFragment(fragment: string): string {
  let out = ""
  for (const byte of new TextEncoder().encode(fragment.replace(/[\t\n\r]/g, ""))) {
    const keep =
      byte > 0x20 && byte < 0x7f && byte !== 0x22 && byte !== 0x3c && byte !== 0x3e && byte !== 0x60
    out += keep ? String.fromCharCode(byte) : `%${byte.toString(16).toUpperCase().padStart(2, "0")}`
  }
  return out
}

/** The URL `build` would make from resolved parts, or why none (`graph/url.rs`). */
export function previewUrl(
  base: string,
  allowHttp: boolean,
  segments: string[],
  query: [string, string][],
  fragment: string | undefined,
): { url: string } | { error: UrlErrorCode } {
  let parsed: URL
  try {
    parsed = new URL(base.trim())
  } catch {
    return { error: "url-base-invalid" }
  }
  const scheme = parsed.protocol.slice(0, -1)
  if (scheme !== "https" && !(scheme === "http" && allowHttp)) {
    return { error: "url-scheme-not-allowed" }
  }
  if (!parsed.hostname) return { error: "url-base-invalid" }
  if (parsed.username || parsed.password) return { error: "url-base-invalid" }
  const origin = parsed.origin
  let path = parsed.pathname
  if (segments.length > 0) {
    path = path.replace(/\/+$/, "")
    for (const segment of segments) {
      if (segment === "." || segment === "..") return { error: "url-segment-invalid" }
      path += `/${encodeSegment(segment)}`
    }
  }
  let search = parsed.search
  if (query.length > 0) {
    const pairs = query.map(([n, v]) => `${formEncode(n)}=${formEncode(v)}`).join("&")
    search = search ? `${search}&${pairs}` : `?${pairs}`
  }
  const hash = fragment !== undefined ? `#${encodeFragment(fragment)}` : parsed.hash
  const url = `${origin}${path}${search}${hash}`
  let check: URL
  try {
    check = new URL(url)
  } catch {
    return { error: "url-origin-changed" }
  }
  if (check.origin !== origin) return { error: "url-origin-changed" }
  if (Array.from(url).length > MAX_URL_CHARS) return { error: "url-too-long" }
  return { url }
}

/** Whether a query parameter name is acceptable (`valid_query_name`). */
export function validQueryName(name: string): boolean {
  return name.length > 0 && name.length <= 64 && /^[!-~]+$/.test(name) && !/[&=#]/.test(name)
}

// --- Shared by the inspectors --------------------------------------------

export const MAX_COMMAND_SECONDS = 600
export const DEFAULT_COMMAND_SECONDS = 60
export const MAX_OUTPUT_KIB = 256
export const DEFAULT_OUTPUT_KIB = 64

/** A mapping as an editable template: an output is its `{{ steps.… }}` reference. */
export function mappingText(mapping: GraphMapping | undefined): string {
  if (!mapping) return ""
  switch (mapping.type) {
    case "template":
      return mapping.template
    case "output":
      return `{{ steps.${mapping.reference.node}.output.${mapping.reference.output} }}`
    case "variable":
      return `{{ ${mapping.reference} }}`
  }
}

export const MAX_STATES = 16
export const MAX_TRANSITIONS = 64

/** A first set of states: open → in progress → done. */
export function defaultStates(
  t: (
    key:
      | "workflows:states.defaults.open"
      | "workflows:states.defaults.inProgress"
      | "workflows:states.defaults.done",
  ) => string,
): StateMachine {
  return {
    initial: "open",
    states: [
      { key: "open", label: t("workflows:states.defaults.open") },
      { key: "in_progress", label: t("workflows:states.defaults.inProgress") },
      { key: "done", label: t("workflows:states.defaults.done"), terminal: true },
    ],
    transitions: [
      { from: "open", to: "in_progress" },
      { from: "in_progress", to: "done" },
    ],
  }
}

/** Keys used by more than one state. */
export function duplicateStateKeys(states: BusinessState[]): string[] {
  const keys = states.map((s) => s.key)
  return [...new Set(keys.filter((k, i) => keys.indexOf(k) !== i))]
}

/** Runs still paused on revisions older than the head. */
export function runsOnOlderRevisions(revisions: WorkflowRevision[]): number {
  return revisions
    .filter((r) => r.state === "published" && !r.head)
    .reduce((sum, r) => sum + (r.pausedRuns ?? 0), 0)
}

/** The published revision new runs start on. */
export function headRevision(revisions: WorkflowRevision[]): WorkflowRevision | undefined {
  return revisions.find((r) => r.head) ?? revisions.find((r) => r.state === "published")
}

/** The comparisons, with their words (`CompareOp`). */
export const OP_LABEL: Record<CompareOp, TranslationKey> = {
  eq: "workflows:condition.op.eq",
  ne: "workflows:condition.op.ne",
  lt: "workflows:condition.op.lt",
  le: "workflows:condition.op.le",
  gt: "workflows:condition.op.gt",
  ge: "workflows:condition.op.ge",
  contains: "workflows:condition.op.contains",
  startsWith: "workflows:condition.op.startsWith",
  in: "workflows:condition.op.in",
}

/** Most nesting of all/any/not, and most leaves (`MAX_PREDICATE_DEPTH`, `MAX_PREDICATE_LEAVES`). */
export const MAX_PREDICATE_DEPTH = 4
export const MAX_PREDICATE_LEAVES = 16

/** Depth and leaves of a predicate (`Predicate::shape`). */
export function predicateShape(predicate: GraphPredicate): { depth: number; leaves: number } {
  switch (predicate.type) {
    case "all":
    case "any":
      return predicate.of.reduce(
        (acc, p) => {
          const inner = predicateShape(p)
          return { depth: Math.max(acc.depth, inner.depth + 1), leaves: acc.leaves + inner.leaves }
        },
        { depth: 1, leaves: 0 },
      )
    case "not": {
      const inner = predicateShape(predicate.of)
      return { depth: inner.depth + 1, leaves: inner.leaves }
    }
    default:
      return { depth: 1, leaves: 1 }
  }
}

const CHOICE_ERROR: Record<string, TranslationKey> = {
  "choice-source-too-large": "workflows:decision.preview.error.tooLarge",
  "choice-invalid-json": "workflows:decision.preview.error.invalidJson",
  "choice-not-array": "workflows:decision.preview.error.notArray",
  "choice-missing-field": "workflows:decision.preview.error.missingField",
  "choice-duplicate-value": "workflows:decision.preview.error.duplicate",
  "choice-too-many": "workflows:decision.preview.error.tooMany",
  "choice-invalid-value": "workflows:decision.preview.error.invalidValue",
  "choice-empty": "workflows:decision.preview.error.empty",
}

/** Why the preview has no options, in words (the run takes `error` or `empty`). */
export function choiceErrorText(preview: Extract<ChoicePreview, { error: string }>): string {
  return i18n.t(CHOICE_ERROR[preview.error] ?? "workflows:decision.preview.error.invalidJson", {
    item: (preview.index ?? 0) + 1,
    field: preview.field ?? "",
    max: MAX_DYNAMIC_OPTIONS,
  })
}

/**
 * The events a Wait for Event can wait for: the event sources this build
 * reports (`EVENT_SOURCES` in crates/deckpilot-core/src/trigger.rs, the
 * same list the trigger editor offers since #549). Only these are offered;
 * one the workflow names that is not here is shown as not reported.
 */
export const WAIT_EVENT_SOURCE_LABEL = translatedLabels<"calls.meetingEnded">({
  "calls.meetingEnded": "workflows:decision.event.sourceName.meetingEnded",
})

export const WAIT_EVENT_SOURCES: string[] = Object.keys(WAIT_EVENT_SOURCE_LABEL)

/**
 * What the references in a text field must fill: text, so a secret (which
 * never becomes text) is not offered by the picker there.
 */
export const TEXT_FIELD: ParameterKind = { type: "text", multiline: false }

/**
 * Whether `reference` names an output that is sensitive as private data a
 * program or service returned, not a secret: what a Choice may show when
 * it says so. Mirrors the core's `private_data_output` and the outputs
 * declared with `OutputSpec::private_data` (crates/deckpilot-core/src/graph):
 * a Run Command's `stdout`/`stderr`, `http.request`'s `body` and `value`,
 * and `system.run-command`'s `stdout`/`stderr`. The agent does not send an
 * output's kind of sensitivity, so the three are listed here; everything
 * else sensitive (answers, variables, inputs, called workflows' and
 * plugins' outputs) is a secret.
 */
export function privateDataOutput(
  graph: WorkflowGraph,
  actions: ActionInstance[],
  reference: { node: string; output: string },
): boolean {
  const node = graph.nodes.find((n) => n.id === reference.node)
  if (!node) return false
  if (node.type === "command") return COMMAND_PRIVATE.includes(reference.output)
  if (node.type !== "action") return false
  const type = actions.find((a) => a.id === node.action)?.actionType
  return type !== undefined && (ACTION_PRIVATE[type] ?? []).includes(reference.output)
}

const COMMAND_PRIVATE = ["stdout", "stderr"]

/** Built-in actions' private-data outputs (`OutputSpec::private_data`). */
const ACTION_PRIVATE: Record<string, string[] | undefined> = {
  "http.request": ["body", "value"],
  "system.run-command": ["stdout", "stderr"],
}
