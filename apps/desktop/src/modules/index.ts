import { Box, FolderKanban, Puzzle, type LucideIcon } from "lucide-react"

import type { ToolbarContext } from "@/lib/toolbar-context"
import type { ModuleInfo } from "@/lib/types"

import { httpModule } from "./http"
import { terminalModule } from "./terminal"
import type { FrontendModule } from "./types"
import { workSessionModule } from "./work-session"
import { compareText } from "@/i18n/format"

/**
 * Every module with a user interface. Modules without one need no entry.
 * The Projects screen, status item and card are not a module's: the
 * `deckpilot.projects` plugin activates them (`./host-views.ts`).
 */
const FRONTEND_MODULES: FrontendModule[] = [httpModule, workSessionModule, terminalModule]

/** Page id used in navigation for a module page, e.g. `http/requests`. */
export type ModulePageId = `${string}/${string}`

export function modulePageId(module: string, page: string): ModulePageId {
  return `${module}/${page}`
}

export interface ModuleNavItem {
  id: ModulePageId
  label: string
  icon: LucideIcon
  module: string
}

function frontend(id: string) {
  return FRONTEND_MODULES.find((m) => m.id === id)
}

/** Navigation entries of enabled modules, in the order their manifests declare. */
export function moduleNavigation(modules: ModuleInfo[]): ModuleNavItem[] {
  return modules
    .filter((m) => m.enabled)
    .flatMap((m) =>
      m.pages.filter((page) => frontend(m.id)?.pages[page.id]).map((page) => ({ module: m, page })),
    )
    .sort((a, b) => a.page.order - b.page.order || a.module.id.localeCompare(b.module.id))
    .map(({ module, page }) => ({
      id: modulePageId(module.id, page.id),
      label: page.title,
      icon: frontend(module.id)?.pages[page.id]?.icon ?? Box,
      module: module.id,
    }))
}

/** Views of every module page, keyed by navigation id. */
export const MODULE_VIEWS: Record<string, FrontendModule["pages"][string]["view"]> =
  Object.fromEntries(
    FRONTEND_MODULES.flatMap((m) =>
      Object.entries(m.pages).map(([page, { view }]) => [modulePageId(m.id, page), view]),
    ),
  )

/** Which toolbar selectors a module page shows; `none` unless it says. */
export function modulePageContext(id: string): ToolbarContext {
  const [moduleId, pageId] = id.split("/")
  const page = pageId ? frontend(moduleId ?? "")?.pages[pageId] : undefined
  return page?.context ?? "none"
}

/** Whether a module page exists and its module is enabled. */
export function isModulePageAvailable(modules: ModuleInfo[], id: string): boolean {
  const [moduleId, pageId] = id.split("/")
  const module = modules.find((m) => m.id === moduleId && m.enabled)
  return Boolean(module?.pages.some((p) => p.id === pageId) && id in MODULE_VIEWS)
}

/** The view of a module window, by identifier. */
export function moduleWindowView(id: string) {
  const module = FRONTEND_MODULES.find((m) => id.startsWith(`${m.id}.`))
  return module?.windows?.[id] ?? null
}

/** Identifier of a module's settings page: `module:<module id>`. */
export function moduleSettingsId(module: string) {
  return `module:${module}`
}

/** Icons of modules without a frontend entry of their own. */
const MODULE_ICONS: Partial<Record<string, LucideIcon>> = { projects: FolderKanban }

/** The icon of a module in the settings. */
export function moduleIcon(module: string): LucideIcon {
  return frontend(module)?.icon ?? MODULE_ICONS[module] ?? Puzzle
}

export interface ModuleSettingsPage {
  id: string
  module: ModuleInfo
  icon: LucideIcon
  /** The module's own view; `null`: generated from its manifest settings. */
  view: FrontendModule["settings"] | null
}

/**
 * Settings pages of enabled modules: their own view, or one generated from
 * the settings their manifest declares. Modules without either have none.
 */
export function moduleSettingsPages(modules: ModuleInfo[]): ModuleSettingsPage[] {
  return modules
    .filter((m) => m.enabled && m.supported && (m.config.length > 0 || frontend(m.id)?.settings))
    .sort((a, b) => compareText(a.name, b.name))
    .map((module) => ({
      id: moduleSettingsId(module.id),
      module,
      icon: moduleIcon(module.id),
      view: frontend(module.id)?.settings ?? null,
    }))
}

/** Status bar components of enabled modules that run on this system. */
export function moduleStatusItems(modules: ModuleInfo[]) {
  return modules
    .filter((m) => m.enabled && m.supported)
    .flatMap((m) =>
      (frontend(m.id)?.statusItems ?? []).map((component, i) => ({
        key: `${m.id}:${i}`,
        component,
      })),
    )
}
