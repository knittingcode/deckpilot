// Assigning from the Action Library without dragging (WCAG 2.5.7): Enter
// on a library entry puts it where a drop would, on the gesture whose
// "Add action" opened the library, else on the selected control. The
// editor provides it; the library's entries and the gesture cards use it.
// A placement is delivered to the editor's drop handler and to every
// listener a drop target registered, as dnd-kit delivers a drop.

import type { DragEndEvent } from "@dnd-kit/core"
import { createContext, useContext, useEffect, useEffectEvent } from "react"

import type { DragSource } from "./editing"

/**
 * A drop target's handling of a placement: whether it put something
 * there (`false` when it is not its target, refused, cancelled or failed).
 */
export type PlacementListener = (event: DragEndEvent) => Promise<boolean> | boolean

export interface KeyboardPlacement {
  /** What Enter on an entry assigns it to, in words; `null` while nothing can be. */
  target: string | null
  /** The id of the (visually hidden) text that says what Enter does now. */
  hintId: string
  /** Puts `source` (the draggable `id`, named `name`) where Enter assigns it. */
  place: (source: DragSource, id: string, name: string) => void
  /** "Add action" on the empty card of `slot` (named `name`): the next Enter assigns there. */
  chooseSlot: (slot: string, name: string) => void
  /** Listens for placements, as `useDndMonitor` listens for drops; the same function on every render. */
  subscribe: (listener: PlacementListener) => () => void
}

export const KeyboardPlacementContext = createContext<KeyboardPlacement | null>(null)

export function useKeyboardPlacement(): KeyboardPlacement | null {
  return useContext(KeyboardPlacementContext)
}

/** Calls `onPlace` for every placement made with the keyboard, like a drop. */
export function useKeyboardPlacements(onPlace: PlacementListener) {
  const subscribe = useKeyboardPlacement()?.subscribe
  const listener = useEffectEvent(onPlace)
  useEffect(() => subscribe?.((event) => listener(event)), [subscribe])
}

/** The drop event a placement stands for: `id` (carrying `source`) over `over`. */
export function placementEvent(source: DragSource, id: string, over: string): DragEndEvent {
  return {
    active: { id, data: { current: source } },
    over: { id: over },
  } as unknown as DragEndEvent
}
