import { useState } from "react"
import { toast } from "sonner"

import { ParameterField } from "@/components/parameter-field"
import { VariableScopeProvider } from "@/components/variable-picker/scope-provider"
import { Button } from "@/components/ui/button"
import { api } from "@/lib/api"
import { toastFailure } from "@/lib/failure"
import { useAppContext } from "@/lib/app-context"
import { initialValue } from "@/lib/parameters"
import type { ActionParameters, ModuleInfo } from "@/lib/types"
import { useTranslation } from "@/i18n"

/**
 * Settings page generated from the settings a module declares in its
 * manifest. `exclude` names settings the module's own page edits
 * elsewhere: they are not drawn, and a save keeps their saved values.
 */
export function ModuleSettingsForm({
  module,
  exclude = [],
}: {
  module: ModuleInfo
  exclude?: string[]
}) {
  const { t } = useTranslation()
  const { setModules, refresh } = useAppContext()
  const [edited, setDraft] = useState<ActionParameters>(module.configValues)
  const [saving, setSaving] = useState(false)
  // The excluded settings always as saved now.
  const draft = Object.fromEntries(Object.entries(edited).filter(([key]) => !exclude.includes(key)))
  for (const key of exclude) {
    const saved = module.configValues[key]
    if (saved !== undefined) draft[key] = saved
  }
  const changed = !sameSettings(draft, module.configValues)
  return (
    // The fields straight under the page's title, which is the module's
    // name and description; no "Settings" heading on a settings page.
    <div className="grid gap-4">
      <div className="grid max-w-xl gap-4">
        {/* Module settings are read as saved; no resolver turns references
            in them into values, so the picker is off here. */}
        <VariableScopeProvider disabled>
          {module.config
            .filter((spec) => !exclude.includes(spec.key))
            .map((spec) => (
              <ParameterField
                key={spec.key}
                spec={spec}
                value={draft[spec.key] ?? initialValue(spec)}
                onChange={(value) => {
                  setDraft({ ...draft, [spec.key]: value })
                }}
              />
            ))}
        </VariableScopeProvider>
      </div>
      <div className="flex justify-end gap-2 border-t pt-3">
        <Button
          variant="ghost"
          size="sm"
          disabled={!changed || saving}
          onClick={() => {
            setDraft(module.configValues)
          }}
        >
          {t("settings:shared.revert")}
        </Button>
        <Button
          size="sm"
          disabled={!changed || saving}
          onClick={() => {
            setSaving(true)
            api
              .setModuleConfig(module.id, draft)
              .then(
                (next) => {
                  setModules(next)
                  refresh()
                  toast.success(t("settings:moduleSettings.saved", { module: module.name }))
                },
                (e: unknown) => {
                  toastFailure(t("settings:moduleSettings.notSaved", { module: module.name }), e)
                },
              )
              .finally(() => {
                setSaving(false)
              })
          }}
        >
          {t("settings:shared.save")}
        </Button>
      </div>
    </div>
  )
}

/** Whether two sets of settings hold the same values, in whatever order. */
function sameSettings(a: ActionParameters, b: ActionParameters): boolean {
  const keys = Object.keys(a)
  return (
    keys.length === Object.keys(b).length &&
    keys.every((key) => JSON.stringify(a[key]) === JSON.stringify(b[key]))
  )
}
