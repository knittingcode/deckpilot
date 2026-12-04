import type { KeyEffectEntry } from "@/lib/types"

import { useEffectFrames, useEffectPlayback } from "./use-effect-playback"

/**
 * The border an effect draws over one key of the editor's device mirror,
 * from the same timing and compositor as the device (`previewKeyEffect`
 * with `overlay`), playing from where the effect is. Nothing once it is
 * over; one still frame with reduced motion.
 */
export function EffectOverlay({
  entry,
  keyPixels,
}: {
  entry: KeyEffectEntry
  keyPixels: number | null
}) {
  const preview = useEffectFrames(entry.spec, keyPixels, true, 0)
  const image = useEffectPlayback(preview, entry.instance, entry.elapsedMs, entry.endsMs ?? null)
  if (!image) return null
  return (
    <img
      src={image}
      alt=""
      aria-hidden
      draggable={false}
      data-slot="key-effect-overlay"
      data-layer={entry.layer}
      className="pointer-events-none absolute inset-0 size-full"
    />
  )
}
