// Inspectors of Run Command and Build URL (docs/workflow-graphs.md,
// "Decision nodes"). A command is a program and its arguments, one item
// per line, never a shell command line; the agent checks the program
// against this computer's allowed executables and asks before running one
// that is not on the list. A URL is built from a base the user configures
// (a variable or a literal) and encoded parts, so data cannot change where
// it points; the preview shows the URL for sample values.

import { Plus, X } from "lucide-react"
import { useContext, useState } from "react"

import { ReferenceInput } from "@/components/variable-picker/reference-input"
import { Button } from "@/components/ui/button"
import { Input } from "@/components/ui/input"
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select"
import { type TranslationKey, useTranslation } from "@/i18n"
import type { ErrorPolicy, GraphMapping, GraphNode } from "@/lib/types"
import { templateReferences } from "@/lib/variables"
import { AppContext } from "@/lib/app-context"
import { LITERAL_TEXT } from "@/lib/literal-text"

import {
  DEFAULT_COMMAND_SECONDS,
  DEFAULT_OUTPUT_KIB,
  MAX_COMMAND_SECONDS,
  MAX_OUTPUT_KIB,
  MAX_URL_PARTS,
  type UrlErrorCode,
  mappingText,
  previewUrl,
  validQueryName,
  TEXT_FIELD,
} from "./decision-model"
import { Field, Section } from "./inspector-fields"
import { Toggle } from "./inspector-interactive"
import { terminalUnsupported } from "./run-interaction-model"
import type { InspectorProps } from "./inspector"

/** A template from text; unchanged text keeps the mapping it was. */
function textMapping(text: string, previous: GraphMapping | undefined): GraphMapping {
  if (previous && mappingText(previous) === text) return previous
  return { type: "template", template: text }
}

/** A whole-value reference typed as `{{ ref }}` or `ref`. */
function bareReference(text: string): string {
  return text.replace(/^\s*\{\{\s*|\s*\}\}\s*$/g, "")
}

const ON_ERROR: { value: ErrorPolicy["onError"]; label: TranslationKey }[] = [
  { value: "stop", label: "workflows:decision.command.onError.stop" },
  { value: "continue", label: "workflows:decision.command.onError.continue" },
  { value: "ask", label: "workflows:decision.command.onError.ask" },
]

function clamp(text: string, min: number, max: number): number | undefined {
  if (text.trim() === "") return undefined
  const value = Math.trunc(Number(text))
  return Number.isFinite(value) ? Math.max(min, Math.min(max, value)) : undefined
}

/** Confirm before a side effect (`ConfirmSpec`): a switch and its question. */
export function ConfirmFields({
  id,
  prompt,
  defaultPrompt,
  onChange,
}: {
  id: string
  prompt: string | undefined
  defaultPrompt: string
  onChange: (prompt: string | undefined) => void
}) {
  const { t } = useTranslation()
  return (
    <>
      <Toggle
        id={`${id}-confirm`}
        label={t("workflows:decision.confirm.label")}
        hint={t("workflows:decision.confirm.hint")}
        checked={prompt !== undefined}
        onChange={(on) => {
          onChange(on ? defaultPrompt : undefined)
        }}
      />
      {prompt !== undefined && (
        <Field label={t("workflows:decision.confirm.prompt")} htmlFor={`${id}-confirm-prompt`}>
          <ReferenceInput
            kind={TEXT_FIELD}
            id={`${id}-confirm-prompt`}
            literal={false}
            value={prompt}
            maxLength={500}
            fieldLabel={t("workflows:decision.confirm.prompt")}
            onChange={(text) => {
              onChange(text)
            }}
          />
        </Field>
      )}
    </>
  )
}

/**
 * Run Command and Interactive Terminal: the same program, folder, exit
 * codes, failure handling and confirmation; a terminal session has no time
 * or output limit (the user ends it).
 */
