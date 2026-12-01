// @vitest-environment jsdom
import "@testing-library/jest-dom/vitest"

import { cleanup, screen, waitFor, within } from "@testing-library/react"
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest"

import type { Project, RepositoryRemote, ResourceCheck } from "@/lib/types"
import { ProjectsPage } from "@/modules/projects/projects-page"
import { type ConnectionsClient, ConnectionsClientContext } from "@/plugins/connections/api"
import {
  executableProblem,
  joined,
  proposeKey,
  remoteUrlProblem,
  rowProblems,
  type RepositoryRow,
  workingDirectoryProblem,
} from "@/modules/projects/repositories"
import { api, resetApi } from "@/test/api-mock"
import { installDomStubs } from "@/test/dom"
import { profileView, project } from "@/test/fixtures"
import { type AppRender, renderWithApp } from "@/test/render"
import { resetToasts, toast } from "@/test/toast"

const dialog = vi.hoisted(() => ({ open: vi.fn() }))
vi.mock("@/lib/api", async () => (await import("@/test/api-mock")).apiModule)
vi.mock("sonner", async () => (await import("@/test/toast")).sonnerModule)
vi.mock("@tauri-apps/plugin-dialog", () => ({ open: dialog.open }))

const MAIN = "11111111-1111-5111-8111-111111111111"
const CMS = "22222222-2222-4222-8222-222222222222"

const shop: Project = project("SHOP", {
  name: "Online Shop",
  resources: { repository: "shop.repository", docs: "shop.docs" },
  repositories: [
    { id: MAIN, key: "main", name: "Online Shop", resource: "shop.repository" },
    {
      id: CMS,
      key: "cms",
      name: "CMS",
      resource: "shop.cms",
      description: "Content",
      remotes: [{ name: "origin", primary: true, remoteUrl: "https://example.com/cms.git" }],
    },
  ],
  defaultRepository: MAIN,
})

const checks: ResourceCheck[] = [
  {
    key: "shop.repository",
    kind: "directory",
    value: "/src/shop",
    status: "ok",
    usedBy: ["SHOP repository", "SHOP repositories.main"],
  },
  {
    key: "shop.cms",
    kind: "directory",
    value: "/src/gone-cms",
    status: "missing",
    usedBy: ["SHOP repositories.cms", "BLOG cms", "BLOG repositories.site"],
  },
]

beforeAll(installDomStubs)
beforeEach(() => {
  resetApi()
  resetToasts()
  dialog.open.mockReset()
  // A build with connections (plugin API 1.14); see the test without.
  vi.stubEnv("VITE_DECKPILOT_PLUGINS", "1")
  vi.stubEnv("VITE_DECKPILOT_CONNECTIONS", "1")
})
afterEach(() => {
  cleanup()
  vi.unstubAllEnvs()
})

const PLUGIN = "deckpilot.git-providers"
const CONNECTION = "cn_01JD7Q0000000000000000000B"

/** A connections client with one usable GitLab connection and one repository there. */
function connections(): ConnectionsClient {
  return {
    listPlugins: vi.fn(() =>
      Promise.resolve([{ id: PLUGIN, name: "Git Providers", state: "enabled" }]),
    ),
    list: vi.fn(() =>
      Promise.resolve({
        plugin: PLUGIN,
        granted: true,
        privateNetworkAllowed: false,
        changesAllowed: false,
        types: [{ id: "gitlab", label: "GitLab", selfHosted: true, auth: [] }],
        connections: [
          {
            id: CONNECTION,
            type: "gitlab",
            displayName: "Work GitLab",
            deployment: "cloud" as const,
            apiUrl: "https://gitlab.com/api/v4",
            webUrl: "https://gitlab.com",
            allowChanges: false,
            privateNetwork: false,
            enabled: true,
            state: "ok" as const,
            isDefault: true,
            hasSecret: true,
            createdAt: 1,
          },
        ],
      }),
    ),
    create: vi.fn(),
    setSecret: vi.fn(),
    update: vi.fn(),
    test: vi.fn(),
    remove: vi.fn(),
    listRepositories: vi.fn(() =>
      Promise.resolve([
        {
          id: "gl:4711",
          path: "shop/main",
          defaultBranch: "main",
          httpUrl: "https://gitlab.com/shop/main.git",
        },
      ]),
    ),
    listRepositoryRemotes: vi.fn(() => Promise.resolve([])),
    resolveRemote: vi.fn(() => Promise.resolve([])),
    setRepositoryRemotes: vi.fn(() => Promise.resolve(null)),
    linkRepositoryRemote: vi.fn(
      (_p: string, _pr: string, _r: string, _plugin: string, remote: RepositoryRemote) =>
        Promise.resolve({ remotes: [remote] }),
    ),
  }
}

