// @vitest-environment jsdom
// The picker of a plugin's `connection` parameter in the action editors
// (plugin API 1.14), against mock clients (no agent): which parameters are
// connections (from the manifest), which connections are offered (types,
// capability), what is stored (the id, never a variable), a removed
// connection, and a plain text field in a build without connections.
// Tested automatically, not verified manually.
import "@testing-library/jest-dom/vitest"

import { cleanup, screen, waitFor } from "@testing-library/react"
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest"

import { ParameterField } from "@/components/parameter-field"
import type { ParameterSpec, ParameterValue } from "@/lib/types"
import { installDomStubs } from "@/test/dom"
import { renderWithApp } from "@/test/render"

import {
  type ConnectionsClient,
  ConnectionsClientContext,
  type PluginConnection,
  type PluginConnections,
} from "./api"
import {
  type ManifestClient,
  ManifestClientContext,
  connectionParameterOf,
  offeredConnections,
  pluginActionOf,
} from "./connection-parameter"

beforeAll(installDomStubs)
beforeEach(() => {
  vi.stubEnv("VITE_DECKPILOT_PLUGINS", "1")
  vi.stubEnv("VITE_DECKPILOT_CONNECTIONS", "1")
})
afterEach(() => {
  cleanup()
  vi.unstubAllEnvs()
})

const PLUGIN = "deckpilot.git-providers"
const TYPE = `${PLUGIN}.pipeline-status`
const GITLAB = "cn_01JD7Q0000000000000000000A"
const OTHER_GITLAB = "cn_01JD7Q0000000000000000000B"
const GITHUB = "cn_01JD7Q0000000000000000000C"

const manifest = {
  id: PLUGIN,
  contributes: {
    actions: [
      {
        id: "pipeline-status",
        parameters: [
          { key: "connection", kind: { type: "connection", types: ["gitlab"] } },
          {
            key: "variablesFrom",
            kind: {
              type: "connection",
              types: ["gitlab"],
              capability: "gitlab.pipeline-variables",
            },
          },
          { key: "ref", kind: { type: "text" } },
        ],
      },
    ],
  },
}

function connection(id: string, extra: Partial<PluginConnection> = {}): PluginConnection {
  return {
    id,
    type: "gitlab",
    displayName: "Work GitLab",
    deployment: "selfHosted",
    apiUrl: "https://code.example.com/api/v4",
    webUrl: "https://code.example.com",
    allowChanges: false,
    privateNetwork: false,
    enabled: true,
    state: "ok",
    isDefault: true,
    hasSecret: true,
    createdAt: 1,
    ...extra,
  }
}

const data: PluginConnections = {
  plugin: PLUGIN,
  granted: true,
  privateNetworkAllowed: true,
  changesAllowed: true,
  types: [],
  connections: [
    connection(GITLAB, { capabilities: { "gitlab.pipeline-variables": true } }),
    connection(OTHER_GITLAB, {
      displayName: "Home GitLab",
      webUrl: "https://git.home.example",
      state: "unauthorized",
    }),
    connection(GITHUB, { type: "github", displayName: "GitHub", webUrl: "https://github.com" }),
  ],
}

function clients() {
  const manifests: ManifestClient = { manifest: vi.fn(() => Promise.resolve(manifest)) }
  const connections = {
    list: vi.fn(() => Promise.resolve(data)),
  } as unknown as ConnectionsClient
  return { manifests, connections }
}

function field(spec: ParameterSpec, value: ParameterValue, onChange = vi.fn(), c = clients()) {
  const rendered = renderWithApp(
    <ManifestClientContext value={c.manifests}>
      <ConnectionsClientContext value={c.connections}>
        <ParameterField spec={spec} value={value} actionType={TYPE} onChange={onChange} />
      </ConnectionsClientContext>
    </ManifestClientContext>,
  )
  return { onChange, user: rendered.user, ...c }
}

const connectionSpec: ParameterSpec = {
  key: "connection",
  label: "Connection",
  // What the agent gives the core for it: plain text (`connection_spec`).
  kind: { type: "text", multiline: false, maxLength: 64 },
  required: true,
}

