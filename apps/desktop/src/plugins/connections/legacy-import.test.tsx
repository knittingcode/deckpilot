// @vitest-environment jsdom
// Importing an old GitHub or GitLab plugin's server into Git Providers from
// Settings › Connections, against mock clients (no agent, no network): what
// is shown before anything is written (server, kept time limit, token item,
// consent to a self-hosted server and to its private network), the import
// itself, its result, the agent's refusal, and nothing at all in a build
// without connections. Tested automatically, not verified manually.
import "@testing-library/jest-dom/vitest"

import { cleanup, render, screen, waitFor, within } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest"

import { installDomStubs } from "@/test/dom"
import { resetToasts } from "@/test/toast"

import { PluginError } from "../api"
import type { PluginCredentialSlot, PluginSettings, PluginUserOrigin } from "../types"
import {
  type ConnectionsClient,
  ConnectionsClientContext,
  type PluginConnection,
  type PluginConnections,
} from "./api"
import { ConnectionsSettings } from "./connections-settings"
import {
  GIT_PROVIDERS,
  LEGACY_SOURCES,
  type LegacyImportClient,
  LegacyImportClientContext,
  previewLegacyImport,
} from "./legacy-import"

vi.mock("sonner", async () => (await import("@/test/toast")).sonnerModule)

beforeAll(installDomStubs)
beforeEach(() => {
  resetToasts()
  vi.stubEnv("VITE_DECKPILOT_PLUGINS", "1")
  vi.stubEnv("VITE_DECKPILOT_CONNECTIONS", "1")
})
afterEach(() => {
  cleanup()
  vi.restoreAllMocks()
  vi.unstubAllEnvs()
})

const GITHUB = (() => {
  const found = LEGACY_SOURCES.find((s) => s.plugin === "deckpilot.github")
  if (!found) throw new Error("no GitHub source")
  return found
})()
const GHES = "https://ghe.example.com/api/v3"

function connection(extra: Partial<PluginConnection> = {}): PluginConnection {
  return {
    id: "cn_01JD7Q0000000000000000000A",
    type: "github",
    displayName: "GitHub ghe.example.com",
    deployment: "selfHosted",
    apiUrl: GHES,
    webUrl: "https://ghe.example.com",
    allowChanges: false,
    privateNetwork: false,
    enabled: true,
    state: "untested",
    isDefault: true,
    hasSecret: true,
    createdAt: 1,
    ...extra,
  }
}

function target(extra: Partial<PluginConnections> = {}): PluginConnections {
  return {
    plugin: GIT_PROVIDERS,
    granted: true,
    privateNetworkAllowed: true,
    changesAllowed: true,
    types: [
      { id: "github", label: "GitHub", selfHosted: true, auth: [] },
      { id: "gitlab", label: "GitLab", selfHosted: true, auth: [] },
    ],
    connections: [],
    ...extra,
  }
}

function origin(extra: Partial<PluginUserOrigin> = {}): PluginUserOrigin {
  return {
    setting: "apiUrl",
    label: "API URL",
    permission: "network:user-origin:apiUrl",
    status: "granted",
    origin: GHES,
    methods: ["GET"],
    credentials: ["token"],
    ...extra,
  }
}

function oldSettings(
  values: Record<string, string | number>,
  origins: PluginUserOrigin[] = [],
): PluginSettings {
  return {
    plugin: GITHUB.plugin,
    fields: [],
    values,
    effective: { apiUrl: "https://api.github.com", timeoutSeconds: 20, ...values },
    origins,
  }
}

const gitProvidersSettings: PluginSettings = {
  plugin: GIT_PROVIDERS,
  fields: ["legacyGithubTimeoutSeconds", "legacyGitlabTimeoutSeconds"].map((key) => ({
    key,
    label: key,
    kind: { type: "integer", min: 1, max: 120 },
    required: true,
    default: 20,
    portability: "portable" as const,
  })),
  values: {},
  effective: {},
}

function token(set: boolean): PluginCredentialSlot[] {
  return [{ key: "token", label: "Token", hosts: [], schemes: ["bearer"], set, granted: true }]
}

