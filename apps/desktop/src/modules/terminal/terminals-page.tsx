import { Plus, SquareTerminal } from "lucide-react"
import { listen } from "@tauri-apps/api/event"
import { type SyntheticEvent, useCallback, useEffect, useMemo, useRef, useState } from "react"

import { EmptyState, ErrorNotice, Loading, Page } from "@/components/page"
import { InlineStatus, type StatusTone } from "@/components/settings-layout"
import { Alert, AlertDescription } from "@/components/ui/alert"
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "@/components/ui/alert-dialog"
import { Button } from "@/components/ui/button"
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog"
import { Input } from "@/components/ui/input"
import { Label } from "@/components/ui/label"
import { Textarea } from "@/components/ui/textarea"
import { useTranslation } from "@/i18n"
import { api } from "@/lib/api"
import { errorCode } from "@/lib/backend-error"
import { failureMessage, toastFailure } from "@/lib/failure"
import { useAppContext } from "@/lib/app-context"
import type { TerminalProgram, TerminalSession } from "@/lib/types"
import { cn } from "@/lib/utils"
import { formatArgv } from "@/lib/variables"
import { LITERAL_TEXT } from "@/lib/literal-text"

import {
  type SessionState,
  type StartForm,
  TERMINALS_EVENT,
  TERMINAL_MODULE,
  newestFirst,
  refusalReason,
  sessionState,
  startOf,
  startedByKeys,
  withAllowed,
  takeRequestedSession,
} from "./model"
import { TerminalView } from "./terminal-view"

type Load =
  | { status: "loading" }
  | { status: "tooOld" }
  | { status: "error"; error: string }
  | { status: "ready"; sessions: TerminalSession[] }

const TONE: Record<SessionState["kind"], StatusTone> = {
  running: "positive",
  exited: "neutral",
  signal: "warning",
  terminated: "neutral",
  ended: "neutral",
}

function useOriginText() {
  const { t } = useTranslation()
  return (origin: TerminalSession["origin"]) => {
    switch (origin) {
      case "app":
        return t("workspace:terminal.origin.app")
      case "action":
        return t("workspace:terminal.origin.action")
      case "other":
        return t("workspace:terminal.origin.other")
    }
  }
}

function useStateText() {
  const { t } = useTranslation()
  return (state: SessionState) => {
    switch (state.kind) {
      case "running":
        return t("workspace:terminal.state.running")
      case "exited":
        return t("workspace:terminal.state.exited", { code: state.code })
      case "signal":
        return t("workspace:terminal.state.signal", { signal: state.signal })
      case "terminated":
        return t("workspace:terminal.state.terminated")
      case "ended":
        return t("workspace:terminal.state.ended")
    }
  }
}

/**
 * Terminals (docs/terminal.md): the sessions the agent runs, one on screen
 * at a time. A session belongs to the agent: leaving the page, choosing
 * another session or closing the window only hides it; Stop ends it.
 */
export function TerminalsPage() {
  const { t } = useTranslation()
  const { modules } = useAppContext()
  // The module says where sessions work (not on Windows until sessions
  // are turned on there).
  const unavailable = modules.find((m) => m.id === TERMINAL_MODULE)?.supported === false
  const [load, setLoad] = useState<Load>({ status: "loading" })
  const [selected, setSelected] = useState<number | null>(null)
  const [starting, setStarting] = useState(false)
  const known = useRef<TerminalSession[] | null>(null)

  const show = useCallback((sessions: TerminalSession[]) => {
    const previous = known.current
    known.current = sessions
    setLoad({ status: "ready", sessions })
    const requested = takeRequestedSession(sessions)
    setSelected((current) => {
      // Another view (a workflow run) asked for this one.
      if (requested !== null) return requested
      // A key just started one: it is what the user wants to answer.
      const fromKey = previous ? startedByKeys(previous, sessions)[0] : undefined
      if (fromKey) return fromKey.id
      if (current !== null && sessions.some((s) => s.id === current)) return current
      return newestFirst(sessions)[0]?.id ?? null
    })
  }, [])

  useEffect(() => {
    let cancelled = false
    api.terminalList().then(
      (sessions) => {
        if (!cancelled) show(sessions)
      },
      (error: unknown) => {
        if (cancelled) return
        setLoad(
          errorCode(error) === "invalid.terminalAgentTooOld"
            ? { status: "tooOld" }
            : {
                status: "error",
                error: failureMessage(
                  t("workspace:terminal.loadFailed"),
                  error,
                  t("workspace:terminal.checkAgent"),
                ),
              },
        )
      },
    )
    const stop = listen<TerminalSession[]>(TERMINALS_EVENT, ({ payload }) => {
      if (!cancelled) show(payload)
    })
    return () => {
      cancelled = true
      void stop.then((unlisten) => {
        unlisten()
      })
    }
  }, [show, t])

  const actions = useMemo(
    () => [
      {
        id: "terminal.new",
        label: t("workspace:terminal.new"),
        icon: Plus,
        placement: "primary" as const,
        disabled: load.status !== "ready" || unavailable,
        onSelect: () => {
          setStarting(true)
        },
      },
    ],
    [load.status, t, unavailable],
  )

  return (
    <Page
      title={t("workspace:terminal.page.title")}
      description={t("workspace:terminal.page.description")}
      actions={actions}
    >
      {unavailable && (
        <Alert>
          <AlertDescription>{t("workspace:terminal.unavailable")}</AlertDescription>
        </Alert>
      )}
      {load.status === "loading" && <Loading />}
      {load.status === "tooOld" && <ErrorNotice error={t("workspace:terminal.tooOld")} />}
      {load.status === "error" && <ErrorNotice error={load.error} />}
      {load.status === "ready" && (
        <Sessions sessions={load.sessions} selected={selected} onSelect={setSelected} />
      )}
      <StartDialog
        open={starting}
        onOpenChange={setStarting}
        onStarted={(session) => {
          setSelected(session.id)
        }}
      />
    </Page>
  )
}

