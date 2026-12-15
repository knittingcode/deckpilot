import {
  ArrowRightLeft,
  BellRing,
  CircleHelp,
  GitBranch,
  Hourglass,
  Link,
  ListChecks,
  ListFilter,
  LogOut,
  Merge,
  OctagonX,
  Plus,
  Repeat,
  Search,
  Split,
  SquareTerminal,
  Terminal,
  Timer,
  Variable,
  Workflow as WorkflowIcon,
} from "lucide-react"
import { useState } from "react"

import { ActionIcon } from "@/components/action-icon"
import { Button } from "@/components/ui/button"
import { Input } from "@/components/ui/input"
import { useTranslation } from "@/i18n"
import type { ActionType } from "@/lib/types"

import { type CatalogEntry, type CatalogGroup, DRAG_TYPE, searchCatalog } from "./catalog"
import { actionTypeDescription, actionTypeName } from "@/lib/system-actions"

const FLOW_ICONS: Record<string, typeof GitBranch> = {
  condition: GitBranch,
  parallel: Split,
  join: Merge,
  loop: Repeat,
  delay: Timer,
  stop: OctagonX,
  call: WorkflowIcon,
  output: LogOut,
  setVariable: Variable,
  question: CircleHelp,
  checklist: ListChecks,
  wait: Hourglass,
  dynamicChoice: ListFilter,
  command: SquareTerminal,
  terminal: Terminal,
  buildUrl: Link,
  waitEvent: BellRing,
  transition: ArrowRightLeft,
}

function EntryIcon({ entry }: { entry: CatalogEntry }) {
  if (entry.kind.type !== "action") {
    const Icon = FLOW_ICONS[entry.kind.type] ?? GitBranch
    return <Icon className="size-4" aria-hidden />
  }
  return <ActionIcon name={entry.icon} className="size-4" />
}

/**
 * Searchable list of nodes. Entries are dragged onto the canvas or added
 * with a click (after the selected node).
 */
export function CatalogPanel({
  groups,
  onAdd,
  onCreateAction,
}: {
  groups: CatalogGroup[]
  onAdd: (entry: CatalogEntry) => void
  onCreateAction: (type: ActionType) => void
}) {
  const { t } = useTranslation()
  const [query, setQuery] = useState("")
  const visible = searchCatalog(groups, query)
  return (
    <div className="flex min-h-0 flex-col">
      <div className="relative border-b p-2">
        <Search className="pointer-events-none absolute top-1/2 left-4 size-3.5 -translate-y-1/2 text-muted-foreground" />
        <Input
          value={query}
          onChange={(e) => {
            setQuery(e.target.value)
          }}
          placeholder={t("workflows:catalog.search")}
          aria-label={t("workflows:catalog.search")}
          className="h-8 pl-7 text-sm"
        />
      </div>
      <div
        className="relative min-h-0 flex-1 overflow-y-auto p-2"
        role="list"
        aria-label={t("workflows:catalog.list")}
      >
        {visible.length === 0 && (
          <p className="px-2 py-6 text-center text-xs text-muted-foreground">
            {t("workflows:catalog.empty")}
          </p>
        )}
        {visible.map((group) => (
          <section key={group.id} className="mb-3 grid gap-0.5">
            <h3 className="px-2 pb-1 text-[0.6875rem] font-medium tracking-wide text-muted-foreground uppercase">
              {group.title}
            </h3>
            {group.entries.map((entry) =>
              entry.unavailable ? (
                // A plugin action that cannot run now: shown, not placed.
                <button
                  key={entry.key}
                  type="button"
                  role="listitem"
                  disabled
                  className="flex cursor-not-allowed items-center gap-2 rounded-md px-2 py-1.5 text-left opacity-60"
                  title={t("workflows:catalog.unavailableEntry", {
                    title: entry.title,
                    reason: entry.unavailable,
                  })}
                >
                  <span className="flex size-6 shrink-0 items-center justify-center rounded bg-muted text-muted-foreground">
                    <EntryIcon entry={entry} />
                  </span>
                  <span className="grid min-w-0">
                    <span className="truncate text-sm">{entry.title}</span>
                    {/* The reason in full (two lines, then the tooltip): never cut to one. */}
                    <span className="line-clamp-2 text-xs break-words text-muted-foreground">
                      {t("workflows:catalog.unavailable", { reason: entry.unavailable })}
                    </span>
                  </span>
                </button>
              ) : (
                <button
                  key={entry.key}
                  type="button"
                  role="listitem"
                  draggable
                  onDragStart={(event) => {
                    event.dataTransfer.setData(DRAG_TYPE, entry.key)
                    event.dataTransfer.effectAllowed = "copy"
                  }}
                  onClick={() => {
                    onAdd(entry)
                  }}
                  className="flex cursor-grab items-center gap-2 rounded-md px-2 py-1.5 text-left hover:bg-accent focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none active:cursor-grabbing"
                  title={
                    entry.description
                      ? `${entry.description}\n${t("workflows:catalog.addHint", { title: entry.title })}`
                      : t("workflows:catalog.addHint", { title: entry.title })
                  }
                >
                  <span className="flex size-6 shrink-0 items-center justify-center rounded bg-muted text-muted-foreground">
                    <EntryIcon entry={entry} />
                  </span>
                  <span className="grid min-w-0">
                    <span className="truncate text-sm">{entry.title}</span>
                    <span
                      className="line-clamp-2 text-xs break-words text-muted-foreground"
                      data-slot="catalog-description"
                    >
                      {entry.description}
                    </span>
                  </span>
                </button>
              ),
            )}
            {group.types.length > 0 && (
              <div className="mt-0.5 flex flex-wrap gap-1 px-2">
                {group.types.map((type) => (
                  <Button
                    key={type.id}
                    variant="ghost"
                    size="sm"
                    className="h-6 px-1.5 text-xs text-muted-foreground"
                    title={actionTypeDescription(type)}
                    onClick={() => {
                      onCreateAction(type)
                    }}
                  >
                    <Plus className="size-3" />
                    {group.typeNames?.get(type.id) ?? actionTypeName(type)}
                  </Button>
                ))}
              </div>
            )}
            {group.unavailableTypes && group.unavailableTypes.length > 0 && (
              <div className="mt-0.5 grid gap-0.5 px-2">
                <div className="flex flex-wrap gap-1">
                  {group.unavailableTypes.map(({ type, reason }) => (
                    <Button
                      key={type.id}
                      variant="ghost"
                      size="sm"
                      disabled
                      className="h-6 px-1.5 text-xs text-muted-foreground"
                      title={t("workflows:catalog.unavailable", { reason })}
                    >
                      <Plus className="size-3" />
                      {group.typeNames?.get(type.id) ?? actionTypeName(type)}
                    </Button>
                  ))}
                </div>
                <p className="text-xs text-muted-foreground">
                  {t("workflows:catalog.unavailable", {
                    reason: [...new Set(group.unavailableTypes.map((u) => u.reason))].join("; "),
                  })}
                </p>
              </div>
            )}
          </section>
        ))}
      </div>
    </div>
  )
}
