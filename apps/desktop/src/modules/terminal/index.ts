import { SquareTerminal } from "lucide-react"
import { lazy } from "react"

import type { FrontendModule } from "../types"
import { TerminalNotices } from "./terminal-notices"

/**
 * User interface of the `terminal` module (docs/terminal.md): the
 * Terminals page, and a notice when a key starts a session while another
 * page is on screen.
 */
export const terminalModule: FrontendModule = {
  id: "terminal",
  icon: SquareTerminal,
  pages: {
    terminals: {
      view: lazy(() => import("./terminals-page").then((m) => ({ default: m.TerminalsPage }))),
      icon: SquareTerminal,
    },
  },
  statusItems: [TerminalNotices],
  // The generated settings, and the shells that may receive values of
  // variables, added only after a warning.
  settings: lazy(() =>
    import("./terminal-settings").then((m) => ({ default: m.TerminalSettings })),
  ),
}
