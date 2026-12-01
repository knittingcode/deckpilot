// Project variables as the Projects page edits them (docs/variables.md,
// "Project variables"): database-wide definitions, and each project's own
// values, where a value present is the override and an empty text is a
// value. The checks mirror deckpilot-core's
// (`variables::project_variables`), which decide on save; here they only
// say what to fix, inline.

import { useAsync } from "@/hooks/use-async"
import { type TranslationKey, useTranslation } from "@/i18n"
import { api } from "@/lib/api"
import { formatArgv } from "@/lib/variables"
import type {
  CredentialInfo,
  ProjectVariableDefinition,
  ProjectVariableIssue,
  ProjectVariableType,
  ProjectVariableValidation,
  VariableValue,
} from "@/lib/types"

export const MAX_PROJECT_VARIABLES = 64
const MAX_LABEL = 64
const MAX_DESCRIPTION = 512
const MAX_STRING_BYTES = 4096
const MAX_ARGV_ITEMS = 64
const MAX_ARGV_ITEM = 4096
const MAX_PATTERN = 256
const MAX_CHOICES = 64

/** The key grammar (`^[a-z][a-z0-9_]{0,31}$`). */
export const PROJECT_VARIABLE_KEY = /^[a-z][a-z0-9_]{0,31}$/

/** The built-in variable (decision OD-1). */
export const ENVIRONMENT_KEY = "environment"

/**
 * Keys a definition cannot take: what `projects.current` already names,
 * the built-in one, and names kept for later
 * (`RESERVED_PROJECT_VARIABLE_KEYS`).
 */
export const RESERVED_KEYS = [
  "id",
  "key",
  "name",
  "repositories",
  "repository",
  "remote",
  ENVIRONMENT_KEY,
  "current",
  "profile",
  "variables",
]

export type ProjectVariableKind = ProjectVariableType["type"]

export const KINDS: ProjectVariableKind[] = ["string", "integer", "boolean", "argv", "secretRef"]

export const KIND_LABEL: Record<ProjectVariableKind, TranslationKey> = {
  string: "workspace:projects.variables.type.string",
  integer: "workspace:projects.variables.type.integer",
  boolean: "workspace:projects.variables.type.boolean",
  argv: "workspace:projects.variables.type.argv",
  secretRef: "workspace:projects.variables.type.secretRef",
}

export const ISSUE_TEXT: Record<ProjectVariableIssue, TranslationKey> = {
  wrongType: "workspace:projects.variables.issue.wrongType",
  tooLong: "workspace:projects.variables.issue.tooLong",
  lineBreak: "workspace:projects.variables.issue.lineBreak",
  pattern: "workspace:projects.variables.issue.pattern",
  choices: "workspace:projects.variables.issue.choices",
  outOfRange: "workspace:projects.variables.issue.outOfRange",
  items: "workspace:projects.variables.issue.items",
  item: "workspace:projects.variables.issue.item",
  notForType: "workspace:projects.variables.issue.notForType",
  limit: "workspace:projects.variables.issue.limit",
}

/** The reference a variable is used by, without braces (the short spelling). */
export function referenceOf(key: string): string {
  return `projects.current.${key}`
}

// --- Values ---------------------------------------------------------------

/**
 * A value as a form edits it: text for text and numbers, `"true"` or
 * `"false"`, a credential's name, or a command's items one per line.
 */
export function textOf(value: VariableValue | null | undefined): string {
  if (!value) return ""
  switch (value.type) {
    case "string":
    case "secretRef":
      return value.value
    case "integer":
      return String(value.value)
    case "boolean":
      return value.value ? "true" : "false"
    case "argv":
      return value.value.join("\n")
    default:
      return ""
  }
}

/** A command's items: one per line; an empty line is no item, a line of spaces is one. */
export function argvItems(text: string): string[] {
  return text
    .split("\n")
    .map((line) => line.replace(/\r$/, ""))
    .filter((line) => line !== "")
}

export type ParsedValue = { value: VariableValue } | { issue: ProjectVariableIssue }

