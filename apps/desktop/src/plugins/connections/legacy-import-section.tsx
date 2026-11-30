// Settings › Connections, under Git Providers: the old GitHub and GitLab
// plugins installed here, each with what importing its server would do,
// and the import itself (Git Providers design §11.2, phase 1).
//
// The dialog shows, before anything is written: the server and whether it
// is the public service or the user's own, the time limit that is kept
// (owner decision A9), whether the saved token can be copied (an item of
// its own, off until ticked), and the consent the user gives here to a
// self-hosted server and, separately, to its private network (F3). The
// import is read-only, as the old plugins were. The old plugin keeps its
// settings, token and consents, and its keys keep running on it (F2);
// moving them is a separate, later step. The agent decides again: its
// refusal is shown as it is.
//
// Only in builds with connections (`connectionsAvailable`, plugin API 1.14).

import { useEffect, useId, useState } from "react"
import { toast } from "sonner"

import { ModalShell } from "@/components/modal-shell"
import {
  InlineStatus,
  SettingsGroup,
  SettingsNote,
  SettingsRow,
  SettingsSection,
} from "@/components/settings-layout"
import { Button } from "@/components/ui/button"
import { Checkbox } from "@/components/ui/checkbox"
import { Label } from "@/components/ui/label"
import { useTranslation } from "@/i18n"

import type { PluginConnection, PluginConnections } from "./api"
import { connectionsAvailable } from "./availability"
import {
  GIT_PROVIDERS,
  type LegacyPreview,
  loadLegacyPreviews,
  useLegacyImportClient,
} from "./legacy-import"
import { errorText } from "./text"

export function LegacyImportSection({
  target,
  onImported,
}: {
  /** Git Providers' connections. */
  target: PluginConnections
  onImported: (connection: PluginConnection) => void
}) {
  const { t } = useTranslation()
  const client = useLegacyImportClient()
  const [previews, setPreviews] = useState<LegacyPreview[] | null>(null)
  const [importing, setImporting] = useState<LegacyPreview | null>(null)
  const available = connectionsAvailable() && target.plugin === GIT_PROVIDERS

  useEffect(() => {
    if (!available) return
    let active = true
    void loadLegacyPreviews(client, target)
      .catch(() => [])
      .then((loaded) => {
        if (active) setPreviews(loaded)
      })
    return () => {
      active = false
    }
  }, [available, client, target])

  if (!available || !previews || previews.length === 0) return null
  return (
    <SettingsSection
      title={t("plugins:connections.legacy.title")}
      description={t("plugins:connections.legacy.intro")}
    >
      <SettingsGroup>
        {previews.map((p) => (
          <SettingsRow
            key={p.source.plugin}
            align="start"
            label={p.name}
            description={
              <span className="grid gap-1">
                <span>
                  {[
                    p.deployment === "cloud"
                      ? t("plugins:connections.cloud")
                      : t("plugins:connections.legacy.ownServer", { host: p.host }),
                    t("plugins:connections.legacy.timeLimitShort", { seconds: p.timeoutSeconds }),
                  ].join(" · ")}
                </span>
                {p.existing && (
                  <InlineStatus tone="positive">
                    {t("plugins:connections.legacy.existing", { name: p.existing.displayName })}
                  </InlineStatus>
                )}
              </span>
            }
          >
            <Button
              size="sm"
              variant="outline"
              disabled={!target.granted}
              aria-label={t("plugins:connections.legacy.importFor", { name: p.name })}
              onClick={() => {
                setImporting(p)
              }}
            >
              {t("plugins:connections.legacy.import")}
            </Button>
          </SettingsRow>
        ))}
      </SettingsGroup>
      {importing && (
        <LegacyImportDialog
          preview={importing}
          onClose={() => {
            setImporting(null)
          }}
          onImported={onImported}
        />
      )}
    </SettingsSection>
  )
}

