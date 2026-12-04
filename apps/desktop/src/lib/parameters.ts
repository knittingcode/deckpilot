import type { ActionParameters, ParameterSpec, ParameterValue, Project } from "./types"

/** Initial form value for a parameter: its declared default, or an empty value of the right type. */
export function initialValue(spec: ParameterSpec): ParameterValue {
  if (spec.default) return spec.default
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
