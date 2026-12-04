// @vitest-environment jsdom
import "@testing-library/jest-dom/vitest"

import { cleanup, screen, waitFor, within } from "@testing-library/react"
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest"

import { KeyEffectsSettings } from "@/settings/key-effects/key-effects-settings"
import { api, resetApi } from "@/test/api-mock"
import { installDomStubs } from "@/test/dom"
import { LIMITS, TERMINAL_STATUS_ENTRY, customEntry } from "@/test/key-effects"
import { renderWithApp } from "@/test/render"

vi.mock("@/lib/api", async () => (await import("@/test/api-mock")).apiModule)
vi.mock("sonner", () => ({ toast: { success: vi.fn(), error: vi.fn(), warning: vi.fn() } }))

let reducedMotion = false

beforeAll(() => {
  installDomStubs()
  window.matchMedia = vi.fn().mockImplementation((query: string) => ({
    matches: query.includes("reduced-motion") ? reducedMotion : false,
    addEventListener: vi.fn(),
    removeEventListener: vi.fn(),
  }))
})
beforeEach(() => {
  resetApi()
  reducedMotion = false
  api.keyEffectLimits.mockResolvedValue(LIMITS)
  api.previewKeyEffect.mockResolvedValue({
    frames: [
      { image: "data:image/png;base64,on", durationMs: 120 },
      { image: "data:image/png;base64,off", durationMs: 120 },
    ],
    looping: false,
    durationMs: 240,
    still: "data:image/png;base64,still",
  })
})
afterEach(cleanup)

const deploy = customEntry("Deploy", {
  useCount: 2,
  uses: [
    { kind: "action", name: "Start server" },
    { kind: "workflow", name: "Release", profile: "Work" },
  ],
})
const spare = customEntry("Spare")

function rows() {
  return within(screen.getByRole("list", { name: "Effect profiles" })).getAllByRole("listitem", {
    name: undefined,
  })
}

