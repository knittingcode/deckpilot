// Importing the old GitHub and GitLab plugins' server into Git Providers
// (`importPluginConnection`, Git Providers design §11.2, phase 1): what the
// app shows before the user decides, read from the old plugin's settings,
// origin consent and credential slots, never its token. The agent plans the
// import again and is the authority: anything shown here as importable may
// still be refused with its reason, which the dialog shows as it is.
//
// Only in builds with connections (`connectionsAvailable`, plugin API 1.14).

import { invoke } from "@tauri-apps/api/core"
import { createContext, useContext } from "react"

import { toPluginError } from "../api"
import type { PluginCredentialSlot, PluginSettings } from "../types"
import type { PluginConnection, PluginConnections } from "./api"

/** The plugin the old ones are imported into. */
export const GIT_PROVIDERS = "deckpilot.git-providers"

/** One old plugin, as the agent's `legacy_import::SOURCES` has it. */
export interface LegacySource {
  plugin: string
  /** Git Providers' connection type. */
  type: "github" | "gitlab"
  /** The old plugin's default `apiUrl`: its public service. */
  cloudApi: string
  /** Git Providers' setting that the old `timeoutSeconds` becomes (A9). */
  timeoutSetting: string
}

export const LEGACY_SOURCES: readonly LegacySource[] = [
  {
    plugin: "deckpilot.github",
    type: "github",
    cloudApi: "https://api.github.com",
    timeoutSetting: "legacyGithubTimeoutSeconds",
  },
  {
    plugin: "deckpilot.gitlab",
    type: "gitlab",
    cloudApi: "https://gitlab.com/api/v4",
    timeoutSetting: "legacyGitlabTimeoutSeconds",
  },
]

/** The old plugins' default `timeoutSeconds`. */
export const LEGACY_DEFAULT_TIMEOUT = 20

/** Why the app already knows an import would be refused. */
export type LegacyBlock =
  /** A private host without the old plugin's consent to its network. */
  | "privateNetwork"
  /** A time limit this Git Providers has no setting to keep. */
  | "timeLimit"

/** What importing one old plugin would do, as far as the app can tell. */
export interface LegacyPreview {
  source: LegacySource
  /** The old plugin's name. */
  name: string
  /** The API the old plugin used (its `apiUrl`, or its default). */
  apiUrl: string
  deployment: "cloud" | "selfHosted"
  /** `host[:port]` of the server. */
  host: string
  /** The old `timeoutSeconds`, which the import keeps. */
  timeoutSeconds: number
  /** A token is stored in the old plugin. */
  tokenStored: boolean
  /** The old plugin was allowed to send its token to this server. */
  tokenAllowed: boolean
  /** The server is on a private network. */
  privateHost: boolean
  /** The old plugin had the user's consent to that private network. */
  privateNetworkGranted: boolean
  block?: LegacyBlock
  /** A Git Providers connection to the same API already exists. */
  existing?: PluginConnection
}

function normalized(url: string): string {
  return url.trim().replace(/\/+$/, "").toLowerCase()
}

function hostOf(url: string): string {
  try {
    return new URL(url).host
  } catch {
    return url
  }
}

/**
 * The preview of importing `source` (installed as `name`) into Git
 * Providers (`target`, with its settings `targetSettings`), from the old
 * plugin's `settings` and `credentials`.
 */
