import { Copy, Ellipsis, Eye, Pencil, Plus, SquarePen, Trash2 } from "lucide-react"
import { useId, useState } from "react"
import { toast } from "sonner"

import { DestructiveDialog, FormDialog } from "@/components/dialogs"
import { EmptyState, ErrorNotice, Loading } from "@/components/page"
import { InlineStatus, SettingsSection } from "@/components/settings-layout"
import { Badge } from "@/components/ui/badge"
import { Button } from "@/components/ui/button"
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu"
import { Input } from "@/components/ui/input"
import { Label } from "@/components/ui/label"
import { useAsync } from "@/hooks/use-async"
import { useTitlebar } from "@/hooks/use-titlebar"
import { i18n, useTranslation } from "@/i18n"
import { useFormat } from "@/i18n/format"
import { api } from "@/lib/api"
import { failureMessage, toastFailure } from "@/lib/failure"
import type { EffectLimits, EffectProfile, EffectProfileEntry, EffectProfileUse } from "@/lib/types"

import { KIND_LABELS } from "./labels"
import { ProfileEditor } from "./profile-editor"
import { EFFECT_STATES, STATE_COLORS, TERMINAL_STATUS, copyName } from "./model"

/** What the page shows: the list, or one profile in the editor. */
type View =
  | { mode: "list" }
  | {
      mode: "edit"
      profile: EffectProfile
      /** `null`: a new profile, not saved yet. */
      revision: number | null
      builtin: boolean
    }

type DialogState =
  | { mode: "rename"; entry: EffectProfileEntry }
  | { mode: "delete"; entry: EffectProfileEntry }
  | null

/** The id the backend gives a profile saved without one. */
const NEW_ID = ""

function withoutId(profile: EffectProfile): Omit<EffectProfile, "id"> & { id?: string } {
  const { id, ...rest } = profile
  return id === NEW_ID ? rest : { id, ...rest }
}

/**
 * Settings › Key effects: the effect profiles (built-in and the user's) in
 * one list, and a profile in an editor of its own with a live preview of
 * each state, drawn with the device's timing. Profiles are kept by the
 * agent; without it the page says so. No dialog opens another.
 */
