import { useEffect, useRef, useState } from "react"

import { usePrefersReducedMotion } from "@/hooks/use-reduced-motion"
import { api } from "@/lib/api"
import type { EffectSpec, KeyEffectPreview } from "@/lib/types"

import { frameAt, nextChangeIn } from "./model"

/**
 * The frames of `spec` as the device shows them (`previewKeyEffect`: the
 * device's timing and compositor), made again `delayMs` after the last
 * change of the spec. `null` until they arrive, or when the spec is
 * refused.
 */
export function useEffectFrames(
  spec: EffectSpec | null,
  keyPixels: number | null,
  overlay = false,
  delayMs = 250,
): KeyEffectPreview | null {
  const key = spec ? JSON.stringify(spec) : ""
  const [made, setMade] = useState<{ key: string; preview: KeyEffectPreview | null } | null>(null)
  useEffect(() => {
    if (!key) return
    let cancelled = false
    const timer = setTimeout(() => {
      void api
        .previewKeyEffect(JSON.parse(key) as EffectSpec, keyPixels, overlay)
        .then(
          (preview) => preview,
          () => null,
        )
        .then((preview) => {
          if (!cancelled) setMade({ key, preview })
        })
    }, delayMs)
    return () => {
      cancelled = true
      clearTimeout(timer)
    }
  }, [key, keyPixels, overlay, delayMs])
  return made && made.key === key ? made.preview : null
}

/**
 * The image of `preview` to show now, for an effect that had run
 * `elapsedMs` when `run` (its identity, e.g. its instance) was first seen,
 * and ends `endsMs` after its start if that is earlier than its own end;
 * `null` when it is over. While the frames are on their way nothing ticks;
 * the time that took is added when they arrive, so the effect plays from
 * where it is. With reduced motion the one still frame stands for it until
 * it ends. `replayGapMs`: a finished effect starts again after this pause
 * (the settings preview).
 */
export function useEffectPlayback(
  preview: KeyEffectPreview | null,
  run: string,
  elapsedMs = 0,
  endsMs: number | null = null,
  replayGapMs: number | null = null,
): string | null {
  const reduced = usePrefersReducedMotion()
  const [clock, setClock] = useState({ run, t: elapsedMs })
  // Another effect plays from where it is.
  if (clock.run !== run) setClock({ run, t: elapsedMs })
  const t = clock.run === run ? clock.t : elapsedMs
  const end = endsMs ?? preview?.durationMs ?? null
  // Since when this run waits for its frames (no timer runs meanwhile).
  const waiting = useRef<{ run: string; since: number } | null>(null)
  useEffect(() => {
    if (!preview) {
      if (waiting.current?.run !== run) waiting.current = { run, since: performance.now() }
      return
    }
    const waited = waiting.current?.run === run ? waiting.current.since : null
    waiting.current = null
    if (waited !== null) {
      // The time the frames took, at once.
      const timer = setTimeout(() => {
        setClock((current) =>
          current.run !== run ? current : { run, t: current.t + (performance.now() - waited) },
        )
      }, 0)
      return () => {
        clearTimeout(timer)
      }
    }
    let wait: number | null
    let restart = false
    if (reduced) wait = end === null || t >= end ? null : end - t
    else wait = nextChangeIn(preview, t, endsMs)
    if (wait === null) {
      if (replayGapMs === null) return
      wait = replayGapMs
      restart = true
    }
    const measured = performance.now()
    const timer = setTimeout(() => {
      setClock((current) =>
        current.run !== run
          ? current
          : { run, t: restart ? 0 : current.t + (performance.now() - measured) },
      )
    }, wait)
    return () => {
      clearTimeout(timer)
    }
  }, [preview, run, t, end, endsMs, reduced, replayGapMs])
  if (!preview || (end !== null && t >= end)) return null
  if (reduced) return preview.still
  const index = frameAt(preview, t, endsMs)
  return index === null ? null : (preview.frames[index]?.image ?? null)
}