export function CommandEditor({ node, onChange }: InspectorProps) {
  const { t } = useTranslation()
  const modules = useContext(AppContext)?.modules ?? []
  if (node.type !== "command" && node.type !== "terminal") return null
  const kind = node.type
  const terminal = kind === "terminal"
  const set = (change: Partial<GraphNode & { type: "command" }>) => {
    onChange((n) => {
      if (n.type !== kind) return n
      const next = { ...n, ...change }
      if (next.type === "terminal") {
        // Never written for a terminal (the core refuses them there).
        delete (next as { timeoutSeconds?: number }).timeoutSeconds
        delete (next as { maxOutputKib?: number }).maxOutputKib
      }
      return next
    })
  }
  const fromVariable = node.command.type === "variable"
  const unsupported = terminal && terminalUnsupported(modules)
  return (
    <Section title={t(terminal ? "workflows:node.title.terminal" : "workflows:node.title.command")}>
      {unsupported && (
        <p className="text-xs text-amber-700 dark:text-amber-400" role="alert">
          {t("workflows:decision.terminal.unsupported")}
        </p>
      )}
      <Field label={t("workflows:decision.command.mode")} htmlFor="command-mode">
        <Select
          value={fromVariable ? "variable" : "lines"}
          onValueChange={(mode) => {
            set({
              command:
                mode === "variable"
                  ? { type: "variable", reference: "projects.current.command" }
                  : { type: "template", template: "" },
            })
          }}
        >
          <SelectTrigger id="command-mode" className="w-full">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value="lines">{t("workflows:decision.command.modeLines")}</SelectItem>
            <SelectItem value="variable">{t("workflows:decision.command.modeVariable")}</SelectItem>
          </SelectContent>
        </Select>
      </Field>
      {fromVariable ? (
        <Field
          label={t("workflows:decision.command.variable")}
          htmlFor="command-variable"
          hint={t("workflows:decision.command.variableHint")}
        >
          <ReferenceInput
            id="command-variable"
            value={node.command.type === "variable" ? node.command.reference : ""}
            kind={{ type: "lines" }}
            fieldLabel={t("workflows:decision.command.variable")}
            onChange={(text) => {
              set({ command: { type: "variable", reference: bareReference(text) } })
            }}
          />
        </Field>
      ) : (
        <Field
          label={t("workflows:decision.command.argv")}
          htmlFor="command-argv"
          hint={t("workflows:decision.command.argvHint")}
        >
          <ReferenceInput
            kind={TEXT_FIELD}
            id="command-argv"
            multiline
            value={mappingText(node.command)}
            fieldLabel={t("workflows:decision.command.argv")}
            placeholder={"bonprix\ntasks\nlist"}
            onChange={(text) => {
              set({ command: textMapping(text, node.command) })
            }}
          />
        </Field>
      )}
      <Field
        label={t("workflows:decision.command.cwd")}
        htmlFor="command-cwd"
        hint={t("workflows:decision.command.cwdHint")}
      >
        <ReferenceInput
          kind={TEXT_FIELD}
          id="command-cwd"
          value={mappingText(node.workingDirectory)}
          fieldLabel={t("workflows:decision.command.cwd")}
          onChange={(text) => {
            set({
              workingDirectory: text.trim() ? textMapping(text, node.workingDirectory) : undefined,
            })
          }}
        />
      </Field>
      {node.type === "command" && (
        <div className="grid grid-cols-2 gap-2">
          <Field
            label={t("workflows:decision.command.timeout")}
            htmlFor="command-timeout"
            hint={t("workflows:decision.command.timeoutHint", { max: MAX_COMMAND_SECONDS })}
          >
            <Input
              id="command-timeout"
              type="number"
              min={1}
              max={MAX_COMMAND_SECONDS}
              value={node.timeoutSeconds ?? ""}
              placeholder={String(DEFAULT_COMMAND_SECONDS)}
              onChange={(e) => {
                set({ timeoutSeconds: clamp(e.target.value, 1, MAX_COMMAND_SECONDS) })
              }}
            />
          </Field>
          <Field
            label={t("workflows:decision.command.output")}
            htmlFor="command-output"
            hint={t("workflows:decision.command.outputHint", { max: MAX_OUTPUT_KIB })}
          >
            <Input
              id="command-output"
              type="number"
              min={1}
              max={MAX_OUTPUT_KIB}
              value={node.maxOutputKib ?? ""}
              placeholder={String(DEFAULT_OUTPUT_KIB)}
              onChange={(e) => {
                set({ maxOutputKib: clamp(e.target.value, 1, MAX_OUTPUT_KIB) })
              }}
            />
          </Field>
        </div>
      )}
      <Field
        label={t("workflows:decision.command.exitCodes")}
        htmlFor="command-exit"
        hint={t("workflows:decision.command.exitCodesHint")}
      >
        <ExitCodesInput
          id="command-exit"
          codes={node.acceptExitCodes}
          onChange={(acceptExitCodes) => {
            set({ acceptExitCodes })
          }}
        />
      </Field>
      <Field label={t("workflows:decision.command.onFailure")} htmlFor="command-on-error">
        <Select
          value={node.policy.onError}
          onValueChange={(onError) => {
            set({ policy: { ...node.policy, onError: onError as ErrorPolicy["onError"] } })
          }}
        >
          <SelectTrigger id="command-on-error" className="w-full">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {ON_ERROR.map((o) => (
              <SelectItem key={o.value} value={o.value}>
                {t(o.label)}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      </Field>
      <ConfirmFields
        id="command"
        prompt={node.confirm?.prompt}
        defaultPrompt={t("workflows:decision.confirm.commandDefault")}
        onChange={(prompt) => {
          set({ confirm: prompt === undefined ? undefined : { prompt } })
        }}
      />
      <p className="text-xs text-muted-foreground">{t("workflows:decision.command.permission")}</p>
      {terminal ? (
        <>
          <p className="text-xs text-muted-foreground">
            {t("workflows:decision.terminal.permission")}
          </p>
          <p className="text-xs text-muted-foreground">{t("workflows:decision.terminal.waits")}</p>
        </>
      ) : (
        <p className="text-xs text-muted-foreground">{t("workflows:decision.command.outputs")}</p>
      )}
    </Section>
  )
}

/** The codes in `text` ("0, 130"), or none. */
function parseExitCodes(text: string): number[] | undefined {
  const codes = text
    .split(/[,\s]+/)
    .filter((c) => /^-?\d+$/.test(c))
    .map(Number)
  return codes.length > 0 ? codes : undefined
}

/**
 * Exit codes as typed ("0, 1"): the text stays as typed while it is edited
 * (a comma is not lost before the next code), and is tidied on leaving.
 */
function ExitCodesInput({
  id,
  codes,
  onChange,
}: {
  id: string
  codes: number[] | undefined
  onChange: (codes: number[] | undefined) => void
}) {
  const shown = (codes ?? []).join(", ")
  const [text, setText] = useState(shown)
  if ((parseExitCodes(text) ?? []).join(", ") !== shown) {
    // Changed from outside (another node, undo): show the new codes.
    setText(shown)
  }
  return (
    <Input
      {...LITERAL_TEXT}
      id={id}
      value={text}
      placeholder="0"
      onChange={(e) => {
        setText(e.target.value)
        onChange(parseExitCodes(e.target.value))
      }}
      onBlur={() => {
        setText(shown)
      }}
    />
  )
}

const URL_ERROR: Record<UrlErrorCode, TranslationKey> = {
  "url-base-invalid": "workflows:decision.url.error.base",
  "url-scheme-not-allowed": "workflows:decision.url.error.scheme",
  "url-origin-changed": "workflows:decision.url.error.origin",
  "url-too-long": "workflows:decision.url.error.tooLong",
  "url-segment-invalid": "workflows:decision.url.error.segment",
}

/** The references of `texts`, in order, without repeats. */
function referencesOf(texts: string[]): string[] {
  return [...new Set(texts.flatMap((text) => templateReferences(text).references))]
}

/** `text` with each `{{ reference }}` replaced by its sample value. */
function withSamples(text: string, samples: Record<string, string>): string {
  return text.replace(/\{\{\s*([^}]+?)\s*\}\}/g, (_, reference: string) => samples[reference] ?? "")
}

export function BuildUrlEditor({ node, onChange }: InspectorProps) {
  const { t } = useTranslation()
  const [samples, setSamples] = useState<Record<string, string>>({})
  if (node.type !== "buildUrl") return null
  const set = (change: Partial<GraphNode & { type: "buildUrl" }>) => {
    onChange((n) => (n.type === "buildUrl" ? { ...n, ...change } : n))
  }
  const path = node.path ?? []
  const query = node.query ?? []
  const texts = [
    mappingText(node.base),
    ...path.map(mappingText),
    ...query.map((q) => mappingText(q.value)),
    ...(node.fragment ? [mappingText(node.fragment)] : []),
  ]
  const references = referencesOf(texts)
  const literalHost = !/\{\{/.test(mappingText(node.base)) && mappingText(node.base).trim() !== ""
  const preview = previewUrl(
    withSamples(mappingText(node.base), samples),
    node.allowHttp === true,
    path.map((p) => withSamples(mappingText(p), samples)),
    query.map((q) => [q.name, withSamples(mappingText(q.value), samples)]),
    node.fragment ? withSamples(mappingText(node.fragment), samples) : undefined,
  )
  return (
    <Section title={t("workflows:node.title.buildUrl")}>
      <Field
        label={t("workflows:decision.url.base")}
        htmlFor="url-base"
        hint={t("workflows:decision.url.baseHint", {
          example: "{{ projects.current.jira_base_url }}",
        })}
      >
        <ReferenceInput
          kind={TEXT_FIELD}
          id="url-base"
          value={mappingText(node.base)}
          fieldLabel={t("workflows:decision.url.base")}
          placeholder="{{ projects.current.jira_base_url }}"
          onChange={(text) => {
            set({ base: textMapping(text, node.base) })
          }}
        />
      </Field>
      {literalHost && (
        <p className="text-xs text-muted-foreground" role="note">
          {t("workflows:decision.url.literalBase")}
        </p>
      )}
      <div className="grid gap-1.5" role="group" aria-label={t("workflows:decision.url.path")}>
        <span className="text-xs font-medium">{t("workflows:decision.url.path")}</span>
        {path.map((segment, index) => (
          <div key={index} className="flex gap-1">
            <ReferenceInput
              kind={TEXT_FIELD}
              value={mappingText(segment)}
              aria-label={t("workflows:decision.url.segment", { number: index + 1 })}
              fieldLabel={t("workflows:decision.url.segment", { number: index + 1 })}
              onChange={(text) => {
                set({ path: path.map((p, i) => (i === index ? textMapping(text, p) : p)) })
              }}
            />
            <Button
              variant="ghost"
              size="icon"
              className="size-8"
              aria-label={t("workflows:decision.url.removeSegment", { number: index + 1 })}
              onClick={() => {
                const next = path.filter((_, i) => i !== index)
                set({ path: next.length > 0 ? next : undefined })
              }}
            >
              <X />
            </Button>
          </div>
        ))}
        <Button
          variant="outline"
          size="sm"
          className="justify-self-start"
          disabled={path.length >= MAX_URL_PARTS}
          onClick={() => {
            set({ path: [...path, { type: "template", template: "" }] })
          }}
        >
          <Plus /> {t("workflows:decision.url.addSegment")}
        </Button>
      </div>
      <div className="grid gap-1.5" role="group" aria-label={t("workflows:decision.url.query")}>
        <span className="text-xs font-medium">{t("workflows:decision.url.query")}</span>
        {query.map((parameter, index) => (
          <div key={index} className="flex gap-1">
            <Input
              {...LITERAL_TEXT}
              className="w-24 font-mono"
              aria-label={t("workflows:decision.url.queryName", { number: index + 1 })}
              aria-invalid={!validQueryName(parameter.name) || undefined}
              value={parameter.name}
              onChange={(e) => {
                const name = e.target.value
                set({ query: query.map((q, i) => (i === index ? { ...q, name } : q)) })
              }}
            />
            <ReferenceInput
              kind={TEXT_FIELD}
              value={mappingText(parameter.value)}
              aria-label={t("workflows:decision.url.queryValue", { number: index + 1 })}
              fieldLabel={t("workflows:decision.url.queryValue", { number: index + 1 })}
              onChange={(text) => {
                set({
                  query: query.map((q, i) =>
                    i === index ? { ...q, value: textMapping(text, q.value) } : q,
                  ),
                })
              }}
            />
            <Button
              variant="ghost"
              size="icon"
              className="size-8"
              aria-label={t("workflows:decision.url.removeQuery", { number: index + 1 })}
              onClick={() => {
                const next = query.filter((_, i) => i !== index)
                set({ query: next.length > 0 ? next : undefined })
              }}
            >
              <X />
            </Button>
          </div>
        ))}
        <Button
          variant="outline"
          size="sm"
          className="justify-self-start"
          disabled={query.length >= MAX_URL_PARTS}
          onClick={() => {
            set({ query: [...query, { name: "q", value: { type: "template", template: "" } }] })
          }}
        >
          <Plus /> {t("workflows:decision.url.addQuery")}
        </Button>
      </div>
      <Field label={t("workflows:decision.url.fragment")} htmlFor="url-fragment">
        <ReferenceInput
          kind={TEXT_FIELD}
          id="url-fragment"
          value={mappingText(node.fragment)}
          fieldLabel={t("workflows:decision.url.fragment")}
          onChange={(text) => {
            set({ fragment: text ? textMapping(text, node.fragment) : undefined })
          }}
        />
      </Field>
      <Toggle
        id="url-http"
        label={t("workflows:decision.url.allowHttp")}
        hint={t("workflows:decision.url.allowHttpHint")}
        checked={node.allowHttp === true}
        onChange={(allowHttp) => {
          set({ allowHttp: allowHttp || undefined })
        }}
      />
      <div
        className="grid gap-1.5 rounded-md border p-2"
        role="group"
        aria-label={t("workflows:decision.url.preview")}
      >
        <span className="text-xs font-medium">{t("workflows:decision.url.preview")}</span>
        {references.map((reference) => (
          <Field key={reference} label={reference} htmlFor={`url-sample-${reference}`}>
            <Input
              {...LITERAL_TEXT}
              id={`url-sample-${reference}`}
              aria-label={t("workflows:decision.url.sampleFor", { reference })}
              value={samples[reference] ?? ""}
              onChange={(e) => {
                const value = e.target.value
                setSamples((current) => ({ ...current, [reference]: value }))
              }}
            />
          </Field>
        ))}
        {"url" in preview ? (
          <code className="font-mono text-xs break-all" role="status">
            {preview.url}
          </code>
        ) : (
          <p className="text-xs text-destructive" role="alert">
            {t(URL_ERROR[preview.error])}
          </p>
        )}
        <p className="text-xs text-muted-foreground">{t("workflows:decision.url.previewHint")}</p>
      </div>
    </Section>
  )
}