export function LegacyImportDialog({
  preview,
  onClose,
  onImported,
}: {
  preview: LegacyPreview
  onClose: () => void
  onImported: (connection: PluginConnection) => void
}) {
  const { t } = useTranslation()
  const client = useLegacyImportClient()
  const id = useId()
  const [token, setToken] = useState(false)
  const [server, setServer] = useState(false)
  const [privateNetwork, setPrivateNetwork] = useState(false)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const [result, setResult] = useState<PluginConnection | null>(null)
  const selfHosted = preview.deployment === "selfHosted"
  const canCopyToken = preview.tokenStored && preview.tokenAllowed
  const ready =
    !preview.block && (!selfHosted || server) && (!preview.privateHost || privateNetwork)

  const run = async () => {
    if (!ready) return
    setBusy(true)
    setError(null)
    try {
      const connection = await client.importConnection(preview.source.plugin, token && canCopyToken)
      setResult(connection)
      onImported(connection)
      toast.success(t("plugins:connections.legacy.done", { name: connection.displayName }))
    } catch (e) {
      setError(errorText(e))
    } finally {
      setBusy(false)
    }
  }

  if (result) {
    return (
      <ModalShell
        presentation="dialog"
        open
        size="medium"
        title={t("plugins:connections.legacy.resultTitle", { name: result.displayName })}
        onClose={onClose}
        onSubmit={onClose}
        primary={{ label: t("common:actions.ok") }}
      >
        <div className="grid gap-2 text-sm" role="status">
          <p>
            {result.hasSecret
              ? t("plugins:connections.legacy.resultWithToken")
              : t("plugins:connections.legacy.resultWithoutToken")}
          </p>
          <p>
            {t("plugins:connections.legacy.resultTimeLimit", { seconds: preview.timeoutSeconds })}
          </p>
          <p className="text-muted-foreground">{t("plugins:connections.legacy.oldKept")}</p>
        </div>
      </ModalShell>
    )
  }

  return (
    <ModalShell
      presentation="dialog"
      open
      size="medium"
      title={t("plugins:connections.legacy.dialogTitle", { name: preview.name })}
      description={t("plugins:connections.legacy.dialogDescription")}
      error={error}
      onClose={onClose}
      onSubmit={() => void run()}
      primary={{
        label: t("plugins:connections.legacy.confirm"),
        loading: busy,
        disabled: !ready,
      }}
      secondary={{ label: t("common:actions.cancel"), onClick: onClose, variant: "outline" }}
    >
      <div className="grid gap-4 text-sm">
        <dl className="grid grid-cols-[max-content_1fr] gap-x-4 gap-y-2">
          <dt className="text-muted-foreground">{t("plugins:connections.legacy.server")}</dt>
          <dd className="break-all">
            {preview.apiUrl}{" "}
            <span className="text-muted-foreground">
              (
              {selfHosted
                ? t("plugins:connections.legacy.ownServer", { host: preview.host })
                : t("plugins:connections.cloud")}
              )
            </span>
          </dd>
          <dt className="text-muted-foreground">{t("plugins:connections.legacy.timeLimit")}</dt>
          <dd>
            {t("plugins:connections.legacy.timeLimitKept", { seconds: preview.timeoutSeconds })}
          </dd>
          <dt className="text-muted-foreground">{t("plugins:connections.legacy.access")}</dt>
          <dd>{t("plugins:connections.readOnly")}</dd>
        </dl>

        {preview.block === "privateNetwork" && (
          <p role="alert" className="text-destructive">
            {t("plugins:connections.legacy.blockedPrivateNetwork", { host: preview.host })}
          </p>
        )}
        {preview.block === "timeLimit" && (
          <p role="alert" className="text-destructive">
            {t("plugins:connections.legacy.blockedTimeLimit", {
              seconds: preview.timeoutSeconds,
            })}
          </p>
        )}

        {selfHosted && !preview.block && (
          <ConsentBox
            id={`${id}-server`}
            checked={server}
            onChange={setServer}
            label={t("plugins:connections.legacy.consentServer", { host: preview.host })}
            hint={t("plugins:connections.legacy.consentServerHint")}
          />
        )}
        {preview.privateHost && !preview.block && (
          <ConsentBox
            id={`${id}-private`}
            checked={privateNetwork}
            onChange={setPrivateNetwork}
            label={t("plugins:connections.legacy.consentPrivate", { host: preview.host })}
            hint={t("plugins:connections.addDialog.privateNetworkHint")}
          />
        )}

        {!preview.block &&
          (canCopyToken ? (
            <ConsentBox
              id={`${id}-token`}
              checked={token}
              onChange={setToken}
              label={t("plugins:connections.legacy.copyToken")}
              hint={t("plugins:connections.legacy.copyTokenHint")}
            />
          ) : (
            <SettingsNote>
              {preview.tokenStored
                ? t("plugins:connections.legacy.tokenNotAllowed")
                : t("plugins:connections.legacy.noToken")}
            </SettingsNote>
          ))}

        <p className="text-muted-foreground">{t("plugins:connections.legacy.oldKept")}</p>
      </div>
    </ModalShell>
  )
}

function ConsentBox({
  id,
  checked,
  onChange,
  label,
  hint,
}: {
  id: string
  checked: boolean
  onChange: (checked: boolean) => void
  label: string
  hint: string
}) {
  return (
    <div className="flex items-start gap-2">
      <Checkbox
        id={id}
        checked={checked}
        onCheckedChange={(value) => {
          onChange(value === true)
        }}
      />
      <div className="grid gap-1">
        <Label htmlFor={id}>{label}</Label>
        <p className="text-caption text-muted-foreground">{hint}</p>
      </div>
    </div>
  )
}
