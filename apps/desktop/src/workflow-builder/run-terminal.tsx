import { SquareTerminal } from "lucide-react"

import { Button } from "@/components/ui/button"
import { useTranslation } from "@/i18n"
import { useAppContext } from "@/lib/app-context"
import { requestTerminalSession } from "@/modules/terminal/model"
import { TERMINALS_PAGE } from "@/modules/terminal/terminal-notices"

import { useTerminalSessionsAvailable } from "./run-interaction-model"

/**
 * Opens the Terminals page on a terminal session of a run. Nothing where
 * terminal sessions do not work (Windows: the module is not supported) or
 * the Terminal module is off.
 */
export function OpenTerminalButton({ session, label }: { session: number; label?: string }) {
  const { t } = useTranslation()
  const { navigate } = useAppContext()
  if (!useTerminalSessionsAvailable()) return null
  return (
    <Button
      variant="outline"
      size="sm"
      onClick={() => {
        requestTerminalSession(session)
        navigate(TERMINALS_PAGE)
      }}
    >
      <SquareTerminal className="size-3.5" aria-hidden />
      {label ?? t("runs:view.openTerminal")}
    </Button>
  )
}
