// Projects › Variables (docs/variables.md, "Project variables"): the
// project variables every project of every profile has, with a default each
// project inherits unless it sets its own value (the project form). Saved
// as a whole list (`save_project_variables`); the built-in `environment`
// can be relabelled and given a default, never removed or retyped.

import { Copy, Pencil, Plus, Trash2 } from "lucide-react"
import { useId, useState } from "react"
import { toast } from "sonner"

import { ConfirmDialog, FormDialog } from "@/components/dialogs"
import { FieldError } from "@/components/field-error"
import { EmptyState, ErrorNotice, Loading } from "@/components/page"
import { InlineStatus, SettingsSection } from "@/components/settings-layout"
import { Button } from "@/components/ui/button"
import { Checkbox } from "@/components/ui/checkbox"
import { Input } from "@/components/ui/input"
import { Label } from "@/components/ui/label"
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select"
import { Textarea } from "@/components/ui/textarea"
import { useTranslation } from "@/i18n"
import { api } from "@/lib/api"
import { failureMessage } from "@/lib/failure"
import { errorCode } from "@/lib/backend-error"
import type { CredentialInfo, Project, ProjectVariableDefinition } from "@/lib/types"
import { LITERAL_TEXT } from "@/lib/literal-text"

import {
  type DefinitionDraft,
  type DraftProblems,
  EMPTY_DRAFT,
  ISSUE_TEXT,
  KINDS,
  KIND_LABEL,
  MAX_PROJECT_VARIABLES,
  type ProjectVariableKind,
  PROJECT_VARIABLES_SECTION,
  definitionOf,
  draftOf,
  patternPreview,
  referenceOf,
  shownValue,
  usePatternNote,
  useProjectVariables,
} from "./project-variables"

/** Projects › Variables. */
export function ProjectVariablesSection({
  projects,
  onChange,
}: {
  /** The profile's projects, to say whose own values a deletion removes. */
  projects: Project[]
  onChange?: () => void
}) {
  const { t } = useTranslation()
  const loaded = useProjectVariables()
  const [editing, setEditing] = useState<{ index: number | null } | null>(null)
  const definitions = loaded.state.status === "ready" ? loaded.state.data.definitions : []
  const credentials = loaded.state.status === "ready" ? loaded.state.data.credentials : []
  const save = async (next: ProjectVariableDefinition[]) => {
    try {
      // The list as loaded: the backend refuses the save when it changed
      // meanwhile, so nothing this page did not show is deleted.
      await api.saveProjectVariables(next, definitions)
    } catch (e) {
      if (errorCode(e) === "invalid.projectVariablesChanged") loaded.reload()
      throw e
    }
    loaded.reload()
    onChange?.()
  }
  const full = definitions.length >= MAX_PROJECT_VARIABLES
  return (
    <SettingsSection
      id={PROJECT_VARIABLES_SECTION}
      title={t("workspace:projects.variables.title")}
      description={t("workspace:projects.variables.description", {
        reference: "{{ projects.current.<key> }}",
      })}
      actions={
        <Button
          type="button"
          variant="outline"
          size="sm"
          disabled={loaded.state.status !== "ready" || full}
          title={
            full
              ? t("workspace:projects.variables.tooMany", { max: MAX_PROJECT_VARIABLES })
              : undefined
          }
          onClick={() => {
            setEditing({ index: null })
          }}
        >
          <Plus /> {t("workspace:projects.variables.add")}
        </Button>
      }
    >
      {loaded.state.status === "loading" ? (
        <Loading />
      ) : loaded.state.status === "error" ? (
        <ErrorNotice
          error={failureMessage(t("workspace:projects.variables.loadFailed"), loaded.state.error)}
        />
      ) : definitions.length === 0 ? (
        <EmptyState variant="plain" title={t("workspace:projects.variables.empty")}>
          {t("workspace:projects.variables.emptyHint")}
        </EmptyState>
      ) : (
        <ul
          className="grid divide-y border-y"
          aria-label={t("workspace:projects.variables.listLabel")}
        >
          {definitions.map((definition, index) => (
            <DefinitionItem
              key={definition.key}
              definition={definition}
              owners={projects
                .filter((p) => p.variables && definition.key in p.variables)
                .map((p) => p.key)}
              onEdit={() => {
                setEditing({ index })
              }}
              onDelete={async () => {
                await save(definitions.filter((_, i) => i !== index))
                toast.success(t("workspace:projects.variables.deleted", { key: definition.key }))
              }}
            />
          ))}
        </ul>
      )}
      {editing && (
        <DefinitionForm
          definition={editing.index === null ? null : (definitions[editing.index] ?? null)}
          others={definitions.filter((_, i) => i !== editing.index).map((d) => d.key)}
          credentials={credentials}
          onClose={() => {
            setEditing(null)
          }}
          onSave={async (definition) => {
            const next =
              editing.index === null
                ? [...definitions, definition]
                : definitions.map((d, i) => (i === editing.index ? definition : d))
            await save(next)
            toast.success(t("workspace:projects.variables.saved", { key: definition.key }))
            setEditing(null)
          }}
        />
      )}
    </SettingsSection>
  )
}