/** The value of `text` for `kind`, or why it is not one. An empty text is a text value. */
export function parseValue(kind: ProjectVariableKind, text: string): ParsedValue {
  switch (kind) {
    case "string":
      return { value: { type: "string", value: text } }
    case "integer": {
      const trimmed = text.trim()
      if (!/^-?\d+$/.test(trimmed)) return { issue: "wrongType" }
      // The core takes any 64-bit number, but a value travels as a JSON
      // number: beyond ±2^53 it would arrive changed, so it is refused
      // here as out of range (compared exactly, as text).
      if (!Number.isSafeInteger(Number(trimmed))) return { issue: "outOfRange" }
      return { value: { type: "integer", value: Number(trimmed) } }
    }
    case "boolean":
      if (text !== "true" && text !== "false") return { issue: "wrongType" }
      return { value: { type: "boolean", value: text === "true" } }
    case "argv":
      return { value: { type: "argv", value: argvItems(text) } }
    case "secretRef":
      // The core takes an empty name; the form asks for a credential to be
      // chosen instead (a stored empty one shows the core's verdict).
      return text ? { value: { type: "secretRef", value: text } } : { issue: "wrongType" }
  }
}

const CONTROL = /\p{Cc}/u

/** A text value: single-line (tab allowed), at most 4096 bytes. */
function stringIssue(text: string): ProjectVariableIssue | null {
  if (new TextEncoder().encode(text).length > MAX_STRING_BYTES) return "tooLong"
  if (Array.from(text).some((c) => c !== "\t" && CONTROL.test(c))) return "lineBreak"
  return null
}

/**
 * A pattern compiled with JavaScript's engine, or `null` when it cannot
 * read it. Only for a preview: the core matches with Rust's `regex`,
 * whose syntax and classes differ (`(?i)`, `\pL`, Unicode `\d`), and
 * decides on save.
 */
function compile(pattern: string): RegExp | null {
  try {
    return new RegExp(pattern, "u")
  } catch {
    return null
  }
}

/** Why `value` does not fit `definition` (type and validation), or `null`. */
export function valueIssue(
  definition: Pick<ProjectVariableDefinition, "valueType" | "validation">,
  value: VariableValue,
): ProjectVariableIssue | null {
  const v = definition.validation ?? {}
  const kind = definition.valueType.type
  if (value.type !== kind) return "wrongType"
  switch (value.type) {
    case "string": {
      const issue = stringIssue(value.value)
      if (issue) return issue
      if (v.maxLength !== undefined && Array.from(value.value).length > v.maxLength) {
        return "tooLong"
      }
      if (v.choices?.length && !v.choices.includes(value.value)) return "choices"
      return null
    }
    case "integer":
      if (
        (v.min !== undefined && value.value < v.min) ||
        (v.max !== undefined && value.value > v.max)
      ) {
        return "outOfRange"
      }
      return null
    case "argv": {
      const max = Math.min(v.maxItems ?? MAX_ARGV_ITEMS, MAX_ARGV_ITEMS)
      if (value.value.length === 0 || value.value.length > max) return "items"
      if (
        value.value.some(
          (item) => item === "" || Array.from(item).length > MAX_ARGV_ITEM || CONTROL.test(item),
        )
      ) {
        return "item"
      }
      return null
    }
    case "boolean":
    case "secretRef":
      return null
    default:
      return "wrongType"
  }
}

/**
 * Whether a text value seems to match the variable's pattern, as a hint:
 * `"mismatch"` when JavaScript's engine says it does not, `"unknown"`
 * when it cannot read the pattern, `null` when it matches or there is no
 * pattern. Never blocks a save: the core checks the pattern (matched
 * anywhere in the value) when the value is written.
 */
export function patternPreview(
  definition: Pick<ProjectVariableDefinition, "validation">,
  text: string,
): "mismatch" | "unknown" | null {
  const pattern = definition.validation?.pattern
  if (!pattern) return null
  const re = compile(pattern)
  if (!re) return "unknown"
  return re.test(text) ? null : "mismatch"
}

/** A value as the page shows it; a credential is named, never its secret. */
export function shownValue(value: VariableValue): string {
  switch (value.type) {
    case "string":
    case "secretRef":
      return value.value
    case "integer":
      return String(value.value)
    case "boolean":
      return value.value ? "true" : "false"
    case "argv":
      return formatArgv(value.value)
    default:
      return ""
  }
}

// --- Definitions ------------------------------------------------------------