async function openEditor(projects: Project[] = [shop], client: ConnectionsClient = connections()) {
  api.getProfile.mockResolvedValue(profileView({ projects }))
  api.checkResources.mockResolvedValue(checks)
  api.updateProject.mockImplementation((_profile, _id, input) =>
    Promise.resolve({
      ...shop,
      repositories: (input.repositories ?? []).map((r) => ({
        id: r.id ?? "x",
        key: r.key,
        name: r.name,
        resource: r.resource ?? `shop.${r.key}`,
        ...(r.description ? { description: r.description } : {}),
      })),
    }),
  )
  const rendered = renderWithApp(
    <ConnectionsClientContext value={client}>
      <ProjectsPage />
    </ConnectionsClientContext>,
  )
  await screen.findByText("Online Shop")
  await rendered.user.click(screen.getByRole("button", { name: "Edit SHOP" }))
  const form = await screen.findByRole("dialog", { name: "Edit SHOP" })
  return { ...rendered, form, client }
}

function row(form: HTMLElement, name: string): HTMLElement {
  return within(form).getByRole("listitem", { name: `Repository ${name}` })
}

describe("Repositories in the project form", () => {
  it("lists the repositories with their folder, status and default", async () => {
    const { form, user } = await openEditor()
    const main = row(form, "Online Shop")
    expect(within(main).getByRole("textbox", { name: "Repository key" })).toHaveValue("main")
    expect(within(main).getByText("/src/shop")).toBeInTheDocument()
    expect(
      within(main).getByRole("radio", { name: "Default repository: Online Shop" }),
    ).toBeChecked()
    const cms = row(form, "CMS")
    // A folder that is gone is shown, never removed.
    expect(within(cms).getByText("Folder not found")).toBeInTheDocument()
    expect(within(cms).getByText("/src/gone-cms")).toBeInTheDocument()
    expect(within(cms).getByRole("textbox", { name: "Description" })).toHaveValue("Content")
    // With repositories, the role/key pairs are the advanced part, collapsed.
    expect(within(form).queryByRole("textbox", { name: "Role" })).not.toBeInTheDocument()
    await user.click(within(form).getByRole("button", { name: "Resource roles (advanced)" }))
    expect(await within(form).findAllByRole("textbox", { name: "Role" })).toHaveLength(2)
  })

  it("saves renames and keeps metadata the form does not edit", async () => {
    const { form, user } = await openEditor()
    const cms = row(form, "CMS")
    const name = within(cms).getByRole("textbox", { name: "Repository name" })
    await user.clear(name)
    await user.type(name, "Content")
    const key = within(form).getAllByRole("textbox", { name: "Repository key" })[1] as HTMLElement
    await user.clear(key)
    await user.type(key, "content")
    await user.click(within(form).getByRole("button", { name: "Save" }))
    await waitFor(() => {
      expect(api.updateProject).toHaveBeenCalled()
    })
    const input = api.updateProject.mock.calls[0]?.[2]
    expect(input).toEqual({
      key: "SHOP",
      name: "Online Shop",
      resources: { repository: "shop.repository", docs: "shop.docs" },
      repositories: [
        { id: MAIN, key: "main", name: "Online Shop", resource: "shop.repository" },
        { id: CMS, key: "content", name: "Content", resource: "shop.cms", description: "Content" },
      ],
      defaultRepository: MAIN,
    })
    // Remotes are never sent: the backend keeps them by id.
    expect(JSON.stringify(input)).not.toContain("remotes")
    expect(api.setResourceBinding).not.toHaveBeenCalled()
    expect(toast.success).toHaveBeenCalledWith("Project saved")
  })

  it("refuses duplicate and invalid keys inline", async () => {
    const { form, user } = await openEditor()
    const key = within(form).getAllByRole("textbox", { name: "Repository key" })[1] as HTMLElement
    await user.clear(key)
    await user.type(key, "main")
    expect(
      within(form).getAllByText("The key “main” is already used in this project."),
    ).toHaveLength(2)
    expect(within(form).getByRole("button", { name: "Save" })).toBeDisabled()
    await user.clear(key)
    await user.type(key, "Not-Valid")
    expect(
      within(form).getByText(
        "Use a lowercase letter, then up to 31 lowercase letters, digits or _.",
      ),
    ).toBeVisible()
    expect(within(form).getByRole("button", { name: "Save" })).toBeDisabled()
    await user.clear(key)
    await user.type(key, "cms_2")
    expect(within(form).getByRole("button", { name: "Save" })).toBeEnabled()
    expect(api.updateProject).not.toHaveBeenCalled()
  })

  it("adds a repository from the native folder picker and binds its folder on save", async () => {
    dialog.open.mockResolvedValue("/home/me/src/Shop Admin")
    const { form, user } = await openEditor()
    await user.click(within(form).getByRole("button", { name: "Add repository…" }))
    expect(dialog.open).toHaveBeenCalledWith({ directory: true, multiple: false })
    const added = row(form, "Shop Admin")
    expect(within(added).getByRole("textbox", { name: "Repository key" })).toHaveValue("shop_admin")
    expect(within(added).getByText("/home/me/src/Shop Admin")).toBeInTheDocument()
    expect(
      within(added).getByText("This folder is set on this computer when you save."),
    ).toBeInTheDocument()
    await user.click(within(form).getByRole("button", { name: "Save" }))
    await waitFor(() => {
      expect(api.setResourceBinding).toHaveBeenCalledWith(
        "shop.shop_admin",
        "directory",
        "/home/me/src/Shop Admin",
      )
    })
    const sent = api.updateProject.mock.calls[0]?.[2].repositories ?? []
    expect(sent).toHaveLength(3)
    // A new one has an id of its own and no resource: the backend makes one.
    expect(sent[2]).toMatchObject({ key: "shop_admin", name: "Shop Admin" })
    expect(sent[2]?.resource).toBeUndefined()
    expect(sent[2]?.id).toMatch(/^[0-9a-f-]{36}$/)
  })

  it("changes a folder with the native picker, bound under the same key on save", async () => {
    dialog.open.mockResolvedValue("/src/cms-moved")
    const { form, user } = await openEditor()
    await user.click(within(row(form, "CMS")).getByRole("button", { name: "Choose folder…" }))
    expect(within(row(form, "CMS")).getByText("/src/cms-moved")).toBeInTheDocument()
    await user.click(within(form).getByRole("button", { name: "Save" }))
    await waitFor(() => {
      expect(api.setResourceBinding).toHaveBeenCalledWith("shop.cms", "directory", "/src/cms-moved")
    })
  })

  it("lists other projects' repositories and roles on the folder, not its own use", async () => {
    const { form, user } = await openEditor()
    await user.click(within(row(form, "CMS")).getByRole("button", { name: "Remove CMS" }))
    const confirm = screen.getByRole("alertdialog", { name: "Remove CMS?" })
    expect(within(confirm).getByText("Also used by BLOG cms")).toBeInTheDocument()
    expect(within(confirm).getByText("Also used by BLOG repositories.site")).toBeInTheDocument()
    expect(within(confirm).queryByText("Also used by SHOP repositories.cms")).toBeNull()
  })

  it("says who else moves with a shared folder when another one is chosen", async () => {
    dialog.open.mockResolvedValue("/src/cms-moved")
    const { form, user } = await openEditor()
    expect(within(row(form, "CMS")).queryByRole("note")).toBeNull()
    await user.click(within(row(form, "CMS")).getByRole("button", { name: "Choose folder…" }))
    expect(within(row(form, "CMS")).getByRole("note")).toHaveTextContent(
      "Also changes the folder for BLOG cms, BLOG repositories.site.",
    )
  })

  it("flags a folder that is gone once, in the row's header", async () => {
    api.resourceStatus.mockResolvedValue("missing")
    const { form } = await openEditor()
    const cms = row(form, "CMS")
    await waitFor(() => {
      expect(api.resourceStatus).toHaveBeenCalledWith("shop.cms")
    })
    expect(within(cms).getAllByText("Folder not found")).toHaveLength(1)
    expect(within(cms).queryByRole("alert")).toBeNull()
  })

  it("leaves the repository a role-only project derives out of a save", async () => {
    // As get_profile shows it: the role's repository, derived, not stored.
    const derived = project("SHOP", {
      name: "Online Shop",
      resources: { repository: "shop.repository" },
      repositories: [{ id: MAIN, key: "main", name: "Online Shop", resource: "shop.repository" }],
      defaultRepository: MAIN,
    })
    const { form, user } = await openEditor([derived])
    // Renamed: the derived repository follows the name, so it is not sent.
    const name = within(form).getByRole("textbox", { name: "Name" })
    await user.clear(name)
    await user.type(name, "Shop")
    // The role pointed elsewhere: the derived repository follows the role.
    await user.click(within(form).getByRole("button", { name: "Resource roles (advanced)" }))
    const key = within(form).getAllByRole("textbox", { name: "Resource key" })[0] as HTMLElement
    await user.clear(key)
    await user.type(key, "shop.other")
    await user.click(within(form).getByRole("button", { name: "Save" }))
    await waitFor(() => {
      expect(api.updateProject).toHaveBeenCalled()
    })
    const input = api.updateProject.mock.calls[0]?.[2]
    expect(input).toEqual({ key: "SHOP", name: "Shop", resources: { repository: "shop.other" } })
  })

  it("does nothing when the folder picker is cancelled", async () => {
    dialog.open.mockResolvedValue(null)
    const { form, user } = await openEditor()
    await user.click(within(form).getByRole("button", { name: "Add repository…" }))
    expect(within(form).getAllByRole("listitem", { name: /^Repository / })).toHaveLength(2)
  })

  it("reorders and marks another default, saying the role follows", async () => {
    const { form, user } = await openEditor()
    await user.click(within(row(form, "CMS")).getByRole("button", { name: "More for CMS" }))
    await user.click(await screen.findByRole("menuitem", { name: "Move up" }))
    await user.click(
      within(row(form, "CMS")).getByRole("radio", { name: "Default repository: CMS" }),
    )
    expect(
      within(form).getByText("Actions that use the repository role will use CMS."),
    ).toBeInTheDocument()
    await user.click(within(form).getByRole("button", { name: "Save" }))
    await waitFor(() => {
      expect(api.updateProject).toHaveBeenCalled()
    })
    const input = api.updateProject.mock.calls[0]?.[2]
    expect(input?.repositories?.map((r) => r.key)).toEqual(["cms", "main"])
    expect(input?.defaultRepository).toBe(CMS)
  })

  it("removes a repository after a confirmation that lists its uses, keeping its folder", async () => {
    const { form, user } = await openEditor()
    await user.click(
      within(row(form, "Online Shop")).getByRole("button", { name: "Remove Online Shop" }),
    )
    const confirm = screen.getByRole("alertdialog", { name: "Remove Online Shop?" })
    expect(
      within(confirm).getByText(
        "The repository role of this project points at its folder and keeps pointing there.",
      ),
    ).toBeInTheDocument()
    // The project's own role is said once, never as another user.
    expect(within(confirm).queryByText("Also used by SHOP repository")).toBeNull()
    expect(within(confirm).queryByText(/^Also used by/)).toBeNull()
    await user.click(within(confirm).getByRole("button", { name: "Remove" }))
    expect(
      await within(form).findByText(
        "The repository role still points at the removed repository's folder.",
      ),
    ).toBeInTheDocument()
    expect(within(form).queryByRole("listitem", { name: "Repository Online Shop" })).toBeNull()
    await user.click(within(form).getByRole("button", { name: "Save" }))
    await waitFor(() => {
      expect(api.updateProject).toHaveBeenCalled()
    })
    const input = api.updateProject.mock.calls[0]?.[2]
    expect(input?.repositories?.map((r) => r.id)).toEqual([CMS])
    expect(input?.defaultRepository).toBeNull()
    // The role and every binding stay.
    expect(input?.resources).toEqual({ repository: "shop.repository", docs: "shop.docs" })
    expect(api.removeResourceBinding).not.toHaveBeenCalled()
  })

  it("keeps the last repository while the repository role would bring it back", async () => {
    const single = { ...shop, repositories: shop.repositories?.slice(0, 1) ?? [] }
    const { form, user } = await openEditor([single])
    const remove = within(row(form, "Online Shop")).getByRole("button", {
      name: "Remove Online Shop",
    })
    expect(remove).toBeDisabled()
    expect(remove).toHaveAttribute(
      "title",
      "Remove the repository role first to remove the last repository.",
    )
    // Without the role, it can go.
    await user.click(within(form).getByRole("button", { name: "Resource roles (advanced)" }))
    const roles = within(form).getAllByRole("textbox", { name: "Role" })
    await user.clear(roles[0] as HTMLElement)
    await user.click(
      within(form).getAllByRole("button", { name: "Remove resource" })[0] as HTMLElement,
    )
    expect(
      within(row(form, "Online Shop")).getByRole("button", { name: "Remove Online Shop" }),
    ).toBeEnabled()
  })

  it("asks before discarding repository changes", async () => {
    const { form, user } = await openEditor()
    const name = within(row(form, "CMS")).getByRole("textbox", { name: "Repository name" })
    await user.type(name, "!")
    await user.click(within(form).getByRole("button", { name: "Cancel" }))
    expect(await screen.findByRole("alertdialog")).toBeInTheDocument()
  })

  it("links a saved repository with the Link remote dialog, written at once", async () => {
    const { form, user, client, context } = await openEditor()
    // The stored remotes are shown; the form never edits them.
    const cms = row(form, "CMS")
    expect(within(cms).getByText("origin")).toBeInTheDocument()
    expect(within(cms).getByText("primary")).toBeInTheDocument()
    expect(within(cms).getByText("https://example.com/cms.git")).toBeInTheDocument()
    const main = row(form, "Online Shop")
    expect(within(main).getByText("No remotes yet.")).toBeInTheDocument()

    await user.click(within(main).getByRole("button", { name: "Link remote for Online Shop" }))
    const linkDialog = within(
      await screen.findByRole("dialog", { name: "Link Online Shop to a remote repository" }),
    )
    await user.click(await linkDialog.findByRole("radio", { name: "Work GitLab" }))
    await user.click(linkDialog.getByRole("button", { name: "Find" }))
    await user.click(await linkDialog.findByRole("button", { name: "shop/main" }))
    await user.click(linkDialog.getByRole("button", { name: "Link" }))
    const expected: RepositoryRemote = {
      name: "origin",
      primary: true,
      connectionId: CONNECTION,
      remoteRepositoryId: "gl:4711",
      remoteUrl: "https://gitlab.com/shop/main.git",
      defaultBranch: "main",
    }
    await waitFor(() => {
      expect(client.linkRepositoryRemote).toHaveBeenCalledWith(
        "profile-1",
        shop.id,
        MAIN,
        PLUGIN,
        expected,
      )
    })
    expect(toast.success).toHaveBeenCalledWith("Remote linked")
    // The project form stays open and shows the link; nothing else is saved.
    await waitFor(() => {
      expect(screen.queryByRole("dialog", { name: /to a remote repository/ })).toBeNull()
    })
    expect(within(row(form, "Online Shop")).getByText("linked (gl:4711)")).toBeInTheDocument()
    expect(client.setRepositoryRemotes).not.toHaveBeenCalled()
    expect(api.updateProject).not.toHaveBeenCalled()
    // Closing asks nothing (the link is saved already) and reloads the list.
    await user.click(within(form).getByRole("button", { name: "Cancel" }))
    expect(screen.queryByRole("alertdialog")).toBeNull()
    await waitFor(() => {
      expect(screen.queryByRole("dialog", { name: "Edit SHOP" })).toBeNull()
    })
    expect(context.refresh).toHaveBeenCalled()
  })

  /** Links Online Shop (MAIN) to gl:4711 through the dialog. */
  async function linkMain(form: HTMLElement, user: AppRender["user"]) {
    await user.click(
      within(row(form, "Online Shop")).getByRole("button", { name: "Link remote for Online Shop" }),
    )
    const linkDialog = within(
      await screen.findByRole("dialog", { name: "Link Online Shop to a remote repository" }),
    )
    await user.click(await linkDialog.findByRole("radio", { name: "Work GitLab" }))
    await user.click(linkDialog.getByRole("button", { name: "Find" }))
    await user.click(await linkDialog.findByRole("button", { name: "shop/main" }))
    await user.click(linkDialog.getByRole("button", { name: "Link" }))
    await within(row(form, "Online Shop")).findByText("linked (gl:4711)")
  }

  it("never sends remotes when the form is saved after a link", async () => {
    const { form, user, context } = await openEditor()
    await linkMain(form, user)
    const name = within(row(form, "CMS")).getByRole("textbox", { name: "Repository name" })
    await user.type(name, "!")
    await user.click(within(form).getByRole("button", { name: "Save" }))
    await waitFor(() => {
      expect(api.updateProject).toHaveBeenCalledTimes(1)
    })
    const sent = api.updateProject.mock.calls[0]?.[2].repositories ?? []
    expect(sent).toHaveLength(2)
    for (const repository of sent) expect(repository).not.toHaveProperty("remotes")
    // Let a second close (if any) run before counting.
    await new Promise((resolve) => setTimeout(resolve, 50))
    // One reload for the save, not a second one for the link.
    await waitFor(() => {
      expect(context.refresh).toHaveBeenCalledTimes(1)
    })
  })

  it("asks before discarding edits made after a link, and reloads", async () => {
    const { form, user, context } = await openEditor()
    await linkMain(form, user)
    const name = within(row(form, "CMS")).getByRole("textbox", { name: "Repository name" })
    await user.type(name, "!")
    await user.click(within(form).getByRole("button", { name: "Cancel" }))
    const ask = within(await screen.findByRole("alertdialog"))
    expect(context.refresh).not.toHaveBeenCalled()
    await user.click(ask.getByRole("button", { name: "Discard" }))
    await waitFor(() => {
      expect(context.refresh).toHaveBeenCalledTimes(1)
    })
    expect(api.updateProject).not.toHaveBeenCalled()
  })

  it("names the remote a typed URL is saved as", async () => {
    const linkedOrigin: Project = {
      ...shop,
      repositories: [
        {
          id: MAIN,
          key: "main",
          name: "Online Shop",
          resource: "shop.repository",
          remotes: [
            {
              name: "origin",
              primary: true,
              connectionId: CONNECTION,
              remoteRepositoryId: "gl:4711",
            },
          ],
        },
        { id: CMS, key: "cms", name: "CMS", resource: "shop.cms" },
      ],
    }
    const { form } = await openEditor([linkedOrigin])
    expect(
      within(row(form, "Online Shop")).getByText(
        "Typed by hand and saved as the remote upstream. Links made with Link remote… stay as they are.",
      ),
    ).toBeInTheDocument()
    expect(within(row(form, "CMS")).getByText(/saved as the remote origin\./)).toBeInTheDocument()
  })

  it("shows stored remote text without invisible format characters", async () => {
    const spoofed: Project = {
      ...shop,
      repositories: [
        { id: MAIN, key: "main", name: "Online Shop", resource: "shop.repository" },
        {
          id: CMS,
          key: "cms",
          name: "CMS",
          resource: "shop.cms",
          remotes: [{ name: "origin", remoteUrl: "https://example.com/\u202egnp.cms.git" }],
        },
      ],
    }
    const { form } = await openEditor([spoofed])
    expect(
      within(row(form, "CMS")).getByText("https://example.com/gnp.cms.git"),
    ).toBeInTheDocument()
  })

  it("writes nothing when the Link remote dialog is cancelled", async () => {
    const { form, user, client, context } = await openEditor()
    await user.click(within(row(form, "CMS")).getByRole("button", { name: "Link remote for CMS" }))
    const linkDialog = within(
      await screen.findByRole("dialog", { name: "Link CMS to a remote repository" }),
    )
    await user.click(linkDialog.getByRole("button", { name: "Cancel" }))
    expect(client.linkRepositoryRemote).not.toHaveBeenCalled()
    // The project form is still open, unchanged.
    expect(screen.getByRole("dialog", { name: "Edit SHOP" })).toBeInTheDocument()
    await user.click(within(form).getByRole("button", { name: "Cancel" }))
    expect(screen.queryByRole("alertdialog")).toBeNull()
    expect(context.refresh).not.toHaveBeenCalled()
  })

  it("links only repositories that are saved", async () => {
    dialog.open.mockResolvedValue("/home/me/src/Shop Admin")
    const { form, user } = await openEditor()
    await user.click(within(form).getByRole("button", { name: "Add repository…" }))
    const added = within(row(form, "Shop Admin")).getByRole("button", {
      name: "Link remote for Shop Admin",
    })
    expect(added).toBeDisabled()
    expect(added).toHaveAttribute("title", "Save the project first to link a remote.")
    expect(
      within(row(form, "CMS")).getByRole("button", { name: "Link remote for CMS" }),
    ).toBeEnabled()
  })

  it("cannot link in a project that is not saved yet", async () => {
    dialog.open.mockResolvedValue("/home/me/src/blog")
    api.getProfile.mockResolvedValue(profileView({ projects: [shop] }))
    api.checkResources.mockResolvedValue(checks)
    const { user, titlebarAction } = renderWithApp(
      <ConnectionsClientContext value={connections()}>
        <ProjectsPage />
      </ConnectionsClientContext>,
    )
    await screen.findByText("Online Shop")
    await titlebarAction("projects.new")
    const form = await screen.findByRole("dialog", { name: "New project" })
    await user.click(within(form).getByRole("button", { name: "Add repository…" }))
    expect(
      within(row(form, "blog")).getByRole("button", { name: "Link remote for blog" }),
    ).toBeDisabled()
  })

  it("offers no Link remote in a build without connections (plugin API 1.14), only the remotes", async () => {
    for (const [plugins, connections] of [
      ["1", ""],
      ["", "1"],
      ["", ""],
    ]) {
      vi.stubEnv("VITE_DECKPILOT_PLUGINS", plugins)
      vi.stubEnv("VITE_DECKPILOT_CONNECTIONS", connections)
      const { form, client } = await openEditor()
      expect(within(form).queryByRole("button", { name: /^Link remote/ })).toBeNull()
      // The stored remote is still shown, under its heading.
      expect(within(row(form, "CMS")).getByText("https://example.com/cms.git")).toBeInTheDocument()
      expect(within(row(form, "CMS")).getByText("Remotes")).toBeInTheDocument()
      // A repository without remotes has no Remotes section to fill.
      expect(within(row(form, "Online Shop")).queryByText("Remotes")).toBeNull()
      expect(within(form).queryByText("No remotes yet.")).toBeNull()
      expect(client.listPlugins).not.toHaveBeenCalled()
      cleanup()
    }
  })

  it("shows a project's repositories in the list", async () => {
    api.getProfile.mockResolvedValue(profileView({ projects: [shop] }))
    api.checkResources.mockResolvedValue(checks)
    renderWithApp(<ProjectsPage />)
    expect(await screen.findByText("Repositories: main (default), cms")).toBeInTheDocument()
  })
})