function Sessions({
  sessions,
  selected,
  onSelect,
}: {
  sessions: TerminalSession[]
  selected: number | null
  onSelect: (id: number) => void
}) {
  const { t } = useTranslation()
  const stateText = useStateText()
  const originText = useOriginText()
  if (sessions.length === 0) {
    return (
      <EmptyState title={t("workspace:terminal.empty")}>
        {t("workspace:terminal.emptyBody")}
      </EmptyState>
    )
  }
  const current = sessions.find((s) => s.id === selected)
  return (
    <div className="flex min-h-[28rem] flex-1 gap-4">
      <nav aria-label={t("workspace:terminal.list")} className="w-56 shrink-0">
        <ul className="divide-y">
          {newestFirst(sessions).map((session) => {
            const state = sessionState(session)
            return (
              <li key={session.id}>
                <button
                  type="button"
                  aria-current={session.id === selected ? "true" : undefined}
                  className={cn(
                    "flex w-full flex-col items-start gap-0.5 rounded-md px-2 py-2 text-left text-sm hover:bg-accent",
                    session.id === selected && "bg-accent",
                  )}
                  onClick={() => {
                    onSelect(session.id)
                  }}
                >
                  <span className="flex items-center gap-1.5 font-medium">
                    <SquareTerminal className="size-3.5" aria-hidden />
                    {session.title}
                  </span>
                  <InlineStatus tone={TONE[state.kind]}>{stateText(state)}</InlineStatus>
                  <span className="text-caption text-muted-foreground">
                    {originText(session.origin)}
                  </span>
                </button>
              </li>
            )
          })}
        </ul>
      </nav>
      {current ? (
        <SessionPanel key={current.id} session={current} />
      ) : (
        <p className="text-sm text-muted-foreground">{t("workspace:terminal.choose")}</p>
      )}
    </div>
  )
}