function DefinitionItem({
  definition,
  owners,
  onEdit,
  onDelete,
}: {
  definition: ProjectVariableDefinition
  /** The keys of this profile's projects with their own value of it. */
  owners: string[]
  onEdit: () => void
  onDelete: () => Promise<void>
}) {
  const { t } = useTranslation()
  const reference = referenceOf(definition.key)
  return (
    <li
      className="flex items-start gap-2 py-2"
      aria-label={t("workspace:projects.variables.item", { label: definition.label })}
    >
      <div className="grid min-w-0 flex-1 gap-1">
        <div className="flex flex-wrap items-center gap-2">
          <span className="text-sm font-medium">{definition.label}</span>
          <code className="font-mono text-xs text-muted-foreground">{`{{ ${reference} }}`}</code>
          <span className="text-caption text-muted-foreground">
            {t(KIND_LABEL[definition.valueType.type])}
          </span>
          {definition.required && (
            <InlineStatus tone="warning">{t("workspace:projects.variables.required")}</InlineStatus>
          )}
          {definition.builtin && (
            <span className="text-caption text-muted-foreground">
              {t("workspace:projects.variables.builtin")}
            </span>
          )}
        </div>
        {definition.description && (
          <p className="text-xs text-muted-foreground">{definition.description}</p>
        )}
        <p className="text-xs text-muted-foreground">
          {definition.default
            ? t("workspace:projects.variables.defaultIs", { value: shownValue(definition.default) })
            : t("workspace:projects.variables.noDefault")}
        </p>
      </div>
      <Button
        variant="ghost"
        size="icon-sm"
        aria-label={t("workspace:projects.variables.copy", { reference })}
        title={t("workspace:projects.variables.copyTooltip")}
        onClick={() => {
          void navigator.clipboard.writeText(`{{ ${reference} }}`).then(
            () => {
              toast.success(t("workspace:projects.variables.copied", { reference }))
            },
            () => undefined,
          )
        }}
      >
        <Copy />
      </Button>
      <Button
        variant="ghost"
        size="icon-sm"
        aria-label={t("workspace:projects.variables.edit", { label: definition.label })}
        onClick={onEdit}
      >
        <Pencil />
      </Button>
      {!definition.builtin && (
        <ConfirmDialog
          trigger={
            <Button
              variant="ghost"
              size="icon-sm"
              aria-label={t("workspace:projects.variables.delete", { label: definition.label })}
            >
              <Trash2 />
            </Button>
          }
          title={t("workspace:projects.variables.deleteTitle", { label: definition.label })}
          description={t("workspace:projects.variables.deleteDescription", { reference })}
          onConfirm={onDelete}
          describeError={(e) => failureMessage(t("workspace:projects.variables.saveFailed"), e)}
        >
          <p className="text-sm">
            {owners.length > 0
              ? t("workspace:projects.variables.deleteOwners", { projects: owners.join(", ") })
              : t("workspace:projects.variables.deleteNoOwners")}
          </p>
        </ConfirmDialog>
      )}
    </li>
  )
}

/** A problem with what was entered, shown as it is (not as a backend failure). */
class InvalidInput extends Error {}

