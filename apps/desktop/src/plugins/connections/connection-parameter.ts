// `connection` parameters of plugin actions (plugin API 1.14). The agent
// gives the core a plain text parameter for them (`connection_spec` in
// `apps/agent/src/plugins/engine.rs`: the stored value is the connection's
// id), so the app reads which parameters are connections, and of which
// types, from the plugin's manifest, and draws a picker of the user's
// connections instead of a text field. The value must be the user's
// choice: the agent refuses a mapped or referenced connection, so the
// picker offers no variables.
//
// Only in builds with connections (`connectionsAvailable`, plugin API 1.14):
// elsewhere every hook here answers `null` at once and asks the agent
// nothing.

import { invoke } from "@tauri-apps/api/core"
import { createContext, useContext, useEffect, useState } from "react"

import { toPluginError } from "../api"
import type { PluginConnection } from "./api"
import { connectionsAvailable } from "./availability"

/** A `connection` parameter: the plugin whose connections it takes, and which. */
export interface ConnectionParameter {
  plugin: string
  /** Connection types it takes (`github`, `gitlab`). */
  types: string[]
  /** Only connections whose last test found this capability. */
  capability?: string
}

/**
 * The plugin and action of a plugin action type (`<namespace>.<name>.<action>`,
 * as the agent registers them); `null` for anything else.
 */
export function pluginActionOf(actionType: string): { plugin: string; action: string } | null {
  const match = /^([a-z0-9][a-z0-9-]*\.[a-z0-9][a-z0-9-]*)\.(.+)$/.exec(actionType)
  return match?.[1] && match[2] ? { plugin: match[1], action: match[2] } : null
}

function record(value: unknown): Record<string, unknown> | null {
  return typeof value === "object" && value !== null && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : null
}

/**
 * The `connection` parameter `key` of `action` in `manifest`, or `null`
 * when it is no connection parameter (or the manifest is not readable).
 */
export function connectionParameterOf(
  plugin: string,
  manifest: unknown,
  action: string,
  key: string,
): ConnectionParameter | null {
  const actions = record(record(manifest)?.contributes)?.actions
  if (!Array.isArray(actions)) return null
  const declared = actions.map(record).find((a) => a?.id === action)
  const parameters = declared?.parameters
  if (!Array.isArray(parameters)) return null
  const kind = record(parameters.map(record).find((p) => p?.key === key)?.kind)
  if (kind?.type !== "connection" || !Array.isArray(kind.types)) return null
  const types = kind.types.filter((t): t is string => typeof t === "string")
  return {
    plugin,
    types,
    ...(typeof kind.capability === "string" ? { capability: kind.capability } : {}),
  }
}

/** Where the manifests come from. */
export interface ManifestClient {
  /** The active version's manifest.json (`getPlugin`). */
  manifest: (plugin: string) => Promise<unknown>
}

/** How long a manifest read for the pickers is reused (an update replaces it). */
const MANIFEST_REUSE_MS = 30_000

export function createTauriManifestClient(): ManifestClient {
  // One request per plugin for all the fields of an editor, not one each.
  const recent = new Map<string, { at: number; manifest: Promise<unknown> }>()
  return {
    manifest: (plugin) => {
      const now = Date.now()
      const kept = recent.get(plugin)
      if (kept && now - kept.at < MANIFEST_REUSE_MS) return kept.manifest
      const manifest = invoke<{ manifest: unknown }>("get_plugin", { plugin }).then(
        (details) => details.manifest,
        (error: unknown) => {
          recent.delete(plugin)
          throw toPluginError(error)
        },
      )
      recent.set(plugin, { at: now, manifest })
      return manifest
    },
  }
}

export const ManifestClientContext = createContext<ManifestClient | null>(null)

let tauriClient: ManifestClient | undefined

function useManifestClient(): ManifestClient {
  const provided = useContext(ManifestClientContext)
  if (provided) return provided
  tauriClient ??= createTauriManifestClient()
  return tauriClient
}

/**
 * Whether the parameter `key` of `actionType` is a `connection` parameter,
 * and of which plugin and types; `null` while unknown, for every other
 * parameter, and always in a build without connections.
 */
export function useConnectionParameter(
  actionType: string | undefined,
  key: string,
): ConnectionParameter | null {
  const client = useManifestClient()
  const target = connectionsAvailable() && actionType ? pluginActionOf(actionType) : null
  const plugin = target?.plugin
  const action = target?.action
  const [found, setFound] = useState<{ for: string; parameter: ConnectionParameter | null } | null>(
    null,
  )
  const ask = plugin && action ? `${plugin}\n${action}\n${key}` : null
  useEffect(() => {
    if (!ask || !plugin || !action) return
    let active = true
    void client
      .manifest(plugin)
      .then((manifest) => connectionParameterOf(plugin, manifest, action, key))
      // A plugin that cannot answer: the parameter stays a text field.
      .catch(() => null)
      .then((parameter) => {
        if (active) setFound({ for: ask, parameter })
      })
    return () => {
      active = false
    }
  }, [ask, client, plugin, action, key])
  return ask && found?.for === ask ? found.parameter : null
}

/** The connections `parameter` takes: of its types, with its capability. */
export function offeredConnections(
  parameter: ConnectionParameter,
  connections: PluginConnection[],
): PluginConnection[] {
  return connections.filter(
    (c) =>
      parameter.types.includes(c.type) &&
      (!parameter.capability || c.capabilities?.[parameter.capability] === true),
  )
}
