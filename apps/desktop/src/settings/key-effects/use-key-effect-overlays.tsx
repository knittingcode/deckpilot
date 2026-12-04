import { listen } from "@tauri-apps/api/event"
import { type ReactNode, useEffect, useMemo, useState } from "react"

import { api } from "@/lib/api"
import { controlKey } from "@/lib/layout-model"
import type { AgentConnection, DeviceInfo, KeyEffectEntry, KeyEffectsEvent } from "@/lib/types"

import { EffectOverlay } from "./effect-overlay"

/** The backend's event with a {@link KeyEffectsEvent} (commands/key_effects.rs). */
export const KEY_EFFECTS_EVENT = "key-effects"

const NONE: KeyEffectEntry[] = []

/**
 * The key effects the agent draws on `device` while it shows page `pageId`
 * of layout `layoutId` (`watchKeyEffects`, IPC protocol 28), as overlays
 * for the Device Canvas by control key: the editor mirrors what the keys
 * show. One watch at a time, set up again when the page or device change
 * or the agent comes back, stopped when the editor goes away. Nothing is
 * asked without a connected device or an agent of protocol 28.
 */
export function useKeyEffectOverlays({
  agent,
  device,
  layoutId,
  pageId,
  keyPixels,
}: {
  agent: AgentConnection | null
  device: DeviceInfo | null
  layoutId: string
  pageId: string
  keyPixels: number | null
}): Map<string, ReactNode> {
  const supported = agent?.running === true && agent.capabilities?.includes("keyEffects") === true
  const connected = device?.state === "connected"
  const model = device?.id.model ?? ""
  const serial = device?.id.serial ?? ""
  const key = [model, serial, layoutId, pageId].join("|")
  const watching = supported && connected && model !== ""
  const [state, setState] = useState<{ key: string; effects: KeyEffectEntry[] }>({
    key: "",
    effects: NONE,
  })
  useEffect(() => {
    if (!watching) return
    let active = true
    let watch: number | null = null
    const early: KeyEffectsEvent[] = []
    const apply = (event: KeyEffectsEvent) => {
      setState({ key, effects: event.kind === "effects" ? event.effects : NONE })
    }
    const stop = listen<KeyEffectsEvent>(KEY_EFFECTS_EVENT, ({ payload }) => {
      if (!active) return
      if (watch === null) early.push(payload)
      else if (payload.watch === watch) apply(payload)
    })
    void stop.then(() => {
      if (!active) return
      api.watchKeyEffects({ model, serial }, layoutId, pageId).then(
        (number) => {
          if (!active) return
          watch = number
          for (const event of early.splice(0)) if (event.watch === number) apply(event)
        },
        () => undefined,
      )
    })
    return () => {
      active = false
      void stop.then((unlisten) => {
        unlisten()
      })
      api.watchKeyEffects(null, null, null).catch(() => undefined)
    }
    // `key` and `watching` cover every input of the watch.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [key, watching])
  const effects = watching && state.key === key ? state.effects : NONE
  return useMemo(() => {
    const overlays = new Map<string, ReactNode>()
    for (const entry of effects) {
      overlays.set(
        controlKey(entry.control),
        <EffectOverlay key={entry.instance} entry={entry} keyPixels={keyPixels} />,
      )
    }
    return overlays
  }, [effects, keyPixels])
}
