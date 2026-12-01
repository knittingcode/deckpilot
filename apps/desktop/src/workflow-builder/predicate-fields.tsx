import { Input } from "@/components/ui/input"
import { PROJECTS_PLUGIN, useIsPluginActive } from "@/lib/plugin-features"
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select"
import { type TranslationKey, useTranslation } from "@/i18n"
import type { GraphPredicate, Project, WorkflowGraph } from "@/lib/types"

import type { Lookup } from "./describe"
import { upstream } from "./graph"
import { Field } from "./inspector-fields"
import { type OutputOption, outputOptions } from "./mapping"
import { OutputSelect } from "./mapping-editor"

const PREDICATES: { value: GraphPredicate["type"]; label: TranslationKey }[] = [
  { value: "succeeded", label: "workflows:inspector.condition.succeeded" },
  { value: "equals", label: "workflows:inspector.condition.equals" },
  { value: "notEmpty", label: "workflows:inspector.condition.notEmpty" },
  { value: "activeProject", label: "workflows:inspector.condition.activeProject" },
]

/**
 * What a predicate tests (a Condition node, a conditional checklist item):
 * its kind and the earlier node, output, value or project it reads.
 */
export function PredicateFields({
  idPrefix,
  graph,
  nodeId,
  lookup,
  projects,
  predicate,
  onChange: set,
}: {
  idPrefix: string
  graph: WorkflowGraph
  nodeId: string
  lookup: Lookup
  projects: Project[]
  predicate: GraphPredicate
  onChange: (predicate: GraphPredicate) => void
}) {
  const { t } = useTranslation()
  const projectsActive = useIsPluginActive(PROJECTS_PLUGIN)
  const outputs = outputOptions(graph, nodeId, lookup)
  const earlier = upstream(graph, nodeId)
  // "Active project is …" comes with the Projects plugin; a predicate that
  // has it keeps it (shown) while the plugin is off.
  const predicates = PREDICATES.filter(
    (p) => projectsActive || p.value !== "activeProject" || predicate.type === "activeProject",
  )
  const defaults = (type: GraphPredicate["type"]): GraphPredicate | null =>
    defaultPredicate(type, outputs, earlier, projects)
  return (
    <>
      <Field label={t("workflows:inspector.condition.check")} htmlFor={`${idPrefix}-type`}>
        <Select
          value={predicate.type}
          onValueChange={(type) => {
            const next = defaults(type as GraphPredicate["type"])
            if (next) set(next)
          }}
        >
          <SelectTrigger id={`${idPrefix}-type`} className="w-full">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {predicates.map((p) => (
              <SelectItem key={p.value} value={p.value} disabled={defaults(p.value) === null}>
                {t(p.label)}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      </Field>
      {predicate.type === "succeeded" && (
        <Field label={t("workflows:inspector.condition.node")} htmlFor={`${idPrefix}-node`}>
          <Select
            value={predicate.node}
            onValueChange={(id) => {
              set({ type: "succeeded", node: id })
            }}
          >
            <SelectTrigger id={`${idPrefix}-node`} className="w-full">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {[...new Set([...earlier, predicate.node])].map((id) => (
                <SelectItem key={id} value={id}>
                  {graph.nodes.find((n) => n.id === id)?.label || id}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </Field>
      )}
      {(predicate.type === "equals" || predicate.type === "notEmpty") && (
        <Field label={t("workflows:inspector.condition.output")} htmlFor={`${idPrefix}-reference`}>
          <OutputSelect
            id={`${idPrefix}-reference`}
            value={predicate.reference}
            options={outputs}
            onChange={(reference) => {
              set({ ...predicate, reference })
            }}
          />
        </Field>
      )}
      {predicate.type === "equals" && (
        <Field label={t("workflows:inspector.value")} htmlFor={`${idPrefix}-value`}>
          <Input
            id={`${idPrefix}-value`}
            value={predicate.value}
            onChange={(e) => {
              set({ ...predicate, value: e.target.value })
            }}
          />
        </Field>
      )}
      {predicate.type === "activeProject" && (
        <Field label={t("workflows:inspector.condition.project")} htmlFor={`${idPrefix}-project`}>
          <Select
            value={predicate.key || undefined}
            onValueChange={(key) => {
              set({ type: "activeProject", key })
            }}
          >
            <SelectTrigger id={`${idPrefix}-project`} className="w-full">
              <SelectValue placeholder={t("workflows:inspector.condition.chooseProject")} />
            </SelectTrigger>
            <SelectContent>
              {projects.map((p) => (
                <SelectItem key={p.id} value={p.key}>
                  {p.key} · {p.name}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </Field>
      )}
    </>
  )
}

/** A predicate of `type` with sensible first values, or `null` when nothing fits. */
export function defaultPredicate(
  type: GraphPredicate["type"],
  outputs: OutputOption[],
  earlier: string[],
  projects: Project[],
): GraphPredicate | null {
  const reference = outputs[0]?.reference
  switch (type) {
    case "succeeded":
      return { type, node: earlier.at(-1) ?? "start" }
    case "equals":
      return reference ? { type, reference, value: "" } : null
    case "notEmpty":
      return reference ? { type, reference } : null
    case "activeProject":
      return { type, key: projects[0]?.key ?? "" }
  }
}
