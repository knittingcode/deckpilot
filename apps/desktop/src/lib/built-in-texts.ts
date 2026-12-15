// The texts of the modules built into DeckPilot (crates/deckpilot-modules)
// in the window's language: their names, descriptions, pages, settings and
// action types, which their manifests give in English only (docs/i18n.md,
// "Built-in modules"). Looked up by stable id; English, and anything
// without a translation, is the manifest's own text, so a manifest that
// changes is never shown stale in English. Plugins translate their own
// texts (docs/i18n.md, "Plugin localization") and are never looked up here.

import { type TranslationKey, i18n } from "@/i18n"
import type { ModuleInfo, ParameterSpec } from "@/lib/types"

/** The ids of the built-in modules (`deckpilot_modules::builtin`). */
const BUILT_IN_MODULES: ReadonlySet<string> = new Set([
  "deck",
  "general",
  "http",
  "key-effects",
  "notifications",
  "system",
  "terminal",
  "work-session",
])

/**
 * `key`'s text in the window's language, or `fallback`, the manifest's
 * English: in English, when not translated, and when the catalog's English
 * is not the manifest's (a manifest changed and its translation did not:
 * tests/locale_catalog.rs in crates/deckpilot-modules fails CI on it).
 */
function text(key: TranslationKey, fallback: string): string {
  if (i18n.resolvedLanguage === "en") return fallback
  if (i18n.t(key, { lng: "en", defaultValue: "" }) !== fallback) return fallback
  return i18n.t(key, { defaultValue: fallback })
}

/** Whether `module` is one of DeckPilot's own (not a plugin's). */
export function isBuiltInModule(module: Pick<ModuleInfo, "id" | "plugin">): boolean {
  return module.plugin === undefined && BUILT_IN_MODULES.has(module.id)
}

/** Whether the action type `id` is a built-in module's (`deck.next-page`). */
function isBuiltInType(id: string): boolean {
  const dot = id.indexOf(".")
  return dot > 0 && BUILT_IN_MODULES.has(id.slice(0, dot))
}

const typeKey = (id: string, field: "name" | "description") =>
  `actions:builtInTypes.${id.replaceAll(".", "_")}.${field}` as TranslationKey

/**
 * The name or description of the action type `id` in the window's
 * language when it is a built-in module's; else `fallback`, its own.
 */
export function builtInTypeText(id: string, field: "name" | "description", fallback: string) {
  return isBuiltInType(id) ? text(typeKey(id, field), fallback) : fallback
}

/**
 * The English (manifest) name of the action type `type` as the catalog
 * holds it, for finding a type by its English name in any language.
 */
export function builtInTypeEnglishName(type: { id: string; name: string }): string {
  return isBuiltInType(type.id)
    ? i18n.t(typeKey(type.id, "name"), { lng: "en", defaultValue: type.name })
    : type.name
}

const moduleKey = (module: string, path: string) =>
  `settings:builtInModules.${module}.${path}` as TranslationKey

function localizedConfig(module: string, spec: ParameterSpec): ParameterSpec {
  const label = text(moduleKey(module, `config.${spec.key}.label`), spec.label)
  const description = spec.description
    ? text(moduleKey(module, `config.${spec.key}.description`), spec.description)
    : spec.description
  return { ...spec, label, ...(description === undefined ? {} : { description }) }
}

/**
 * `modules` with the texts of the built-in ones in the window's language:
 * name, description, page titles, settings and action types. Plugin
 * modules, and anything not translated, stay as they are.
 */
export function localizeModules(modules: ModuleInfo[]): ModuleInfo[] {
  if (i18n.resolvedLanguage === "en") return modules
  return modules.map((module) => {
    if (!isBuiltInModule(module)) return module
    const id = module.id
    return {
      ...module,
      name: text(moduleKey(id, "name"), module.name),
      description: text(moduleKey(id, "description"), module.description),
      pages: module.pages.map((page) => ({
        ...page,
        title: text(moduleKey(id, `pages.${page.id}`), page.title),
      })),
      config: module.config.map((spec) => localizedConfig(id, spec)),
      actionTypes: module.actionTypes.map((type) => ({
        ...type,
        name: builtInTypeText(type.id, "name", type.name),
        description: builtInTypeText(type.id, "description", type.description),
      })),
    }
  })
}