export function previewLegacyImport(
  source: LegacySource,
  name: string,
  settings: PluginSettings,
  credentials: PluginCredentialSlot[],
  target: PluginConnections,
  targetSettings: PluginSettings | null,
): LegacyPreview {
  const saved = settings.effective.apiUrl
  const apiUrl =
    typeof saved === "string" && saved.trim() ? saved.trim().replace(/\/+$/, "") : source.cloudApi
  const deployment = normalized(apiUrl) === normalized(source.cloudApi) ? "cloud" : "selfHosted"
  const timeout = settings.effective.timeoutSeconds
  const timeoutSeconds = typeof timeout === "number" ? timeout : LEGACY_DEFAULT_TIMEOUT
  const origin = settings.origins?.find((o) => o.setting === "apiUrl")
  const consented = origin?.status === "granted"
  const privateHost = deployment === "selfHosted" && origin?.privateHost === true
  const privateNetworkGranted = privateHost && consented && origin.privateNetworkGranted === true
  const tokenStored = credentials.some((c) => c.key === "token" && c.set)
  const tokenAllowed =
    deployment === "cloud" || (consented && (origin.credentials ?? []).includes("token"))
  const keepsTime =
    targetSettings?.fields.some((f) => f.key === source.timeoutSetting) ??
    // Unknown: the agent decides.
    true
  let block: LegacyBlock | undefined
  if (privateHost && !privateNetworkGranted) block = "privateNetwork"
  else if (!keepsTime && timeoutSeconds !== LEGACY_DEFAULT_TIMEOUT) block = "timeLimit"
  const existing = target.connections.find(
    (c) => c.type === source.type && normalized(c.apiUrl) === normalized(apiUrl),
  )
  return {
    source,
    name,
    apiUrl,
    deployment,
    host: hostOf(apiUrl),
    timeoutSeconds,
    tokenStored,
    tokenAllowed,
    privateHost,
    privateNetworkGranted,
    ...(block ? { block } : {}),
    ...(existing ? { existing } : {}),
  }
}

/** What the import flow asks the agent. */
export interface LegacyImportClient {
  listPlugins: () => Promise<{ id: string; name: string; state: string }[]>
  settings: (plugin: string) => Promise<PluginSettings>
  credentials: (plugin: string) => Promise<PluginCredentialSlot[]>
  /** `importPluginConnection`: the token is copied inside the agent. */
  importConnection: (from: string, token: boolean) => Promise<PluginConnection>
}

async function call<T>(command: string, args: Record<string, unknown>): Promise<T> {
  try {
    return await invoke<T>(command, args)
  } catch (error) {
    throw toPluginError(error)
  }
}

export function createTauriLegacyImportClient(): LegacyImportClient {
  return {
    listPlugins: () => call("list_plugins", {}),
    settings: (plugin) => call("get_plugin_settings", { plugin }),
    credentials: (plugin) => call("list_plugin_credentials", { plugin }),
    importConnection: (from, token) => call("import_plugin_connection", { from, token }),
  }
}

export const LegacyImportClientContext = createContext<LegacyImportClient | null>(null)

let tauriClient: LegacyImportClient | undefined

/** The client of the context (tests), else the app's own. */
export function useLegacyImportClient(): LegacyImportClient {
  const provided = useContext(LegacyImportClientContext)
  if (provided) return provided
  tauriClient ??= createTauriLegacyImportClient()
  return tauriClient
}

/**
 * The previews of every old plugin installed now, for Git Providers'
 * connections `target`; an old plugin that cannot answer is left out.
 */
export async function loadLegacyPreviews(
  client: LegacyImportClient,
  target: PluginConnections,
): Promise<LegacyPreview[]> {
  const installed = await client.listPlugins()
  const targetSettings = await client.settings(GIT_PROVIDERS).catch(() => null)
  const previews = await Promise.all(
    LEGACY_SOURCES.filter((s) => target.types.some((t) => t.id === s.type)).map(async (source) => {
      const plugin = installed.find((p) => p.id === source.plugin)
      if (!plugin) return null
      try {
        const [settings, credentials] = await Promise.all([
          client.settings(source.plugin),
          client.credentials(source.plugin),
        ])
        return previewLegacyImport(
          source,
          plugin.name,
          settings,
          credentials,
          target,
          targetSettings,
        )
      } catch {
        return null
      }
    }),
  )
  return previews.filter((p): p is LegacyPreview => p !== null)
}