describe("repository helpers", () => {
  it("proposes a unique key from a folder name", () => {
    expect(proposeKey("Shop Admin", [])).toBe("shop_admin")
    expect(proposeKey("Żółć-API", [])).toBe("zolc_api")
    expect(proposeKey("2024 site", [])).toBe("repo_2024_site")
    expect(proposeKey("!!!", [])).toBe("repo")
    expect(proposeKey("cms", ["cms", "cms_2"])).toBe("cms_3")
    const long = proposeKey("x".repeat(40), ["x".repeat(32)])
    expect(long).toBe(`${"x".repeat(30)}_2`)
    expect(long).toHaveLength(32)
  })

  it("checks keys, names and descriptions like the backend", () => {
    const more = {
      remoteUrl: "",
      ide: { kind: "project" as const, executable: "", args: "" },
      workingDirectory: "",
      commands: [],
    }
    const rows: RepositoryRow[] = [
      {
        id: "a",
        key: "main",
        name: "A",
        description: "",
        resource: null,
        pendingPath: null,
        ...more,
      },
      {
        id: "b",
        key: "main",
        name: "x".repeat(65),
        description: "",
        resource: null,
        pendingPath: null,
        ...more,
      },
      {
        id: "c",
        key: "Bad",
        name: "C",
        description: "d".repeat(501),
        resource: null,
        pendingPath: null,
        ...more,
      },
    ]
    expect(rowProblems(rows, 0)).toEqual({ key: "duplicate" })
    expect(rowProblems(rows, 1)).toEqual({ key: "duplicate", name: "tooLong" })
    expect(rowProblems(rows, 2)).toEqual({ key: "invalid", description: "tooLong" })
  })

  it("checks remote URLs, working folders and IDE programs like deckpilot-core", () => {
    for (const ok of [
      "https://gitlab.example.com/plg/www.git",
      "http://git.example.com/plg/www.git",
      "ssh://git@gitlab.example.com:2222/plg/www.git",
      "git://git.example.com/plg/www.git",
      "git@gitlab.example.com:plg/www.git",
    ]) {
      expect(remoteUrlProblem(ok)).toBeNull()
    }
    for (const bad of [
      "gitlab.example.com/plg/www",
      "https://owner@gitlab.example.com/plg/www.git",
      "https://gitlab.example.com/plg/www.git#main",
      "git@gitlab.example.com:/abs",
      "https://gitlab.example.com/plg/my repo.git",
    ]) {
      expect(remoteUrlProblem(bad)).toBe("invalid")
    }
    expect(remoteUrlProblem(`https://example.com/${"x".repeat(2048)}`)).toBe("tooLong")
    expect(workingDirectoryProblem("src/Modules")).toBeNull()
    expect(workingDirectoryProblem("/src")).toBe("absolute")
    expect(workingDirectoryProblem("C:\\src")).toBe("absolute")
    expect(workingDirectoryProblem("src/../..")).toBe("parent")
    for (const bad of ["./src", "src/", "src//app", "src\\app", "src/a:b", "src./app", "app /x"]) {
      expect(workingDirectoryProblem(bad)).toBe("invalid")
    }
    expect(executableProblem("/Applications/PhpStorm.app")).toBeNull()
    expect(executableProblem("C:\\Program Files\\JetBrains\\phpstorm64.exe")).toBeNull()
    expect(executableProblem("phpstorm")).toBe("relative")
    expect(executableProblem("C:\\tools\\code.CMD. ")).toBe("script")
    expect(joined("/src/Projekty źródła/PLG", "app", "tests/unit")).toBe(
      "/src/Projekty źródła/PLG/app/tests/unit",
    )
    expect(joined("/src/plg/", "", "")).toBe("/src/plg/")
  })
})