describe("connection parameters", () => {
  it("are read from the manifest of a plugin action", () => {
    expect(pluginActionOf(TYPE)).toEqual({ plugin: PLUGIN, action: "pipeline-status" })
    expect(pluginActionOf("general.wait")).toBeNull()
    expect(connectionParameterOf(PLUGIN, manifest, "pipeline-status", "connection")).toEqual({
      plugin: PLUGIN,
      types: ["gitlab"],
    })
    expect(connectionParameterOf(PLUGIN, manifest, "pipeline-status", "variablesFrom")).toEqual({
      plugin: PLUGIN,
      types: ["gitlab"],
      capability: "gitlab.pipeline-variables",
    })
    expect(connectionParameterOf(PLUGIN, manifest, "pipeline-status", "ref")).toBeNull()
    expect(connectionParameterOf(PLUGIN, manifest, "other", "connection")).toBeNull()
    expect(connectionParameterOf(PLUGIN, null, "pipeline-status", "connection")).toBeNull()
  })

  it("offer the connections of their types and capability only", () => {
    const ids = (p: Parameters<typeof offeredConnections>[0]) =>
      offeredConnections(p, data.connections).map((c) => c.id)
    expect(ids({ plugin: PLUGIN, types: ["gitlab"] })).toEqual([GITLAB, OTHER_GITLAB])
    expect(ids({ plugin: PLUGIN, types: ["github", "gitlab"] })).toEqual([
      GITLAB,
      OTHER_GITLAB,
      GITHUB,
    ])
    expect(
      ids({ plugin: PLUGIN, types: ["gitlab"], capability: "gitlab.pipeline-variables" }),
    ).toEqual([GITLAB])
  })

  it("are a picker of the user's connections that stores the id, without variables", async () => {
    const { onChange, user } = field(connectionSpec, { type: "text", value: "" })
    const picker = await screen.findByRole("combobox", { name: /Connection/ })
    expect(screen.queryByRole("button", { name: /variable/i })).toBeNull()
    expect(screen.queryByRole("textbox")).toBeNull()
    await user.click(picker)
    const options = await screen.findAllByRole("option")
    // GitLab connections only, with their server and any problem.
    expect(options.map((o) => o.textContent)).toEqual([
      "Work GitLab · code.example.com",
      "Home GitLab · git.home.example · Token rejected",
    ])
    await user.click(options[1] as HTMLElement)
    expect(onChange).toHaveBeenCalledWith({ type: "text", value: OTHER_GITLAB })
  })

  it("show a connection that is gone until another is chosen", async () => {
    field(connectionSpec, { type: "text", value: "cn_01JD7Q0000000000000000000Z" })
    expect(await screen.findByRole("combobox", { name: /Connection/ })).toHaveTextContent(
      "A removed connection: choose another",
    )
  })

  it("say how to add one when there is none of the kind", async () => {
    const c = clients()
    vi.mocked(c.connections.list).mockResolvedValue({ ...data, connections: [] })
    field(connectionSpec, { type: "text", value: "" }, vi.fn(), c)
    expect(await screen.findByRole("note")).toHaveTextContent(
      "No connection of this kind yet. Add one in Settings › Connections.",
    )
  })

  it("leave other parameters of the action as they are", async () => {
    const { manifests } = field(
      { key: "ref", label: "Ref", kind: { type: "text", multiline: false }, required: false },
      { type: "text", value: "main" },
    )
    await waitFor(() => {
      expect(manifests.manifest).toHaveBeenCalledWith(PLUGIN)
    })
    expect(screen.getByRole("textbox")).toHaveValue("main")
    expect(screen.queryByRole("combobox")).toBeNull()
  })

  it("stay a text field in a build without connections, asking the agent nothing", () => {
    vi.stubEnv("VITE_DECKPILOT_CONNECTIONS", "")
    const { manifests, connections } = field(connectionSpec, { type: "text", value: GITLAB })
    expect(screen.getByRole("textbox")).toHaveValue(GITLAB)
    expect(screen.queryByRole("combobox")).toBeNull()
    expect(manifests.manifest).not.toHaveBeenCalled()
    expect(connections.list).not.toHaveBeenCalled()
  })
})