function DefinitionForm({
  definition,
  others,
  credentials,
  onClose,
  onSave,
}: {
  /** `null` for a new variable. */
  definition: ProjectVariableDefinition | null
  others: string[]
  credentials: CredentialInfo[]
  onClose: () => void
  onSave: (definition: ProjectVariableDefinition) => Promise<void>
}) {
  const { t } = useTranslation()
  const ids = useId()
  const [initial] = useState<DefinitionDraft>(() =>
    definition ? draftOf(definition) : EMPTY_DRAFT,
  )
  const [draft, setDraft] = useState<DefinitionDraft>(initial)
  const set = (patch: Partial<DefinitionDraft>) => {
    setDraft((current) => ({ ...current, ...patch }))
  }
  const result = definitionOf(draft, others)
  const problems: DraftProblems = "problems" in result ? result.problems : {}
  // The key's problems show once something was typed into it.
  const keyError =
    draft.key.trim() === ""
      ? null
      : problems.key === "invalid"
        ? t("workspace:projects.variables.keyInvalid")
        : problems.key === "reserved"
          ? t("workspace:projects.variables.keyReserved", { key: draft.key.trim() })
          : problems.key === "duplicate"
            ? t("workspace:projects.variables.keyDuplicate", { key: draft.key.trim() })
            : null
  const labelError =
    problems.label === "tooLong" ? t("workspace:projects.variables.labelTooLong") : null
  const descriptionError = problems.description
    ? t("workspace:projects.variables.descriptionTooLong")
    : null
  const validationError = problems.validation
    ? t("workspace:projects.variables.validationInvalid", {
        reason: t(ISSUE_TEXT[problems.validation]),
      })
    : null
  const defaultError = problems.default ? t(ISSUE_TEXT[problems.default]) : null
  const previewText = usePatternNote()
  const kind = draft.kind
  return (
    <FormDialog
      open
      size="medium"
      title={
        definition
          ? t("workspace:projects.variables.editTitle", { label: definition.label })
          : t("workspace:projects.variables.newTitle")
      }
      description={t("workspace:projects.variables.formDescription")}
      submitLabel={t("workspace:projects.variables.save")}
      canSubmit={"definition" in result}
      dirty={JSON.stringify(draft) !== JSON.stringify(initial)}
      onClose={onClose}
      onSubmit={async () => {
        if (!("definition" in result)) {
          throw new InvalidInput(t("workspace:projects.variables.fixFirst"))
        }
        await onSave(result.definition)
      }}
      describeError={(e) =>
        e instanceof InvalidInput
          ? e.message
          : failureMessage(t("workspace:projects.variables.saveFailed"), e)
      }
    >
      <div className="grid grid-cols-[12rem_1fr] gap-4">
        <div className="grid content-start gap-1">
          <Label htmlFor={`${ids}-key`}>{t("workspace:projects.variables.key")}</Label>
          <Input
            {...LITERAL_TEXT}
            id={`${ids}-key`}
            value={draft.key}
            className="font-mono"
            placeholder="command"
            autoFocus={!definition}
            // A saved key stays: another key is another variable, and
            // replacing it would drop every project's value of it.
            disabled={draft.builtin || definition !== null}
            aria-invalid={keyError ? true : undefined}
            aria-describedby={`${ids}-key-hint${keyError ? ` ${ids}-key-error` : ""}`}
            onChange={(e) => {
              set({ key: e.target.value })
            }}
          />
          <p id={`${ids}-key-hint`} className="text-caption text-muted-foreground">
            {draft.key.trim()
              ? t("workspace:projects.variables.keyUse", {
                  reference: `{{ ${referenceOf(draft.key.trim())} }}`,
                })
              : t("workspace:projects.variables.keyHint")}
            {definition && !draft.builtin && ` ${t("workspace:projects.variables.keyFixed")}`}
          </p>
          <FieldError id={`${ids}-key-error`} message={keyError} />
        </div>
        <div className="grid content-start gap-1">
          <Label htmlFor={`${ids}-label`}>{t("workspace:projects.variables.label")}</Label>
          <Input
            id={`${ids}-label`}
            value={draft.label}
            placeholder={t("workspace:projects.variables.labelPlaceholder")}
            aria-invalid={labelError ? true : undefined}
            aria-describedby={labelError ? `${ids}-label-error` : undefined}
            onChange={(e) => {
              set({ label: e.target.value })
            }}
          />
          <FieldError id={`${ids}-label-error`} message={labelError} />
        </div>
      </div>
      <div className="grid gap-1">
        <Label htmlFor={`${ids}-description`}>
          {t("workspace:projects.variables.descriptionLabel")}
        </Label>
        <Input
          id={`${ids}-description`}
          value={draft.description}
          aria-invalid={descriptionError ? true : undefined}
          aria-describedby={descriptionError ? `${ids}-description-error` : undefined}
          onChange={(e) => {
            set({ description: e.target.value })
          }}
        />
        <FieldError id={`${ids}-description-error`} message={descriptionError} />
      </div>
      <div className="grid gap-1">
        <Label htmlFor={`${ids}-type`}>{t("workspace:projects.variables.typeLabel")}</Label>
        <Select
          value={kind}
          disabled={draft.builtin || definition !== null}
          onValueChange={(value) => {
            // Another type: the default and the rules of the old one go.
            set({
              kind: value as ProjectVariableKind,
              defaultText: value === "boolean" ? "false" : "",
              maxLength: "",
              pattern: "",
              choices: "",
              min: "",
              max: "",
              maxItems: "",
            })
          }}
        >
          <SelectTrigger id={`${ids}-type`} size="sm" className="w-72">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {KINDS.map((k) => (
              <SelectItem key={k} value={k}>
                {t(KIND_LABEL[k])}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
        <p className="text-caption text-muted-foreground">
          {definition
            ? t("workspace:projects.variables.typeFixed")
            : kind === "argv"
              ? t("workspace:projects.variables.argvHint")
              : kind === "secretRef"
                ? t("workspace:projects.variables.secretHint")
                : t("workspace:projects.variables.typeHint")}
        </p>
      </div>
      <ValidationFields id={ids} draft={draft} set={set} />
      <FieldError id={`${ids}-validation-error`} message={validationError} />
      <div className="grid gap-1">
        <div className="flex items-center gap-2">
          <Checkbox
            id={`${ids}-has-default`}
            checked={draft.hasDefault}
            onCheckedChange={(checked) => {
              set({ hasDefault: checked === true })
            }}
          />
          <Label htmlFor={`${ids}-has-default`} className="font-normal">
            {t("workspace:projects.variables.hasDefault")}
          </Label>
        </div>
        {draft.hasDefault && (
          <ValueInput
            id={`${ids}-default`}
            label={t("workspace:projects.variables.defaultLabel")}
            kind={kind}
            text={draft.defaultText}
            choices={draft.choices.split("\n").filter((c) => c !== "")}
            credentials={credentials}
            error={defaultError}
            hint={
              kind === "string" && draft.pattern
                ? previewText(
                    patternPreview({ validation: { pattern: draft.pattern } }, draft.defaultText),
                  )
                : null
            }
            onChange={(text) => {
              set({ defaultText: text })
            }}
          />
        )}
        <p className="text-caption text-muted-foreground">
          {kind === "argv"
            ? t("workspace:projects.variables.argvLocal")
            : t("workspace:projects.variables.defaultHint")}
        </p>
      </div>
      <div className="flex items-center gap-2">
        <Checkbox
          id={`${ids}-required`}
          checked={draft.required}
          disabled={draft.builtin}
          onCheckedChange={(checked) => {
            set({ required: checked === true })
          }}
        />
        <Label htmlFor={`${ids}-required`} className="font-normal">
          {t("workspace:projects.variables.requiredLabel")}
        </Label>
      </div>
    </FormDialog>
  )
}

function ValidationFields({
  id,
  draft,
  set,
}: {
  id: string
  draft: DefinitionDraft
  set: (patch: Partial<DefinitionDraft>) => void
}) {
  const { t } = useTranslation()
  const number = (key: "maxLength" | "min" | "max" | "maxItems", label: string) => (
    <div className="grid gap-1">
      <Label htmlFor={`${id}-${key}`}>{label}</Label>
      <Input
        id={`${id}-${key}`}
        inputMode="numeric"
        value={draft[key]}
        className="w-32"
        onChange={(e) => {
          set({ [key]: e.target.value })
        }}
      />
    </div>
  )
  if (draft.kind === "string") {
    return (
      <fieldset className="grid gap-2">
        <legend className="text-sm font-medium">
          {t("workspace:projects.variables.validation")}
        </legend>
        <div className="grid grid-cols-[8rem_1fr] gap-2">
          {number("maxLength", t("workspace:projects.variables.maxLength"))}
          <div className="grid gap-1">
            <Label htmlFor={`${id}-pattern`}>{t("workspace:projects.variables.pattern")}</Label>
            <Input
              {...LITERAL_TEXT}
              id={`${id}-pattern`}
              value={draft.pattern}
              className="font-mono"
              placeholder="^[a-z-]+$"
              aria-describedby={`${id}-pattern-hint`}
              onChange={(e) => {
                set({ pattern: e.target.value })
              }}
            />
            <p id={`${id}-pattern-hint`} className="text-caption text-muted-foreground">
              {t("workspace:projects.variables.patternHint")}
            </p>
          </div>
        </div>
        <div className="grid gap-1">
          <Label htmlFor={`${id}-choices`}>{t("workspace:projects.variables.choices")}</Label>
          <Textarea
            {...LITERAL_TEXT}
            id={`${id}-choices`}
            rows={2}
            value={draft.choices}
            onChange={(e) => {
              set({ choices: e.target.value })
            }}
          />
        </div>
      </fieldset>
    )
  }
  if (draft.kind === "integer") {
    return (
      <fieldset className="grid gap-2">
        <legend className="text-sm font-medium">
          {t("workspace:projects.variables.validation")}
        </legend>
        <div className="flex gap-2">
          {number("min", t("workspace:projects.variables.min"))}
          {number("max", t("workspace:projects.variables.max"))}
        </div>
      </fieldset>
    )
  }
  if (draft.kind === "argv") {
    return (
      <fieldset className="grid gap-2">
        <legend className="text-sm font-medium">
          {t("workspace:projects.variables.validation")}
        </legend>
        {number("maxItems", t("workspace:projects.variables.maxItems"))}
      </fieldset>
    )
  }
  return null
}

/**
 * A value of `kind` as text (`project-variables.ts`, `textOf`): a text
 * field (a choice when the variable lists choices), a number, yes/no, a
 * command one item per line, or a stored credential.
 */
export function ValueInput({
  id,
  label,
  kind,
  text,
  choices,
  credentials,
  error,
  hint,
  disabled,
  onChange,
}: {
  id: string
  label: string
  kind: ProjectVariableKind
  text: string
  choices: string[]
  credentials: CredentialInfo[]
  error: string | null
  /** A note that never blocks a save (the pattern's preview). */
  hint?: string | null
  disabled?: boolean
  onChange: (text: string) => void
}) {
  const { t } = useTranslation()
  const describedBy = error ? `${id}-error` : undefined
  const invalid = error ? true : undefined
  const control = (() => {
    if (kind === "boolean") {
      return (
        <Select value={text || "false"} disabled={disabled} onValueChange={onChange}>
          <SelectTrigger id={id} size="sm" className="w-32" aria-describedby={describedBy}>
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value="true">{t("workspace:projects.variables.yes")}</SelectItem>
            <SelectItem value="false">{t("workspace:projects.variables.no")}</SelectItem>
          </SelectContent>
        </Select>
      )
    }
    if (kind === "secretRef") {
      return credentials.length === 0 && !text ? (
        <p id={id} className="text-xs text-muted-foreground">
          {t("workspace:projects.variables.noCredentials")}
        </p>
      ) : (
        <Select value={text} disabled={disabled} onValueChange={onChange}>
          <SelectTrigger
            id={id}
            size="sm"
            className="w-72"
            aria-invalid={invalid}
            aria-describedby={describedBy}
          >
            <SelectValue placeholder={t("workspace:projects.variables.chooseCredential")} />
          </SelectTrigger>
          <SelectContent>
            {[...new Set([...(text ? [text] : []), ...credentials.map((c) => c.id)])].map(
              (name) => (
                <SelectItem key={name} value={name}>
                  {name}
                </SelectItem>
              ),
            )}
          </SelectContent>
        </Select>
      )
    }
    if (kind === "string" && choices.length > 0) {
      return (
        <Select value={text} disabled={disabled} onValueChange={onChange}>
          <SelectTrigger
            id={id}
            size="sm"
            className="w-72"
            aria-invalid={invalid}
            aria-describedby={describedBy}
          >
            <SelectValue placeholder={t("workspace:projects.variables.chooseValue")} />
          </SelectTrigger>
          <SelectContent>
            {choices.map((choice) => (
              <SelectItem key={choice} value={choice}>
                {choice}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      )
    }
    if (kind === "argv") {
      return (
        <Textarea
          {...LITERAL_TEXT}
          id={id}
          rows={3}
          value={text}
          disabled={disabled}
          className="font-mono"
          placeholder={"bonprix\nstatus"}
          aria-invalid={invalid}
          aria-describedby={`${id}-hint${error ? ` ${id}-error` : ""}`}
          onChange={(e) => {
            onChange(e.target.value)
          }}
        />
      )
    }
    return (
      <Input
        {...LITERAL_TEXT}
        id={id}
        value={text}
        disabled={disabled}
        inputMode={kind === "integer" ? "numeric" : undefined}
        aria-invalid={invalid}
        aria-describedby={describedBy}
        onChange={(e) => {
          onChange(e.target.value)
        }}
      />
    )
  })()
  return (
    <div className="grid gap-1">
      <Label htmlFor={id}>{label}</Label>
      {control}
      {kind === "argv" && (
        <p id={`${id}-hint`} className="text-caption text-muted-foreground">
          {t("workspace:projects.variables.argvItems")}
        </p>
      )}
      {hint && (
        <p className="text-caption text-muted-foreground" role="note">
          {hint}
        </p>
      )}
      <FieldError id={`${id}-error`} message={error} />
    </div>
  )
}
