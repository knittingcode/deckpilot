// The picker of a `connection` parameter (plugin API 1.14): the user's
// connections of the parameter's types (and capability), by name, server
// and state. The stored value is the connection's id, never a URL or a
// token, and never a variable: the agent binds the run to exactly the
// connection chosen here. A connection that is gone stays visible as such
// until another is chosen.
//
// Only in builds with connections (`connectionsAvailable`).

import { useEffect, useState } from "react"

import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select"
import { type TranslationKey, useTranslation } from "@/i18n"

import {
  type ConnectionState,
  type PluginConnection,
  connectionHost,
  useConnectionsClient,
} from "./api"
import { type ConnectionParameter, offeredConnections } from "./connection-parameter"

/** Select's stand-in for "no connection" (an item cannot have an empty value). */
const NONE = "__none__"

const STATE_NOTES: Partial<Record<ConnectionState, TranslationKey>> = {
  unauthorized: "plugins:connections.state.unauthorized",
  insufficientScope: "plugins:connections.state.insufficientScope",
  unreachable: "plugins:connections.state.unreachable",
  tlsFailed: "plugins:connections.state.tlsFailed",
  needsReconnect: "plugins:connections.state.needsReconnect",
  untested: "plugins:connections.state.untested",
  disabled: "plugins:connections.state.disabled",
}

export function ConnectionField({
  id,
  parameter,
  value,
  optional,
  onChange,
}: {
  id: string
  parameter: ConnectionParameter
  /** The chosen connection's id, or "". */
  value: string
  optional: boolean
  onChange: (connection: string) => void
}) {
  const { t } = useTranslation()
  const client = useConnectionsClient()
  const [connections, setConnections] = useState<PluginConnection[] | null>(null)
  const [failed, setFailed] = useState(false)

  useEffect(() => {
    let active = true
    client
      .list(parameter.plugin)
      .then((data) => {
        if (active) setConnections(offeredConnections(parameter, data.connections))
      })
      .catch(() => {
        if (active) setFailed(true)
      })
    return () => {
      active = false
    }
  }, [client, parameter])

  if (failed) {
    return (
      <p className="text-sm text-destructive" role="alert">
        {t("plugins:connections.picker.failed")}
      </p>
    )
  }
  if (connections === null) {
    return (
      <p className="text-sm text-muted-foreground">{t("plugins:connections.picker.loading")}</p>
    )
  }
  const chosen = value.trim()
  const gone = chosen !== "" && !connections.some((c) => c.id === chosen)
  if (connections.length === 0 && !gone) {
    return (
      <p className="text-sm text-muted-foreground" role="note">
        {t("plugins:connections.picker.none")}
      </p>
    )
  }
  const label = (c: PluginConnection) => {
    const note = c.enabled ? STATE_NOTES[c.state] : STATE_NOTES.disabled
    return [c.displayName, connectionHost(c), note ? t(note) : null].filter(Boolean).join(" · ")
  }
  return (
    <Select
      value={chosen === "" ? (optional ? NONE : undefined) : chosen}
      onValueChange={(next) => {
        onChange(next === NONE ? "" : next)
      }}
    >
      <SelectTrigger id={id} className="w-full max-w-md">
        <SelectValue placeholder={t("plugins:connections.picker.choose")} />
      </SelectTrigger>
      <SelectContent>
        {optional && (
          <SelectItem value={NONE}>{t("plugins:connections.picker.noneChosen")}</SelectItem>
        )}
        {gone && (
          <SelectItem value={chosen} disabled>
            {t("plugins:connections.picker.gone")}
          </SelectItem>
        )}
        {connections.map((c) => (
          <SelectItem key={c.id} value={c.id}>
            {label(c)}
          </SelectItem>
        ))}
      </SelectContent>
    </Select>
  )
}
