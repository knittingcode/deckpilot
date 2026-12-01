import { Panel } from "@xyflow/react"
import { ChevronDown, ChevronUp, CircleAlert, CircleDashed, TriangleAlert } from "lucide-react"
import { useState } from "react"

import { Button } from "@/components/ui/button"
import { useTranslation } from "@/i18n"
import { cn } from "@/lib/utils"

import type { CanvasProblem } from "./problems"

function ProblemIcon({ problem }: { problem: CanvasProblem }) {
  if (problem.incomplete) {
    return <CircleDashed className="mt-0.5 size-3.5 shrink-0 text-muted-foreground" aria-hidden />
  }
  return problem.severity === "error" ? (
    <CircleAlert className="mt-0.5 size-3.5 shrink-0 text-destructive" aria-hidden />
  ) : (
    <TriangleAlert
      className="mt-0.5 size-3.5 shrink-0 text-amber-600 dark:text-amber-400"
      aria-hidden
    />
  )
}

/**
 * The open workflow's problems, over the canvas: a count that opens the
 * list, and in it every problem with where it is. An entry on a node or a
 * connection selects it and brings it into view.
 */
export function ProblemsPanel({
  problems,
  where,
  onShow,
}: {
  problems: CanvasProblem[]
  /** The node's or connection's name, as the list shows it. */
  where: (problem: CanvasProblem) => string | null
  onShow: (problem: CanvasProblem) => void
}) {
  const { t } = useTranslation()
  const [open, setOpen] = useState(false)
  if (problems.length === 0) return null
  const errors = problems.filter((p) => p.severity === "error" && !p.incomplete).length
  return (
    <Panel position="top-right" className="!m-2 w-72 max-w-[calc(100%-1rem)]">
      <div className="rounded-md border bg-card text-card-foreground shadow-sm">
        <Button
          variant="ghost"
          size="sm"
          className={cn(
            "w-full justify-between",
            errors > 0 ? "text-destructive" : "text-amber-700 dark:text-amber-400",
          )}
          aria-expanded={open}
          aria-controls="workflow-problems"
          onClick={() => {
            setOpen((value) => !value)
          }}
        >
          <span className="flex items-center gap-1.5">
            {errors > 0 ? <CircleAlert /> : <TriangleAlert />}
            {t("workflows:problems.count", { count: problems.length })}
          </span>
          {open ? <ChevronUp /> : <ChevronDown />}
        </Button>
        {open && (
          <ul
            id="workflow-problems"
            className="relative grid max-h-64 gap-0.5 overflow-y-auto border-t p-1"
            aria-label={t("workflows:problems.list")}
          >
            {problems.map((problem, index) => {
              const place = where(problem)
              const content = (
                <>
                  <ProblemIcon problem={problem} />
                  <span className="min-w-0">
                    {place && <span className="font-medium">{place}: </span>}
                    {problem.message}
                    {problem.hint && (
                      <span className="block text-muted-foreground">{problem.hint}</span>
                    )}
                  </span>
                </>
              )
              return (
                <li key={index}>
                  {problem.node || problem.edge ? (
                    <button
                      type="button"
                      className="flex w-full gap-1.5 rounded-sm px-2 py-1 text-left text-xs hover:bg-accent focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none"
                      onClick={() => {
                        onShow(problem)
                      }}
                    >
                      {content}
                    </button>
                  ) : (
                    <p className="flex gap-1.5 px-2 py-1 text-xs">{content}</p>
                  )}
                </li>
              )
            })}
          </ul>
        )}
      </div>
    </Panel>
  )
}