describe("Key effects settings", () => {
  it("lists the built-in profile first, then the user's with where each is used", async () => {
    api.listEffectProfiles.mockResolvedValue([TERMINAL_STATUS_ENTRY, deploy, spare])
    renderWithApp(<KeyEffectsSettings />)
    expect(await screen.findByText("Terminal status")).toBeInTheDocument()
    expect(screen.getByText("Built-in")).toBeInTheDocument()
    expect(screen.getByText("Used in 2 places")).toBeInTheDocument()
    expect(
      screen.getByText(
        "It is used, so it cannot be deleted: action “Start server”, workflow “Release” of Work.",
      ),
    ).toBeInTheDocument()
    expect(rows().length).toBeGreaterThanOrEqual(3)
  })

  it("does not offer to delete a used profile and deletes an unused one", async () => {
    api.listEffectProfiles.mockResolvedValue([TERMINAL_STATUS_ENTRY, deploy, spare])
    api.deleteEffectProfile.mockResolvedValue(null)
    const { user } = renderWithApp(<KeyEffectsSettings />)
    await screen.findByText("Deploy")
    await user.click(screen.getByRole("button", { name: "Actions for Deploy" }))
    expect(screen.getByRole("menuitem", { name: "Delete" })).toHaveAttribute("data-disabled")
    await user.keyboard("{Escape}")
    await user.click(screen.getByRole("button", { name: "Actions for Spare" }))
    await user.click(screen.getByRole("menuitem", { name: "Delete" }))
    await user.click(await screen.findByRole("button", { name: "Delete" }))
    await waitFor(() => {
      expect(api.deleteEffectProfile).toHaveBeenCalledWith(spare.profile.id)
    })
    // The built-in one has neither rename nor delete.
    await user.click(screen.getByRole("button", { name: "Actions for Terminal status" }))
    expect(screen.queryByRole("menuitem", { name: "Delete" })).not.toBeInTheDocument()
    expect(screen.queryByRole("menuitem", { name: "Rename" })).not.toBeInTheDocument()
  })

  it("duplicates a profile as a new one with a name of its own", async () => {
    api.listEffectProfiles.mockResolvedValue([TERMINAL_STATUS_ENTRY, deploy])
    api.saveEffectProfile.mockResolvedValue(customEntry("Terminal status (copy)"))
    const { user } = renderWithApp(<KeyEffectsSettings />)
    await screen.findByText("Terminal status")
    await user.click(screen.getByRole("button", { name: "Actions for Terminal status" }))
    await user.click(screen.getByRole("menuitem", { name: "Duplicate" }))
    await waitFor(() => {
      expect(api.saveEffectProfile).toHaveBeenCalled()
    })
    const [profile, revision] = api.saveEffectProfile.mock.calls[0] ?? []
    expect(revision).toBeNull()
    expect(profile).not.toHaveProperty("id")
    expect(profile?.name).toBe("Terminal status (copy)")
    expect(profile?.running).toEqual(TERMINAL_STATUS_ENTRY.profile.running)
  })

  it("shows a built-in profile read-only with a way to duplicate it", async () => {
    api.listEffectProfiles.mockResolvedValue([TERMINAL_STATUS_ENTRY])
    const { user } = renderWithApp(<KeyEffectsSettings />)
    await user.click(await screen.findByRole("button", { name: "View" }))
    expect(
      screen.getByText(
        "Built-in profiles cannot be changed. Duplicate it to make one of your own.",
      ),
    ).toBeInTheDocument()
    expect(screen.getByLabelText("Name")).toHaveAttribute("readonly")
    expect(screen.queryByRole("button", { name: "Save" })).not.toBeInTheDocument()
    expect(screen.getByRole("button", { name: "Duplicate to change" })).toBeInTheDocument()
    // Each state has its preview, drawn by the backend with the device's timing.
    await waitFor(() => {
      expect(api.previewKeyEffect).toHaveBeenCalledTimes(4)
    })
    expect(api.previewKeyEffect).toHaveBeenCalledWith(
      TERMINAL_STATUS_ENTRY.profile.running,
      expect.any(Number),
      false,
    )
  })

  it("saves an edit from the revision it was opened at, and refuses values out of range", async () => {
    api.listEffectProfiles.mockResolvedValue([TERMINAL_STATUS_ENTRY, spare])
    api.saveEffectProfile.mockResolvedValue(spare)
    const { user } = renderWithApp(<KeyEffectsSettings />)
    await user.click(await screen.findByRole("button", { name: "Edit" }))
    const save = screen.getByRole("button", { name: "Save" })
    expect(save).toBeDisabled()
    // Succeeded: a flash, with 11 flashes (over the engine's 10).
    await user.click(screen.getByRole("switch", { name: "Succeeded: Show an effect" }))
    const succeeded = within(screen.getByRole("region", { name: "Succeeded" }))
    const flashes = succeeded.getByLabelText("Flashes")
    await user.clear(flashes)
    await user.type(flashes, "11")
    expect(await succeeded.findByText("Flashes must be 1–10.")).toBeInTheDocument()
    expect(save).toBeDisabled()
    await user.clear(flashes)
    await user.type(flashes, "3")
    await user.clear(screen.getByLabelText("Name"))
    await user.type(screen.getByLabelText("Name"), "Spare, edited")
    expect(save).toBeEnabled()
    await user.click(save)
    await waitFor(() => {
      expect(api.saveEffectProfile).toHaveBeenCalled()
    })
    const [profile, revision] = api.saveEffectProfile.mock.calls[0] ?? []
    expect(revision).toBe(3)
    expect(profile).toMatchObject({
      id: spare.profile.id,
      name: "Spare, edited",
      succeeded: { type: "flash", count: 3, color: "#22c55e" },
    })
  })

  it("asks a completion to end by itself", async () => {
    api.listEffectProfiles.mockResolvedValue([TERMINAL_STATUS_ENTRY, spare])
    const { user } = renderWithApp(<KeyEffectsSettings />)
    await user.click(await screen.findByRole("button", { name: "Edit" }))
    await user.click(screen.getByRole("switch", { name: "Cancelled: Show an effect" }))
    const cancelled = within(screen.getByRole("region", { name: "Cancelled" }))
    expect(cancelled.getByLabelText("Flashes")).toBeInTheDocument()
    // A pulse for Cancelled comes with its end, which it needs.
    await user.click(screen.getByRole("combobox", { name: "Cancelled: Effect" }))
    await user.click(await screen.findByRole("option", { name: "Pulse" }))
    expect(cancelled.getByLabelText("Ends after (ms)")).toHaveValue(3000)
    await user.clear(cancelled.getByLabelText("Ends after (ms)"))
    expect(await cancelled.findByText("Ends after (ms) must be 1000–86400000.")).toBeInTheDocument()
  })

  it("shows one still frame when motion is reduced", async () => {
    reducedMotion = true
    api.listEffectProfiles.mockResolvedValue([TERMINAL_STATUS_ENTRY])
    const { user } = renderWithApp(<KeyEffectsSettings />)
    await user.click(await screen.findByRole("button", { name: "View" }))
    await waitFor(() => {
      expect(
        document.querySelectorAll("[data-slot=effect-frame][src='data:image/png;base64,still']"),
      ).toHaveLength(4)
    })
    expect(screen.getAllByText("Still frame (reduced motion)")).toHaveLength(4)
  })

  it("says when the agent is not running", async () => {
    api.listEffectProfiles.mockRejectedValue({
      code: "invalid.effectsAgentNotRunning",
      message: "start the DeckPilot agent to manage key effect profiles",
    })
    renderWithApp(<KeyEffectsSettings />)
    expect(
      await screen.findByText(/start the DeckPilot agent to manage key effect profiles/i),
    ).toBeInTheDocument()
  })
})