describe("previewLegacyImport", () => {
  it("shows the public service, its default time limit and the token", () => {
    const p = previewLegacyImport(
      GITHUB,
      "GitHub",
      oldSettings({}),
      token(true),
      target(),
      gitProvidersSettings,
    )
    expect(p).toMatchObject({
      apiUrl: "https://api.github.com",
      deployment: "cloud",
      host: "api.github.com",
      timeoutSeconds: 20,
      tokenStored: true,
      tokenAllowed: true,
      privateHost: false,
    })
    expect(p.block).toBeUndefined()
  })

  it("keeps a time limit the user chose, on their own server", () => {
    const p = previewLegacyImport(
      GITHUB,
      "GitHub",
      oldSettings({ apiUrl: `${GHES}/`, timeoutSeconds: 45 }, [origin()]),
      token(true),
      target({ connections: [connection()] }),
      gitProvidersSettings,
    )
    expect(p).toMatchObject({
      apiUrl: GHES,
      deployment: "selfHosted",
      host: "ghe.example.com",
      timeoutSeconds: 45,
      tokenAllowed: true,
    })
    expect(p.existing?.displayName).toBe("GitHub ghe.example.com")
  })

  it("never offers a token the old plugin could not send to this server", () => {
    for (const o of [origin({ credentials: [] }), origin({ status: "needsConsent" })]) {
      const p = previewLegacyImport(
        GITHUB,
        "GitHub",
        oldSettings({ apiUrl: GHES }, [o]),
        token(true),
        target(),
        gitProvidersSettings,
      )
      expect(p.tokenAllowed).toBe(false)
    }
  })

  it("blocks a private network without the old consent, and a time limit it cannot keep", () => {
    const privateHost = origin({ privateHost: true, privateNetworkGranted: false })
    expect(
      previewLegacyImport(
        GITHUB,
        "GitHub",
        oldSettings({ apiUrl: GHES }, [privateHost]),
        token(true),
        target(),
        gitProvidersSettings,
      ).block,
    ).toBe("privateNetwork")
    // A Git Providers without the setting keeps only the default.
    const older = { ...gitProvidersSettings, fields: [] }
    expect(
      previewLegacyImport(
        GITHUB,
        "GitHub",
        oldSettings({ timeoutSeconds: 45 }),
        token(true),
        target(),
        older,
      ).block,
    ).toBe("timeLimit")
    expect(
      previewLegacyImport(GITHUB, "GitHub", oldSettings({}), token(true), target(), older).block,
    ).toBeUndefined()
  })
})

function setup({
  settings = oldSettings({ apiUrl: GHES, timeoutSeconds: 45 }, [origin()]),
  credentials = token(true),
  imported = connection(),
  refuse,
  oldInstalled = true,
}: {
  settings?: PluginSettings
  credentials?: PluginCredentialSlot[]
  imported?: PluginConnection
  refuse?: PluginError
  oldInstalled?: boolean
} = {}) {
  const connections: ConnectionsClient = {
    listPlugins: vi.fn(() =>
      Promise.resolve([{ id: GIT_PROVIDERS, name: "Git Providers", state: "enabled" }]),
    ),
    list: vi.fn(() => Promise.resolve(target())),
    create: vi.fn(),
    setSecret: vi.fn(),
    update: vi.fn(),
    test: vi.fn(),
    remove: vi.fn(),
    listRepositories: vi.fn(() => Promise.resolve([])),
    listRepositoryRemotes: vi.fn(() => Promise.resolve([])),
    resolveRemote: vi.fn(() => Promise.resolve([])),
    setRepositoryRemotes: vi.fn(() => Promise.resolve(null)),
    linkRepositoryRemote: vi.fn(() => Promise.resolve({})),
  }
  const legacy: LegacyImportClient = {
    listPlugins: vi.fn(() =>
      Promise.resolve([
        { id: GIT_PROVIDERS, name: "Git Providers", state: "enabled" },
        ...(oldInstalled ? [{ id: "deckpilot.github", name: "GitHub", state: "enabled" }] : []),
      ]),
    ),
    settings: vi.fn((plugin: string) =>
      Promise.resolve(plugin === GIT_PROVIDERS ? gitProvidersSettings : settings),
    ),
    credentials: vi.fn(() => Promise.resolve(credentials)),
    importConnection: vi.fn(() => (refuse ? Promise.reject(refuse) : Promise.resolve(imported))),
  }
  render(
    <ConnectionsClientContext value={connections}>
      <LegacyImportClientContext value={legacy}>
        <ConnectionsSettings />
      </LegacyImportClientContext>
    </ConnectionsClientContext>,
  )
  return { connections, legacy, user: userEvent.setup() }
}

async function openDialog(user: ReturnType<typeof userEvent.setup>) {
  const region = await screen.findByRole("region", { name: "Old GitHub and GitLab plugins" })
  await user.click(within(region).getByRole("button", { name: "Import the server of GitHub" }))
  return within(await screen.findByRole("dialog", { name: "Import the server of GitHub" }))
}