export function KeyEffectsSettings() {
  const { t } = useTranslation()
  const [generation, setGeneration] = useState(0)
  const profiles = useAsync(() => api.listEffectProfiles(), `effect-profiles:${String(generation)}`)
  const limits = useAsync(() => api.keyEffectLimits(), "effect-limits")
  const [view, setView] = useState<View>({ mode: "list" })
  const [dialog, setDialog] = useState<DialogState>(null)
  const reload = () => {
    setGeneration((g) => g + 1)
  }
  const entries = profiles.state.status === "ready" ? profiles.state.data : []
  const bounds = limits.state.status === "ready" ? limits.state.data : null
  const names = entries.map((e) => e.profile.name)
  const copyOf = (name: string) =>
    copyName(name, names, bounds?.nameChars ?? 60, (n) =>
      n === 1
        ? t("settings:keyEffects.copySuffix")
        : t("settings:keyEffects.copySuffixNumbered", { n }),
    )
  const startNew = (from: EffectProfile, name: string) => {
    setView({
      mode: "edit",
      profile: { ...from, id: NEW_ID, name },
      revision: null,
      builtin: false,
    })
  }
  const builtinStates =
    entries.find((e) => e.profile.id === TERMINAL_STATUS)?.profile ??
    ({ id: NEW_ID, name: "" } satisfies EffectProfile)

  useTitlebar({
    actions:
      view.mode === "list"
        ? [
            {
              id: "keyEffects.new",
              label: t("settings:keyEffects.profiles.new"),
              icon: Plus,
              placement: "primary",
              disabled: profiles.state.status !== "ready" || limits.state.status !== "ready",
              onSelect: () => {
                const base = t("settings:keyEffects.newName")
                const taken = names.some((n) => n.trim().toLowerCase() === base.toLowerCase())
                startNew(
                  builtinStates,
                  taken
                    ? copyName(base, names, bounds?.nameChars ?? 60, (n) => ` ${String(n + 1)}`)
                    : base,
                )
              },
            },
          ]
        : [],
  })

  if (limits.state.status === "error") return <ErrorNotice error={limits.state.error} />
  if (!bounds) return <Loading />

  if (view.mode === "edit") {
    return (
      <ProfileEditor
        key={`${view.profile.id}:${String(view.revision)}`}
        initial={view.profile}
        builtin={view.builtin}
        limits={bounds}
        onBack={() => {
          setView({ mode: "list" })
        }}
        onDuplicate={() => {
          startNew(view.profile, copyOf(view.profile.name))
        }}
        onSave={async (profile) => {
          const saved = await api.saveEffectProfile(withoutId(profile), view.revision)
          toast.success(t("settings:keyEffects.editor.saved", { name: saved.profile.name }))
          reload()
          setView({ mode: "list" })
        }}
      />
    )
  }

  return (
    <>
      <SettingsSection
        title={t("settings:keyEffects.profiles.title")}
        description={t("settings:keyEffects.profiles.description")}
      >
        {profiles.state.status === "loading" && <Loading />}
        {profiles.state.status === "error" && (
          <ErrorNotice
            error={failureMessage(
              t("settings:keyEffects.profiles.loadFailed"),
              profiles.state.error,
            )}
          />
        )}
        {profiles.state.status === "ready" &&
          (entries.length === 0 ? (
            <EmptyState variant="plain" title={t("settings:keyEffects.profiles.unused")} />
          ) : (
            <ul
              aria-label={t("settings:keyEffects.profiles.list")}
              className="grid divide-y border-y"
            >
              {entries.map((entry) => (
                <ProfileRow
                  key={entry.profile.id}
                  entry={entry}
                  onOpen={() => {
                    setView({
                      mode: "edit",
                      profile: entry.profile,
                      revision: entry.builtin ? null : entry.revision,
                      builtin: entry.builtin,
                    })
                  }}
                  onDuplicate={() => {
                    const copy = { ...entry.profile, name: copyOf(entry.profile.name) }
                    api.saveEffectProfile(withoutId({ ...copy, id: NEW_ID }), null).then(
                      (saved) => {
                        toast.success(
                          t("settings:keyEffects.profiles.duplicated", {
                            name: saved.profile.name,
                          }),
                        )
                        reload()
                      },
                      (e: unknown) => {
                        toastFailure(t("settings:keyEffects.profiles.duplicateFailed"), e)
                      },
                    )
                  }}
                  onRename={() => {
                    setDialog({ mode: "rename", entry })
                  }}
                  onDelete={() => {
                    setDialog({ mode: "delete", entry })
                  }}
                />
              ))}
            </ul>
          ))}
      </SettingsSection>
      {dialog?.mode === "rename" && (
        <RenameDialog
          entry={dialog.entry}
          limits={bounds}
          onClose={() => {
            setDialog(null)
          }}
          onDone={reload}
        />
      )}
      {dialog?.mode === "delete" && (
        <DestructiveDialog
          open
          onOpenChange={(open) => {
            if (!open) setDialog(null)
          }}
          title={t("settings:keyEffects.delete.title", { name: dialog.entry.profile.name })}
          description={t("settings:keyEffects.delete.description")}
          onConfirm={async () => {
            await api.deleteEffectProfile(dialog.entry.profile.id)
            toast.success(
              t("settings:keyEffects.profiles.deleted", { name: dialog.entry.profile.name }),
            )
            setDialog(null)
            reload()
          }}
          describeError={(e) => failureMessage(t("settings:keyEffects.delete.failed"), e)}
        />
      )}
    </>
  )
}

/** A use in words. */
function describeUse(use: EffectProfileUse): string {
  const t = i18n.t
  switch (use.kind) {
    case "action":
      return t("settings:keyEffects.profiles.use.action", { name: use.name })
    case "layout":
      return t("settings:keyEffects.profiles.use.layout", { name: use.name })
    case "workflow":
      return use.name
        ? t("settings:keyEffects.profiles.use.workflow", {
            name: use.name,
            profile: use.profile ?? "",
          })
        : t("settings:keyEffects.profiles.use.profile", { profile: use.profile ?? "" })
  }
}

