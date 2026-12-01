import { FitAddon } from "@xterm/addon-fit"
import { Terminal } from "@xterm/xterm"
import "@xterm/xterm/css/xterm.css"
import { listen } from "@tauri-apps/api/event"
import { useEffect, useRef } from "react"

import { useTranslation } from "@/i18n"
import { api } from "@/lib/api"
import { toastFailure } from "@/lib/failure"
import type { TerminalMessage } from "@/lib/types"

import {
  NO_LINKS,
  OutputCursor,
  TERMINAL_CLOSED_EVENT,
  TERMINAL_EVENT,
  decodeOutput,
} from "./model"

/**
 * One session's terminal (xterm.js). It attaches to the session while it
 * is on screen and detaches when it goes; the program runs on either way.
 * What the user types goes to the program in order, one request at a
 * time. Nothing the program prints reaches outside the widget: the agent
 * removed every sequence that could (clipboard, titles, links), and the
 * widget's title, bell and link handlers are not connected.
 */
export function TerminalView({
  session,
  running,
  onEcho,
}: {
  session: number
  running: boolean
  /** Whether the terminal echoes typing, as the last output said. */
  onEcho: (echo: boolean | undefined) => void
}) {
  const { t } = useTranslation()
  const host = useRef<HTMLDivElement>(null)
  const runningRef = useRef(running)
  const echoRef = useRef(onEcho)
  useEffect(() => {
    runningRef.current = running
    echoRef.current = onEcho
  })

  useEffect(() => {
    const element = host.current
    if (!element) return
    let disposed = false
    const terminal = new Terminal({
      cursorBlink: true,
      scrollback: 5000,
      fontFamily: "ui-monospace, SFMono-Regular, Menlo, Consolas, monospace",
      fontSize: 13,
      // Links are never opened from program output: activating one does
      // nothing (xterm's default handler, used when this is null, asks
      // and then opens the link). `windowOptions` stays at its default
      // (all off): window operations and reports that pass the agent's
      // filter (`CSI … t`) do nothing (docs/terminal.md).
      linkHandler: NO_LINKS,
    })
    const fit = new FitAddon()
    terminal.loadAddon(fit)
    terminal.open(element)
    const cursor = new OutputCursor()

    // Typing, in order: what arrives while a request is under way is sent
    // with the next one.
    let queued = ""
    let sending = false
    const flush = async () => {
      if (sending || !queued) return
      sending = true
      const data = queued
      queued = ""
      try {
        await api.terminalInput(session, data)
      } catch (error) {
        if (!disposed) toastFailure(t("workspace:terminal.inputFailed"), error)
      } finally {
        sending = false
        if (queued && !disposed) void flush()
      }
    }
    const typing = terminal.onData((data) => {
      if (!runningRef.current) return
      queued += data
      void flush()
    })
    const resizing = terminal.onResize(({ cols, rows }) => {
      if (runningRef.current) void api.terminalResize(session, { cols, rows }).catch(() => {})
    })

    const fitToHost = () => {
      try {
        fit.fit()
      } catch {
        // Not laid out yet.
      }
    }
    const observer = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(fitToHost)
    observer?.observe(element)
    fitToHost()

    const attach = () => {
      api.terminalAttach(session).catch((error: unknown) => {
        if (!disposed) toastFailure(t("workspace:terminal.loadFailed"), error)
      })
    }
    const output = listen<TerminalMessage>(TERMINAL_EVENT, ({ payload }) => {
      if (disposed || payload.session !== session || payload.type !== "output") return
      const { bytes, dropped } = cursor.accept(payload.offset, decodeOutput(payload.data))
      if (dropped) terminal.write(`\r\n${t("workspace:terminal.outputDropped")}\r\n`)
      if (bytes.length > 0) terminal.write(bytes)
      echoRef.current(payload.echo)
    })
    const closed = listen(TERMINAL_CLOSED_EVENT, () => {
      if (!disposed) attach()
    })
    // A reload or a closed window does not unmount: detach then too, so
    // the agent stops sending output nobody shows.
    const unload = () => {
      void api.terminalDetach(session).catch(() => {})
    }
    window.addEventListener("beforeunload", unload)
    // Listening first, so nothing sent right after the attach is missed.
    void Promise.all([output, closed]).then(() => {
      if (!disposed) attach()
    })

    return () => {
      disposed = true
      window.removeEventListener("beforeunload", unload)
      observer?.disconnect()
      typing.dispose()
      resizing.dispose()
      void output.then((unlisten) => {
        unlisten()
      })
      void closed.then((unlisten) => {
        unlisten()
      })
      void api.terminalDetach(session).catch(() => {})
      terminal.dispose()
    }
  }, [session, t])

  return (
    <div
      ref={host}
      data-testid="terminal-view"
      className="min-h-0 flex-1 overflow-hidden rounded-md border bg-black p-1"
    />
  )
}