describe("Importing an old plugin's server", () => {
  it("shows what is imported, asks for the server, copies the token only when ticked", async () => {
    const { legacy, user } = setup()
    const region = within(
      await screen.findByRole("region", { name: "Old GitHub and GitLab plugins" }),
    )
    expect(region.getByText("Your server ghe.example.com · time limit 45 s")).toBeInTheDocument()

    const dialog = await openDialog(user)
    expect(dialog.getByText(GHES, { exact: false })).toBeInTheDocument()
    expect(dialog.getByText("45 s, kept from the old plugin")).toBeInTheDocument()
    expect(dialog.getByText("Read-only")).toBeInTheDocument()
    expect(dialog.getByText(/keeps its settings and token/)).toBeInTheDocument()
    const confirm = dialog.getByRole("button", { name: "Import" })
    // The consent to the user's own server comes first.
    expect(confirm).toBeDisabled()
    await user.click(
      dialog.getByRole("checkbox", { name: "Allow Git Providers to connect to ghe.example.com" }),
    )
    expect(confirm).toBeEnabled()
    // The token is a separate item, off until ticked.
    const copy = dialog.getByRole("checkbox", { name: "Also copy the saved token" })
    expect(copy).not.toBeChecked()
    await user.click(copy)
    await user.click(confirm)
    expect(legacy.importConnection).toHaveBeenCalledExactlyOnceWith("deckpilot.github", true)

    const result = within(
      await screen.findByRole("dialog", { name: "Imported as GitHub ghe.example.com" }),
    )
    expect(result.getByText(/has the old plugin's token/)).toBeInTheDocument()
    expect(result.getByText(/keep the time limit of 45 s/)).toBeInTheDocument()
    await user.click(result.getByRole("button", { name: "OK" }))
    // The new connection is listed under Git Providers.
    expect(
      within(await screen.findByRole("region", { name: "Git Providers" })).getByText(
        "GitHub ghe.example.com",
      ),
    ).toBeInTheDocument()
  })

  it("imports without the token unless the user ticks it", async () => {
    const { legacy, user } = setup({ imported: connection({ hasSecret: false }) })
    const dialog = await openDialog(user)
    await user.click(
      dialog.getByRole("checkbox", { name: "Allow Git Providers to connect to ghe.example.com" }),
    )
    await user.click(dialog.getByRole("button", { name: "Import" }))
    expect(legacy.importConnection).toHaveBeenCalledExactlyOnceWith("deckpilot.github", false)
    expect(await screen.findByText(/no token yet/)).toBeInTheDocument()
  })

  it("asks separately for a private network the old plugin was allowed to reach", async () => {
    const { legacy, user } = setup({
      settings: oldSettings({ apiUrl: GHES }, [
        origin({ privateHost: true, privateNetworkGranted: true }),
      ]),
    })
    const dialog = await openDialog(user)
    const confirm = dialog.getByRole("button", { name: "Import" })
    await user.click(
      dialog.getByRole("checkbox", { name: "Allow Git Providers to connect to ghe.example.com" }),
    )
    expect(confirm).toBeDisabled()
    await user.click(dialog.getByRole("checkbox", { name: /is on my company or home network/ }))
    expect(confirm).toBeEnabled()
    await user.click(confirm)
    expect(legacy.importConnection).toHaveBeenCalledOnce()
  })

  it("cannot import a private network the old plugin was never allowed to reach", async () => {
    const { legacy, user } = setup({
      settings: oldSettings({ apiUrl: GHES }, [origin({ privateHost: true })]),
    })
    const dialog = await openDialog(user)
    expect(dialog.getByRole("alert")).toHaveTextContent(/private network/)
    expect(dialog.getByRole("button", { name: "Import" })).toBeDisabled()
    expect(dialog.queryByRole("checkbox")).toBeNull()
    expect(legacy.importConnection).not.toHaveBeenCalled()
  })

  it("does not offer a token the old plugin could not send there", async () => {
    const { user } = setup({
      settings: oldSettings({ apiUrl: GHES }, [origin({ credentials: [] })]),
    })
    const dialog = await openDialog(user)
    expect(dialog.queryByRole("checkbox", { name: "Also copy the saved token" })).toBeNull()
    expect(dialog.getByText(/never allowed for this server/)).toBeInTheDocument()
  })

  it("shows the agent's refusal and keeps the dialog open", async () => {
    const { user } = setup({
      settings: oldSettings({ timeoutSeconds: 45 }),
      refuse: new PluginError(
        "failed",
        "this version of Git Providers cannot keep the GitHub plugin's time limit of 45 s",
      ),
    })
    const dialog = await openDialog(user)
    await user.click(dialog.getByRole("button", { name: "Import" }))
    await waitFor(() => {
      expect(dialog.getByText(/cannot keep the GitHub plugin's time limit of 45 s/)).toBeVisible()
    })
    expect(screen.getByRole("dialog", { name: "Import the server of GitHub" })).toBeInTheDocument()
  })

  it("is not there in a build without connections, and asks the agent nothing", async () => {
    vi.stubEnv("VITE_DECKPILOT_CONNECTIONS", "")
    const { legacy } = setup()
    expect(await screen.findByRole("region", { name: "Git Providers" })).toBeInTheDocument()
    expect(screen.queryByRole("region", { name: "Old GitHub and GitLab plugins" })).toBeNull()
    expect(legacy.listPlugins).not.toHaveBeenCalled()
    expect(legacy.importConnection).not.toHaveBeenCalled()
  })

  it("lists nothing when no old plugin is installed", async () => {
    const { legacy } = setup({ oldInstalled: false })
    expect(await screen.findByRole("region", { name: "Git Providers" })).toBeInTheDocument()
    await waitFor(() => {
      expect(legacy.listPlugins).toHaveBeenCalled()
    })
    expect(screen.queryByRole("region", { name: "Old GitHub and GitLab plugins" })).toBeNull()
  })
})
