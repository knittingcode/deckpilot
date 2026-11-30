// @vitest-environment jsdom
import "@testing-library/jest-dom/vitest"

import { cleanup, screen, waitFor } from "@testing-library/react"
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest"

import { installDomStubs } from "@/test/dom"
import { createFakePluginClient, readyRuntime, type FakeOptions } from "@/test/plugins"
import { renderWithApp } from "@/test/render"
import { resetToasts, toast } from "@/test/toast"

import { PluginClientContext } from "./api"
import { entryState } from "./catalog"
import { PluginsSettings } from "./marketplace"
import { bundledEntries } from "./model"
import type { AvailablePlugin, BundledPlugin, PluginDetails } from "./types"

vi.mock("sonner", async () => (await import("@/test/toast")).sonnerModule)
vi.mock("./client", () => ({
  createTauriPluginClient: () => {
    throw new Error("the Tauri client is not used in tests")
  },
}))

beforeAll(installDomStubs)
beforeEach(resetToasts)
afterEach(cleanup)

const PROJECTS = "deckpilot.projects"

/** The catalog entry the agent builds from the verified bundled manifest. */
const listing: AvailablePlugin = {
  id: PROJECTS,
  name: "Projects",
  summary: "Projects of a profile and actions that switch between them.",
  description: "Projects of a profile and actions that switch between them.",
  publisher: "deckpilot",
  latest: "0.1.1",
  versions: [
    {
      version: "0.1.1",
      permissions: [
        { kind: "notifications", justification: "Says when a project changes." },
        { kind: "profile", read: ["project"], justification: "Reads the active project." },
      ],
      deckpilot: ">=0.10.0 <1.0.0",
    },
  ],
  categories: ["productivity"],
  official: true,
  bundledOnly: true,
}

/** Projects on a fresh computer: bundled (class `migration`), not installed. */
const available: BundledPlugin = {
  id: PROJECTS,
  version: "0.1.1",
  class: "migration",
  status: "available",
  installable: true,
  listing,
}

function renderMarketplace(options: FakeOptions) {
  const client = createFakePluginClient({ available: [], ...options })
  const result = renderWithApp(
    <PluginClientContext value={client}>
      <PluginsSettings />
    </PluginClientContext>,
  )
  return { ...result, client }
}

describe("DeckPilot's bundled plugins in the catalog", () => {
  it("lists Projects on a fresh computer and installs DeckPilot's own copy, then asks for consent", async () => {
    const { user, client } = renderMarketplace({ bundled: [available] })
    const install = await screen.findByRole("button", { name: "Install Projects" })
    expect(client.listBundledPlugins).toHaveBeenCalled()

    await user.click(install)
    expect(client.installBundledPlugin).toHaveBeenCalledWith(PROJECTS)
    expect(client.installPlugin).not.toHaveBeenCalled()
    await waitFor(() => {
      expect(toast.success).toHaveBeenCalledWith("Projects installed from DeckPilot’s own copy")
    })
    // The medium-tier permission is never granted by the install: the
    // normal consent review follows.
    const review = await screen.findByRole("dialog", { name: "Enable Projects?" })
    expect(review).toHaveTextContent("Reads the active project.")
    expect(client.enablePlugin).not.toHaveBeenCalled()
  })

  it("offers no install with an agent that does not list its bundled plugins", async () => {
    const { client } = renderMarketplace({
      bundled: [available],
      runtime: readyRuntime(),
    })
    await waitFor(() => {
      expect(client.listAvailablePlugins).toHaveBeenCalled()
    })
    expect(client.listBundledPlugins).not.toHaveBeenCalled()
    expect(screen.queryByRole("button", { name: "Install Projects" })).not.toBeInTheDocument()
  })

  it("shows a migration under way instead of an install", async () => {
    renderMarketplace({
      bundled: [{ ...available, status: "migrationPending", installable: false }],
    })
    expect(await screen.findByText("Migration pending")).toBeInTheDocument()
    expect(screen.queryByRole("button", { name: "Install Projects" })).not.toBeInTheDocument()
  })

  it("offers a held plugin back as a restore of DeckPilot's own copy", async () => {
    const { user, client } = renderMarketplace({
      bundled: [{ ...available, status: "held", reason: "uninstalled by you" }],
    })
    await user.click(await screen.findByRole("button", { name: "Restore Projects" }))
    expect(client.installBundledPlugin).toHaveBeenCalledWith(PROJECTS)
  })
})

describe("bundledEntries", () => {
  const installed = { summary: { id: PROJECTS } } as PluginDetails

  it("adds the bundled plugins that are not installed and not in the registry", () => {
    expect(bundledEntries([available], { available: [], installed: [] })).toEqual([listing])
  })

  it("leaves out installed ones, registry ones and copies that do not verify", () => {
    expect(bundledEntries([available], { available: [], installed: [installed] })).toEqual([])
    expect(
      bundledEntries([{ ...available, installedVersion: "0.1.1" }], {
        available: [],
        installed: [],
      }),
    ).toEqual([])
    expect(bundledEntries([available], { available: [listing], installed: [] })).toEqual([])
    const unverified: BundledPlugin = { ...available }
    delete unverified.listing
    expect(bundledEntries([unverified], { available: [], installed: [] })).toEqual([])
  })
})

describe("entryState of a bundled plugin", () => {
  const base = {
    installed: undefined,
    update: undefined,
    pending: undefined,
    failure: undefined,
    restorable: false,
    canRun: true,
  }

  it("is installable only when the agent installs bundled copies and says it can", () => {
    expect(
      entryState(listing, { ...base, bundled: available, canInstallBundled: true }),
    ).toMatchObject({ kind: "bundled", installable: true, status: "available" })
    expect(
      entryState(listing, { ...base, bundled: available, canInstallBundled: false }),
    ).toMatchObject({ kind: "bundled", installable: false })
    expect(
      entryState(listing, {
        ...base,
        bundled: { ...available, status: "incompatible", installable: false, reason: "no" },
        canInstallBundled: true,
      }),
    ).toMatchObject({ kind: "bundled", installable: false, status: "incompatible", reason: "no" })
  })
})
