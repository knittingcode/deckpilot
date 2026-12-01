// jsdom has no layout: every element measures 0 × 0. React Flow needs a
// size for its nodes and canvas (the zoom pane's size too: without one an
// animated viewport change divides 0 by 0). These stubs give them one;
// everything else stays React Flow's own code.
//
//   beforeAll(installCanvasLayout)
//   afterAll(removeCanvasLayout)

import { vi } from "vitest"

import { installDomStubs } from "@/test/dom"

export const NODE_SIZE = { width: 180, height: 60 }
export const CANVAS_SIZE = { width: 1000, height: 600 }

const restore: (() => void)[] = []

function stubProperty(target: object, key: PropertyKey, descriptor: PropertyDescriptor) {
  const previous = Object.getOwnPropertyDescriptor(target, key)
  Object.defineProperty(target, key, { configurable: true, ...descriptor })
  restore.push(() => {
    if (previous) Object.defineProperty(target, key, previous)
    else Reflect.deleteProperty(target, key)
  })
}

export function installCanvasLayout() {
  installDomStubs()
  const node = (element: HTMLElement) => element.classList.contains("react-flow__node")
  stubProperty(HTMLElement.prototype, "offsetWidth", {
    get(this: HTMLElement) {
      return node(this) ? NODE_SIZE.width : CANVAS_SIZE.width
    },
  })
  stubProperty(HTMLElement.prototype, "offsetHeight", {
    get(this: HTMLElement) {
      return node(this) ? NODE_SIZE.height : CANVAS_SIZE.height
    },
  })
  stubProperty(HTMLElement.prototype, "clientWidth", { get: () => CANVAS_SIZE.width })
  stubProperty(HTMLElement.prototype, "clientHeight", { get: () => CANVAS_SIZE.height })
  const canvas = (element: Element) =>
    element.classList.contains("react-flow") || element.classList.contains("react-flow__renderer")
  stubProperty(Element.prototype, "getBoundingClientRect", {
    value(this: Element) {
      return canvas(this) ? new DOMRect(0, 0, CANVAS_SIZE.width, CANVAS_SIZE.height) : new DOMRect()
    },
  })
  if (!("DOMMatrixReadOnly" in globalThis)) {
    vi.stubGlobal(
      "DOMMatrixReadOnly",
      class {
        m22: number
        constructor(transform?: string) {
          const scale = /scale\(([\d.]+)\)/.exec(transform ?? "")
          this.m22 = scale ? Number(scale[1]) : 1
        }
      },
    )
  }
  // Elements are measured when they are observed: report at once.
  vi.stubGlobal(
    "ResizeObserver",
    class {
      readonly callback: ResizeObserverCallback
      constructor(callback: ResizeObserverCallback) {
        this.callback = callback
      }
      observe(target: Element) {
        const contentRect = target.getBoundingClientRect()
        const entry = { target, contentRect } as ResizeObserverEntry
        this.callback([entry], this)
      }
      unobserve() {}
      disconnect() {}
    },
  )
}

export function removeCanvasLayout() {
  for (const undo of restore.splice(0).reverse()) undo()
  vi.unstubAllGlobals()
}