/** A definition as the editor's dialog edits it. */
export interface DefinitionDraft {
  key: string
  label: string
  description: string
  kind: ProjectVariableKind
  /** No default: projects without their own value have none. */
  hasDefault: boolean
  defaultText: string
  required: boolean
  maxLength: string
  pattern: string
  /** One per line. */
  choices: string
  min: string
  max: string
  maxItems: string
  builtin: boolean
}

export const EMPTY_DRAFT: DefinitionDraft = {
  key: "",
  label: "",
  description: "",
  kind: "string",
  hasDefault: false,
  defaultText: "",
  required: false,
  maxLength: "",
  pattern: "",
  choices: "",
  min: "",
  max: "",
  maxItems: "",
  builtin: false,
}

export function draftOf(definition: ProjectVariableDefinition): DefinitionDraft {
  const v = definition.validation ?? {}
  const number = (n: number | undefined) => (n === undefined ? "" : String(n))
  return {
    key: definition.key,
    label: definition.label,
    description: definition.description ?? "",
    kind: definition.valueType.type,
    hasDefault: definition.default !== undefined,
    defaultText: textOf(definition.default),
    required: Boolean(definition.required),
    maxLength: number(v.maxLength),
    pattern: v.pattern ?? "",
    choices: (v.choices ?? []).join("\n"),
    min: number(v.min),
    max: number(v.max),
    maxItems: number(v.maxItems),
    builtin: Boolean(definition.builtin),
  }
}

/** Why a draft cannot be saved, per field; empty when it can. */
export interface DraftProblems {
  key?: "invalid" | "reserved" | "duplicate"
  label?: "empty" | "tooLong"
  description?: "tooLong"
  validation?: ProjectVariableIssue
  default?: ProjectVariableIssue
}

const wholeNumber = (text: string): number | null | undefined => {
  const trimmed = text.trim()
  if (trimmed === "") return undefined
  return /^-?\d+$/.test(trimmed) && Number.isSafeInteger(Number(trimmed)) ? Number(trimmed) : null
}

/**
 * The validation of a draft, or the issue with it: rules only for their
 * type, limits in range, unique choices. A pattern is only checked for
 * its length here: the core compiles it on save and says if it cannot.
 */
function validationOf(draft: DefinitionDraft): ProjectVariableValidation | ProjectVariableIssue {
  const validation: ProjectVariableValidation = {}
  if (draft.kind === "string") {
    const maxLength = wholeNumber(draft.maxLength)
    if (maxLength === null) return "limit"
    if (maxLength !== undefined) {
      if (maxLength < 1 || maxLength > MAX_STRING_BYTES) return "limit"
      validation.maxLength = maxLength
    }
    const pattern = draft.pattern
    if (pattern !== "") {
      if (Array.from(pattern).length > MAX_PATTERN) return "pattern"
      validation.pattern = pattern
    }
    const choices = draft.choices.split("\n").filter((c) => c !== "")
    if (choices.length > MAX_CHOICES) return "limit"
    if (new Set(choices).size !== choices.length) return "choices"
    if (choices.some((c) => stringIssue(c))) return "choices"
    if (choices.length > 0) validation.choices = choices
  }
  if (draft.kind === "integer") {
    const min = wholeNumber(draft.min)
    const max = wholeNumber(draft.max)
    if (min === null || max === null) return "limit"
    if (min !== undefined && max !== undefined && min > max) return "limit"
    if (min !== undefined) validation.min = min
    if (max !== undefined) validation.max = max
  }
  if (draft.kind === "argv") {
    const maxItems = wholeNumber(draft.maxItems)
    if (maxItems === null) return "limit"
    if (maxItems !== undefined) {
      if (maxItems < 1 || maxItems > MAX_ARGV_ITEMS) return "limit"
      validation.maxItems = maxItems
    }
  }
  return validation
}

/**
 * The definition a draft saves, or its problems. `others` are the other
 * definitions' keys: a key is one spelling, so duplicates are refused
 * whatever the case.
 */
