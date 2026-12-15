// @vitest-environment jsdom
import "@testing-library/jest-dom/vitest"

import { act, cleanup, render } from "@testing-library/react"
import { afterEach, describe, expect, it } from "vitest"

import { i18n } from "@/i18n"
import { installDomStubs } from "@/test/dom"

import { Toaster } from "./sonner"

installDomStubs()

afterEach(async () => {
  cleanup()
  await i18n.changeLanguage("en")
})

const region = () => document.querySelector("section[aria-label]")?.getAttribute("aria-label")

describe("the toasts' region", () => {
  it("is named in the window's language", async () => {
    render(<Toaster />)
    expect(region()).toMatch(/^Notifications /)
    await act(async () => {
      await i18n.changeLanguage("pl")
    })
    expect(region()).toMatch(/^Powiadomienia /)
  })
})