/** One profile: its name, what each state shows, where it is used, and its commands. */
function ProfileRow({
  entry,
  onOpen,
  onDuplicate,
  onRename,
  onDelete,
}: {
  entry: EffectProfileEntry
  onOpen: () => void
  onDuplicate: () => void
  onRename: () => void
  onDelete: () => void
}) {
  const { t } = useTranslation()
  const format = useFormat()
  const { profile } = entry
  const usedIn = (entry.uses ?? []).map((use) => describeUse(use))
  const inUse = entry.useCount > 0
  const stateTitles = {
    running: t("settings:keyEffects.states.running.title"),
    succeeded: t("settings:keyEffects.states.succeeded.title"),
    failed: t("settings:keyEffects.states.failed.title"),
    cancelled: t("settings:keyEffects.states.cancelled.title"),
  }
  return (
    <li
      className="flex flex-wrap items-center justify-between gap-x-6 gap-y-2 py-2.5"
      data-profile={profile.id}
    >
      <div className="grid min-w-0 flex-1 basis-64 gap-1">
        <div className="flex items-center gap-2 text-sm font-medium">
          <span className="truncate">{profile.name}</span>
          {entry.builtin && (
            <Badge variant="secondary">{t("settings:keyEffects.profiles.builtin")}</Badge>
          )}
        </div>
        <ul className="flex flex-wrap gap-x-3 gap-y-1" aria-label={profile.name}>
          {EFFECT_STATES.map((state) => {
            const spec = profile[state]
            return (
              <li
                key={state}
                className="flex items-center gap-1.5 text-caption text-muted-foreground"
              >
                <span
                  aria-hidden
                  className="size-2.5 shrink-0 rounded-full border"
                  style={{
                    background: spec ? spec.color : "transparent",
                    borderColor: spec?.color ?? STATE_COLORS[state],
                  }}
                />
                {stateTitles[state]}:{" "}
                {spec ? t(KIND_LABELS[spec.type]) : t("settings:keyEffects.profiles.noEffect")}
              </li>
            )
          })}
        </ul>
        <InlineStatus tone={inUse ? "positive" : "neutral"} title={usedIn.join(", ") || undefined}>
          {inUse
            ? t("settings:keyEffects.profiles.usedBy", { count: entry.useCount })
            : t("settings:keyEffects.profiles.unused")}
        </InlineStatus>
      </div>
      <div className="flex shrink-0 items-center gap-2">
        <Button variant="outline" size="sm" onClick={onOpen}>
          {entry.builtin ? <Eye /> : <SquarePen />}
          {entry.builtin
            ? t("settings:keyEffects.profiles.view")
            : t("settings:keyEffects.profiles.edit")}
        </Button>
        <DropdownMenu>
          <DropdownMenuTrigger asChild>
            <Button
              variant="ghost"
              size="icon"
              aria-label={t("settings:keyEffects.profiles.more", { name: profile.name })}
            >
              <Ellipsis />
            </Button>
          </DropdownMenuTrigger>
          <DropdownMenuContent align="end">
            <DropdownMenuItem onSelect={onDuplicate}>
              <Copy /> {t("settings:keyEffects.profiles.duplicate")}
            </DropdownMenuItem>
            {!entry.builtin && (
              <>
                <DropdownMenuItem onSelect={onRename}>
                  <Pencil /> {t("settings:keyEffects.profiles.rename")}
                </DropdownMenuItem>
                <DropdownMenuSeparator />
                <DropdownMenuItem
                  variant="destructive"
                  disabled={inUse}
                  onSelect={onDelete}
                  title={
                    inUse
                      ? t("settings:keyEffects.profiles.inUse", {
                          uses: format.list(usedIn, "unit"),
                        })
                      : undefined
                  }
                >
                  <Trash2 /> {t("settings:keyEffects.profiles.delete")}
                </DropdownMenuItem>
              </>
            )}
          </DropdownMenuContent>
        </DropdownMenu>
      </div>
      {inUse && !entry.builtin && (
        <p className="basis-full text-caption text-muted-foreground">
          {t("settings:keyEffects.profiles.inUse", { uses: format.list(usedIn, "unit") })}
        </p>
      )}
    </li>
  )
}

/** Renames a profile (one dialog, nothing opens from it). */
function RenameDialog({
  entry,
  limits,
  onClose,
  onDone,
}: {
  entry: EffectProfileEntry
  limits: EffectLimits
  onClose: () => void
  onDone: () => void
}) {
  const { t } = useTranslation()
  const id = useId()
  const [name, setName] = useState(entry.profile.name)
  return (
    <FormDialog
      open
      title={t("settings:keyEffects.rename.title", { name: entry.profile.name })}
      submitLabel={t("settings:keyEffects.rename.save")}
      canSubmit={name.trim().length > 0 && name.trim() !== entry.profile.name}
      dirty={name !== entry.profile.name}
      onClose={onClose}
      onSubmit={async () => {
        await api.saveEffectProfile({ ...entry.profile, name: name.trim() }, entry.revision)
        onDone()
      }}
      describeError={(e) => failureMessage(t("settings:keyEffects.rename.failed"), e)}
    >
      <div className="grid gap-2">
        <Label htmlFor={id}>{t("settings:keyEffects.rename.name")}</Label>
        <Input
          id={id}
          value={name}
          autoFocus
          maxLength={limits.nameChars}
          onChange={(e) => {
            setName(e.target.value)
          }}
        />
      </div>
    </FormDialog>
  )
}