export function definitionOf(
  draft: DefinitionDraft,
  others: string[],
): { definition: ProjectVariableDefinition } | { problems: DraftProblems } {
  const problems: DraftProblems = {}
  const key = draft.key.trim()
  if (!draft.builtin) {
    if (!PROJECT_VARIABLE_KEY.test(key)) problems.key = "invalid"
    else if (RESERVED_KEYS.includes(key)) problems.key = "reserved"
    else if (others.some((other) => other.toLowerCase() === key.toLowerCase())) {
      problems.key = "duplicate"
    }
  }
  const label = draft.label.trim()
  if (label === "") problems.label = "empty"
  else if (Array.from(label).length > MAX_LABEL || CONTROL.test(label)) problems.label = "tooLong"
  const description = draft.description.trim()
  if (Array.from(description).length > MAX_DESCRIPTION) problems.description = "tooLong"
  const validation = validationOf(draft)
  if (typeof validation === "string") problems.validation = validation
  const valueType: ProjectVariableType = { type: draft.kind }
  let fallback: VariableValue | undefined
  if (draft.hasDefault) {
    const parsed = parseValue(draft.kind, draft.defaultText)
    if ("issue" in parsed) problems.default = parsed.issue
    else {
      const issue =
        typeof validation === "string" ? null : valueIssue({ valueType, validation }, parsed.value)
      if (issue) problems.default = issue
      else fallback = parsed.value
    }
  }
  if (Object.keys(problems).length > 0 || typeof validation === "string") return { problems }
  return {
    definition: {
      key,
      label,
      ...(description ? { description } : {}),
      valueType,
      ...(fallback ? { default: fallback } : {}),
      ...(draft.required ? { required: true } : {}),
      ...(Object.keys(validation).length > 0 ? { validation } : {}),
      ...(draft.builtin ? { builtin: true } : {}),
    },
  }
}

// --- Overrides --------------------------------------------------------------

/** One project's own value of one variable, as the project form edits it. */
export interface OverrideDraft {
  /** The override switch: a value present. */
  on: boolean
  text: string
}

/** The state of a variable in one project, from the definition and the form. */
export type OverrideState = "overridden" | "inherited" | "missing" | "invalid"

export interface Effective {
  state: OverrideState
  value: VariableValue | null
  source: "override" | "default" | null
  issue?: ProjectVariableIssue
  /** Required, and neither an own value nor a default. */
  requiredWithoutValue: boolean
}

/** What the project's value is with `draft`: the core's `effective`, computed here for the preview. */
export function effectiveOf(
  definition: ProjectVariableDefinition,
  draft: OverrideDraft,
): Effective {
  if (draft.on) {
    const parsed = parseValue(definition.valueType.type, draft.text)
    const issue = "issue" in parsed ? parsed.issue : valueIssue(definition, parsed.value)
    if (issue || "issue" in parsed) {
      return {
        state: "invalid",
        value: null,
        source: "override",
        issue: issue ?? undefined,
        requiredWithoutValue: false,
      }
    }
    return {
      state: "overridden",
      value: parsed.value,
      source: "override",
      requiredWithoutValue: false,
    }
  }
  if (definition.default) {
    return {
      state: "inherited",
      value: definition.default,
      source: "default",
      requiredWithoutValue: false,
    }
  }
  return {
    state: "missing",
    value: null,
    source: null,
    requiredWithoutValue: Boolean(definition.required),
  }
}

/** The section's element id, for links to it (`#project-variables`). */
export const PROJECT_VARIABLES_SECTION = "project-variables"

/** The variables' definitions and the stored credentials (for secret references). */
export function useProjectVariables(enabled = true) {
  return useAsync(
    async (): Promise<{
      definitions: ProjectVariableDefinition[]
      credentials: CredentialInfo[]
    }> => {
      if (!enabled) return { definitions: [], credentials: [] }
      const [definitions, credentials] = await Promise.all([
        api.listProjectVariables(),
        api.listCredentials().catch((): CredentialInfo[] => []),
      ])
      // A backend without project variables answers nothing: none.
      return {
        definitions: Array.isArray(definitions) ? definitions : [],
        credentials: Array.isArray(credentials) ? credentials : [],
      }
    },
    `project-variables:${String(enabled)}`,
  )
}

/** The pattern preview as a note (`patternPreview`), or `null`. */
export function usePatternNote(): (preview: "mismatch" | "unknown" | null) => string | null {
  const { t } = useTranslation()
  return (preview) =>
    preview === "mismatch"
      ? t("workspace:projects.variables.patternPreviewMismatch")
      : preview === "unknown"
        ? t("workspace:projects.variables.patternPreviewUnknown")
        : null
}
