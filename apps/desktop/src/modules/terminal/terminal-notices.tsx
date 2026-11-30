import { listen } from "@tauri-apps/api/event"
import { useEffect, useRef } from "react"
import { toast } from "sonner"

import { useTranslation } from "@/i18n"
import { useAppContext } from "@/lib/app-context"
import type { TerminalSession } from "@/lib/types"

import { TERMINALS_EVENT, startedByKeys } from "./model"

/** The Terminals page in navigation (`<module>/<page>`). */
export const TERMINALS_PAGE = "terminal/terminals"

/**
 * Says so when a key starts a terminal session (`terminal.run`), with a way
 * to the Terminals page: the program may be waiting for an answer. Mounted
 * with the main window's status bar while the module is enabled; it shows
 * nothing of its own.
 */
export function TerminalNotices() {
  const { t } = useTranslation()
  const { navigate } = useAppContext()
  const known = useRef<TerminalSession[]>([])

  useEffect(() => {
    let cancelled = false
    const stop = listen<TerminalSession[]>(TERMINALS_EVENT, ({ payload }) => {
      if (cancelled) return
      for (const session of startedByKeys(known.current, payload)) {
        toast(t("workspace:terminal.started", { title: session.title }), {
          id: `terminal-${session.id}`,
          action: {
            label: t("workspace:terminal.open"),
            onClick: () => {
              navigate(TERMINALS_PAGE)
            },
          },
        })
      }
      known.current = payload
    })
    return () => {
      cancelled = true
      void stop.then((unlisten) => {
        unlisten()
      })
    }
  }, [navigate, t])
  return null
}
