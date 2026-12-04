// The action editor's "Key appearance during execution" section of a
// "Run in terminal" action (docs/key-effects.md, "Automatic feedback"):
// whether the key that started the program shows its state, and with which
// key appearance profile. Off unless the user turns it on: the parameter
// is written only then, so existing actions and new ones stay as they are.

import { Checkbox } from "@/components/ui/checkbox"
import { Label } from "@/components/ui/label"
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select"
import { useAsync } from "@/hooks/use-async"
import { type TranslationKey, useTranslation } from "@/i18n"
import { api } from "@/lib/api"
import type { EffectProfileEntry, ParameterValue } from "@/lib/types"

/** `terminal.run`'s parameter (`deckpilot_modules::terminal::KEY_FEEDBACK`). */
export const KEY_FEEDBACK = "keyFeedback"
/** The built-in profile: yellow pulse, then green, red or grey flashes. */
export const TERMINAL_STATUS_PROFILE = "builtin:terminal-status"

/** The profile `value` names; `null` when feedback is off. */
function feedbackProfile(value: ParameterValue | undefined): string | null {
  if (value?.type !== "text" && value?.type !== "choice") return null
  const id = value.value.trim()
  return id === "" ? null : id
}

const STATES = [
  { label: "workspace:terminal.keyFeedback.states.running", colour: "#facc15" },
  { label: "workspace:terminal.keyFeedback.states.succeeded", colour: "#22c55e" },
  { label: "workspace:terminal.keyFeedback.states.failed", colour: "#dc2626" },
  { label: "workspace:terminal.keyFeedback.states.cancelled", colour: "#9ca3af" },
] as const satisfies readonly { label: TranslationKey; colour: string }[]

export function KeyFeedbackSection({
  value,
  idPrefix,
  onChange,
}: {
  value: ParameterValue | undefined
  idPrefix: string
  onChange: (next: ParameterValue) => void
}) {
  const { t } = useTranslation()
  const profile = feedbackProfile(value)
  const id = `${idPrefix}-key-feedback`
  // The built-in profile and the user's own (Settings › Key effects); a
  // saved id no profile has (deleted, or from a newer version) is shown as
  // it is, never replaced. Without the agent, the built-in one only.
  const listed = useAsync(
    () =>
      Promise.resolve(api.listEffectProfiles()).then(
        (entries: EffectProfileEntry[] | undefined) => entries ?? [],
      ),
    "key-feedback-profiles",
  )
  const names = new Map<string, string>(
    (listed.state.status === "ready" ? listed.state.data : [])
      .filter((entry) => !entry.builtin)
      .map((entry) => [entry.profile.id, entry.profile.name]),
  )
  const profiles = [
    TERMINAL_STATUS_PROFILE,
    ...names.keys(),
    ...(profile && profile !== TERMINAL_STATUS_PROFILE && !names.has(profile) ? [profile] : []),
  ]
  return (
    <section className="grid gap-3" aria-labelledby={`${id}-title`} data-testid="key-feedback">
      <div className="grid gap-1">
        <h3 id={`${id}-title`} className="text-sm font-medium">
          {t("workspace:terminal.keyFeedback.title")}
        </h3>
        <p className="text-xs text-muted-foreground">
          {t("workspace:terminal.keyFeedback.description")}
        </p>
      </div>
      <div className="flex items-center gap-2">
        <Checkbox
          id={id}
          checked={profile !== null}
          onCheckedChange={(checked) => {
            onChange({
              type: "text",
              value: checked === true ? (profile ?? TERMINAL_STATUS_PROFILE) : "",
            })
          }}
        />
        <Label htmlFor={id} className="text-sm font-normal">
          {t("workspace:terminal.keyFeedback.show")}
        </Label>
      </div>
      {profile !== null && (
        <div className="grid gap-2 pl-6">
          <Label htmlFor={`${id}-profile`}>{t("workspace:terminal.keyFeedback.profile")}</Label>
          <Select
            value={profile}
            onValueChange={(next) => {
              onChange({ type: "text", value: next })
            }}
          >
            <SelectTrigger id={`${id}-profile`} className="w-full sm:w-72">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {profiles.map((candidate) => (
                <SelectItem key={candidate} value={candidate}>
                  {candidate === TERMINAL_STATUS_PROFILE
                    ? t("workspace:terminal.keyFeedback.builtin")
                    : (names.get(candidate) ?? candidate)}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
          {profile === TERMINAL_STATUS_PROFILE && (
            <ul className="grid gap-1 text-xs text-muted-foreground">
              {STATES.map((state) => (
                <li key={state.label} className="flex items-center gap-2">
                  <span
                    aria-hidden
                    className="inline-block size-3 rounded-sm border-2"
                    style={{ borderColor: state.colour }}
                  />
                  {t(state.label)}
                </li>
              ))}
            </ul>
          )}
          <p className="text-xs text-muted-foreground">
            {t("workspace:terminal.keyFeedback.restore")}
          </p>
        </div>
      )}
      <p className="text-xs text-muted-foreground">{t("workspace:terminal.keyFeedback.keyOnly")}</p>
    </section>
  )
}
