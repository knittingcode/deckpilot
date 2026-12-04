import type { ActionParameters, ParameterSpec, ParameterValue, Project } from "./types"

/**
 * Action types whose optional parameters without a declared default start
 * unset in the editor, and stay out of the saved action until the user
 * chooses a value: their absence means something of its own (Set Key
 * Effect: the profile's duration, the state's layer, the trigger key), so
 * a first option or a minimum would change what the action does
 * (docs/key-effects.md). Every other action type keeps its first option
 * and minimum as before.
 */
const UNSET_UNTIL_CHOSEN = new Set(["key-effects.set", "key-effects.clear"])

/** Whether `actionType`'s optional parameters start unset ({@link UNSET_UNTIL_CHOSEN}). */
export function startsUnset(actionType: string | undefined): boolean {
  return actionType !== undefined && UNSET_UNTIL_CHOSEN.has(actionType)
}

/** An optional number field the user emptied: saved as absent. */
export const UNSET_NUMBER: ParameterValue = { type: "text", value: "" }

/**
 * Whether `value` is an optional field left unset: an emptied number, or
 * an optional choice back on Default. The main editor leaves it out of the
 * action (`buildParameters`); an override editor treats it as no override.
 */
export function isUnset(spec: ParameterSpec, value: ParameterValue): boolean {
  if (spec.required) return false
  if (spec.kind.type === "integer") return value.type === "text" && value.value === ""
  if (spec.kind.type === "choice") return value.type === "choice" && value.value === ""
  return false
}

/**
 * Initial form value for a parameter: its declared default, or an empty value of the right type.
 * With `actionType`, an optional number or choice of a type that {@link startsUnset} is empty.
 */
export function initialValue(spec: ParameterSpec, actionType?: string): ParameterValue {
  if (spec.default) return spec.default
  if (!spec.required && startsUnset(actionType)) {
    if (spec.kind.type === "integer") return UNSET_NUMBER
    if (spec.kind.type === "choice") return { type: "choice", value: "" }
  }
  switch (spec.kind.type) {
    case "text":
    case "lines":
    case "pairs":
    case "code":
    case "credential":
    case "script":
      return { type: "text", value: "" }
    case "integer":
      return { type: "integer", value: spec.kind.min ?? 0 }
    case "boolean":
      return { type: "boolean", value: false }
    case "choice":
      return { type: "choice", value: spec.kind.options[0] ?? "" }
    case "resource":
      // A parameter that takes a path on this computer starts with one
      // (Run in terminal's System program), the others with a role.
      return spec.kind.local_path
        ? { type: "text", value: "" }
        : { type: "resource", value: { type: "projectRole", role: "" } }
    case "project":
      return { type: "project", value: "" }
  }
}

function isEmpty(value: ParameterValue): boolean {
  switch (value.type) {
    case "text":
    case "choice":
    case "project":
    case "reference":
    case "template":
      return value.value.trim() === ""
    case "resource":
      return value.value.type === "fixed"
        ? value.value.key.trim() === ""
        : value.value.role.trim() === ""
    case "integer":
    case "boolean":
      return false
  }
}

/**
 * Values that mean exactly what the parameter's absence means, by action
 * type: they are never written, so an action saved here stays readable by
 * older versions, which refuse a parameter they do not know
 * (docs/compatibility.md). Run in terminal's Completion is `launch` when
 * absent.
 */
const IMPLICIT: Partial<Record<string, Record<string, string>>> = {
  "terminal.run": { completion: "launch" },
  // Set Key Effect: the trigger key and the run's lifetime are what
  // absence means. (Clear's Key is not here: absent, an Instance alone is
  // found on any key; `trigger` written limits it to the trigger key.)
  "key-effects.set": { target: "trigger", lifetime: "run" },
  "key-effects.clear": { scope: "run" },
}

/**
 * Builds the parameter map sent to the backend. Empty values are left out:
 * an optional one so that its default applies, a required one so that the
 * action is saved as a draft that needs configuration
 * (`lib/action-completeness.ts`). A blank project or choice would be
 * refused as invalid, an absent one is simply missing. With `actionType`,
 * a value that means the same as leaving it out ({@link IMPLICIT}) is left
 * out too.
 */
export function buildParameters(
  specs: ParameterSpec[],
  values: Record<string, ParameterValue>,
  actionType?: string,
): ActionParameters {
  const implicit = actionType ? IMPLICIT[actionType] : undefined
  const result: ActionParameters = {}
  for (const spec of specs) {
    const value = values[spec.key]
    if (!value || isEmpty(value)) continue
    if (
      !spec.required &&
      value.type === "choice" &&
      implicit?.[spec.key] !== undefined &&
      implicit[spec.key] === value.value
    ) {
      continue
    }
    result[spec.key] = value
  }
  return result
}

/** Short human-readable representation of a parameter value. */
export function describeValue(value: ParameterValue, projects: Project[] = []): string {
  switch (value.type) {
    case "text":
    case "choice":
      return value.value
    case "integer":
      return String(value.value)
    case "boolean":
      return value.value ? "yes" : "no"
    case "resource":
      return value.value.type === "fixed" ? value.value.key : `active project › ${value.value.role}`
    case "project":
      return projects.find((p) => p.id === value.value)?.key ?? "a project of another profile"
    case "reference":
      return `{{ ${value.value} }}`
    case "template":
      return value.value
  }
}

/** Keys of required parameters that have no usable value. */
export function missingRequired(
  specs: ParameterSpec[],
  values: Record<string, ParameterValue>,
): string[] {
  return specs
    .filter((spec) => {
      if (!spec.required) return false
      const value = values[spec.key]
      return !value || isEmpty(value)
    })
    .map((spec) => spec.key)
}
