import { usePrefersReducedMotion } from "@/hooks/use-reduced-motion"
import { useTranslation } from "@/i18n"
import type { EffectSpec } from "@/lib/types"
import { cn } from "@/lib/utils"

import { useEffectFrames, useEffectPlayback } from "./use-effect-playback"

/** How long the settings preview shows the plain key before a finished effect plays again. */
export const REPLAY_GAP_MS = 900

/**
 * A sample key showing `spec` as the device would (the settings page's
 * live preview): flashes play and, once over, play again after a pause; a
 * pulse loops. With reduced motion, one still frame.
 */
export function EffectPreview({
  spec,
  label,
  size = 72,
  className,
}: {
  spec: EffectSpec | null
  /** What the preview shows, for screen readers. */
  label: string
  /** CSS pixels. */
  size?: number
  className?: string
}) {
  const { t } = useTranslation()
  const ratio = typeof window === "undefined" ? 1 : window.devicePixelRatio || 1
  const preview = useEffectFrames(spec, Math.round(size * ratio))
  // Each new spec plays from its start, once its frames are there.
  const run = `${spec ? JSON.stringify(spec) : ""}|${preview ? "ready" : "waiting"}`
  const image = useEffectPlayback(preview, run, 0, null, REPLAY_GAP_MS)
  const reduced = usePrefersReducedMotion()
  return (
    <figure
      data-slot="effect-preview"
      data-reduced-motion={reduced || undefined}
      className={cn("grid justify-items-center gap-1", className)}
    >
      <div
        role="img"
        aria-label={label}
        className="relative overflow-hidden rounded-[18%] bg-device-face"
        style={{ width: size, height: size }}
      >
        {image ? (
          <img
            src={image}
            alt=""
            draggable={false}
            data-slot="effect-frame"
            className="absolute inset-0 size-full"
          />
        ) : null}
      </div>
      {reduced && (
        <figcaption className="text-caption text-muted-foreground">
          {t("settings:keyEffects.preview.reducedMotion")}
        </figcaption>
      )}
    </figure>
  )
}