function SessionPanel({ session }: { session: TerminalSession }) {
  const { t } = useTranslation()
  const stateText = useStateText()
  const state = sessionState(session)
  const running = state.kind === "running"
  const [echo, setEcho] = useState<boolean | undefined>(undefined)
  const [confirmStop, setConfirmStop] = useState(false)

  const interrupt = () => {
    api.terminalInterrupt(session.id).catch((error: unknown) => {
      toastFailure(t("workspace:terminal.interruptFailed"), error)
    })
  }
  const terminate = () => {
    api.terminalTerminate(session.id).catch((error: unknown) => {
      toastFailure(t("workspace:terminal.terminateFailed"), error)
    })
  }
  const close = () => {
    api.terminalClose(session.id).catch((error: unknown) => {
      toastFailure(t("workspace:terminal.closeFailed"), error)
    })
  }

  return (
    <section aria-label={session.title} className="flex min-w-0 flex-1 flex-col gap-3">
      <header className="flex flex-wrap items-center gap-3">
        <div className="min-w-0 flex-1">
          <h2 className="truncate font-medium">{session.title}</h2>
          <p className="truncate font-mono text-caption text-muted-foreground">
            {/* What runs, as the agent started it: values of variables
                resolved, each argument whole (quoted when it has a space).
                A sensitive value never becomes an argument. */}
            {formatArgv([session.program, ...session.args])}
          </p>
        </div>
        <InlineStatus tone={TONE[state.kind]}>{stateText(state)}</InlineStatus>
        {running ? (
          <>
            <Button variant="outline" size="sm" onClick={interrupt}>
              {t("workspace:terminal.interrupt")}
            </Button>
            <Button
              variant="destructive"
              size="sm"
              onClick={() => {
                setConfirmStop(true)
              }}
            >
              {t("workspace:terminal.terminate")}
            </Button>
          </>
        ) : (
          <Button variant="outline" size="sm" onClick={close}>
            {t("workspace:terminal.close")}
          </Button>
        )}
      </header>
      <TerminalView session={session.id} running={running} onEcho={setEcho} />
      {running && <SecureInput session={session.id} prompting={echo === false} />}
      <p className="text-caption text-muted-foreground">{t("workspace:terminal.keepsRunning")}</p>
      <AlertDialog open={confirmStop} onOpenChange={setConfirmStop}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>
              {t("workspace:terminal.terminateTitle", { title: session.title })}
            </AlertDialogTitle>
            <AlertDialogDescription>
              {t("workspace:terminal.terminateDescription")}
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>{t("workspace:terminal.cancel")}</AlertDialogCancel>
            <AlertDialogAction onClick={terminate}>
              {t("workspace:terminal.terminate")}
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </section>
  )
}

/**
 * The secure field: a password goes to the program followed by Enter and
 * is cleared at once; it is never shown, and the agent never logs or keeps
 * it. While the program shows typing, the agent refuses it, and the field
 * says why.
 */
function SecureInput({ session, prompting }: { session: number; prompting: boolean }) {
  const { t } = useTranslation()
  const [value, setValue] = useState("")
  const [refusal, setRefusal] = useState<"echoOn" | "echoUnknown" | null>(null)
  const [busy, setBusy] = useState(false)

  const submit = (event: SyntheticEvent) => {
    event.preventDefault()
    if (!value || busy) return
    const secret = `${value}\r`
    setValue("")
    setBusy(true)
    setRefusal(null)
    api
      .terminalSecureInput(session, secret)
      .catch((error: unknown) => {
        const reason = refusalReason(error)
        if (reason === "terminal.echoOn") setRefusal("echoOn")
        else if (reason === "terminal.echoUnknown") setRefusal("echoUnknown")
        else toastFailure(t("workspace:terminal.inputFailed"), error)
      })
      .finally(() => {
        setBusy(false)
      })
  }

  return (
    <form onSubmit={submit} className="flex flex-col gap-2">
      {prompting && (
        <Alert>
          <AlertDescription>{t("workspace:terminal.secure.prompt")}</AlertDescription>
        </Alert>
      )}
      {refusal && (
        <Alert variant="destructive">
          <AlertDescription>
            {refusal === "echoOn"
              ? t("workspace:terminal.secure.echoOn")
              : t("workspace:terminal.secure.echoUnknown")}
          </AlertDescription>
        </Alert>
      )}
      <div className="flex items-end gap-2">
        <div className="flex flex-1 flex-col gap-1">
          <Label htmlFor={`terminal-secure-${session}`}>
            {t("workspace:terminal.secure.label")}
          </Label>
          <Input
            {...LITERAL_TEXT}
            id={`terminal-secure-${session}`}
            type="password"
            autoComplete="off"
            value={value}
            placeholder={t("workspace:terminal.secure.placeholder")}
            onChange={(event) => {
              setValue(event.target.value)
            }}
          />
        </div>
        <Button type="submit" disabled={!value || busy}>
          {t("workspace:terminal.secure.send")}
        </Button>
      </div>
      <p className="text-caption text-muted-foreground">{t("workspace:terminal.secure.hint")}</p>
    </form>
  )
}

const EMPTY_FORM: StartForm = { program: "", args: "", cwd: "", title: "" }

function StartDialog({
  open,
  onOpenChange,
  onStarted,
}: {
  open: boolean
  onOpenChange: (open: boolean) => void
  onStarted: (session: TerminalSession) => void
}) {
  const { t } = useTranslation()
  const [form, setForm] = useState<StartForm>(EMPTY_FORM)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)
  /** The program is not allowed (it can be) or never runs. */
  const [blocked, setBlocked] = useState<TerminalProgram | null>(null)
  const { modules, setModules } = useAppContext()
  const field = (key: keyof StartForm) => ({
    value: form[key],
    onChange: (event: { target: { value: string } }) => {
      setForm((current) => ({ ...current, [key]: event.target.value }))
      // An offer to allow is for the program it named only.
      if (key === "program") setBlocked(null)
    },
  })

  const start = async () => {
    try {
      const session = await api.terminalStart(startOf(form))
      setForm(EMPTY_FORM)
      setBlocked(null)
      onOpenChange(false)
      onStarted(session)
    } catch (reason: unknown) {
      const why = refusalReason(reason)
      if (why === "terminal.notAllowed" || why === "terminal.denied") {
        // Which file it is, so exactly that file can be allowed.
        try {
          setBlocked(await api.terminalResolveProgram(form.program.trim()))
          return
        } catch {
          // Shown as the start's failure below.
        }
      }
      setError(
        why === "terminal.unavailable"
          ? t("workspace:terminal.unavailable")
          : failureMessage(t("workspace:terminal.startFailed"), reason),
      )
    }
  }

  const submit = (event: SyntheticEvent) => {
    event.preventDefault()
    setBusy(true)
    setError(null)
    setBlocked(null)
    void start().finally(() => {
      setBusy(false)
    })
  }

  /** The user's explicit consent: the file joins the allowed executables. */
  const allowAndStart = async () => {
    if (!blocked || blocked.denied) return
    setBusy(true)
    setError(null)
    try {
      const terminal = modules.find((m) => m.id === TERMINAL_MODULE)
      const updated = await api.setModuleConfig(
        TERMINAL_MODULE,
        withAllowed(terminal?.configValues ?? {}, blocked.path),
      )
      setModules(updated)
      setBlocked(null)
      await start()
    } catch (reason: unknown) {
      setError(failureMessage(t("workspace:terminal.allowFailed"), reason))
    } finally {
      setBusy(false)
    }
  }

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent>
        <form onSubmit={submit} className="flex flex-col gap-4">
          <DialogHeader>
            <DialogTitle>{t("workspace:terminal.newTitle")}</DialogTitle>
            <DialogDescription>{t("workspace:terminal.newDescription")}</DialogDescription>
          </DialogHeader>
          <div className="flex flex-col gap-1">
            <Label htmlFor="terminal-program">{t("workspace:terminal.program")}</Label>
            <Input {...LITERAL_TEXT} id="terminal-program" required {...field("program")} />
            <p className="text-caption text-muted-foreground">
              {t("workspace:terminal.programHint")}
            </p>
          </div>
          <div className="flex flex-col gap-1">
            <Label htmlFor="terminal-args">{t("workspace:terminal.args")}</Label>
            <Textarea {...LITERAL_TEXT} id="terminal-args" rows={3} {...field("args")} />
            <p className="text-caption text-muted-foreground">{t("workspace:terminal.argsHint")}</p>
          </div>
          <div className="flex flex-col gap-1">
            <Label htmlFor="terminal-cwd">{t("workspace:terminal.cwd")}</Label>
            <Input {...LITERAL_TEXT} id="terminal-cwd" {...field("cwd")} />
            <p className="text-caption text-muted-foreground">{t("workspace:terminal.cwdHint")}</p>
          </div>
          <div className="flex flex-col gap-1">
            <Label htmlFor="terminal-title">{t("workspace:terminal.sessionTitle")}</Label>
            <Input id="terminal-title" {...field("title")} />
            <p className="text-caption text-muted-foreground">
              {t("workspace:terminal.sessionTitleHint")}
            </p>
          </div>
          {error && <ErrorNotice error={error} />}
          {blocked?.denied && (
            <Alert variant="destructive">
              <AlertDescription>
                {t("workspace:terminal.denied", { path: blocked.path })}
              </AlertDescription>
            </Alert>
          )}
          {blocked && !blocked.denied && (
            <Alert>
              <AlertDescription className="flex flex-col gap-2">
                <span>{t("workspace:terminal.notAllowed", { path: blocked.path })}</span>
                <span>{t("workspace:terminal.allowExplain")}</span>
                <span>
                  <Button
                    type="button"
                    size="sm"
                    disabled={busy}
                    onClick={() => {
                      void allowAndStart()
                    }}
                  >
                    {t("workspace:terminal.allowAndStart")}
                  </Button>
                </span>
              </AlertDescription>
            </Alert>
          )}
          <DialogFooter>
            <Button
              type="button"
              variant="outline"
              onClick={() => {
                onOpenChange(false)
              }}
            >
              {t("workspace:terminal.cancel")}
            </Button>
            <Button type="submit" disabled={busy || !form.program.trim()}>
              {t("workspace:terminal.start")}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  )
}
