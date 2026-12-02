import { TriangleAlert, X } from "lucide-react"
import { toast } from "sonner"

import { ConfirmDialog } from "@/components/confirm-dialog"
import { SettingsSection } from "@/components/settings-layout"
import { Button } from "@/components/ui/button"
import { useTranslation } from "@/i18n"
import { api } from "@/lib/api"
import { useAppContext } from "@/lib/app-context"
import { toastFailure } from "@/lib/failure"
import type { ModuleInfo } from "@/lib/types"
import { ModuleSettingsForm } from "@/settings/pages/module-settings"

import {
  ALLOWED_EXECUTABLES,
  TERMINAL_MODULE,
  VARIABLE_SHELLS,
  settingLines,
  withVariableShells,
} from "./model"

/**
 * Settings › Terminal: the module's settings, and apart from them the
 * shells that may receive values of variables (`variableShellAllowList`,
 * docs/terminal.md). That list is never typed: a shell is added from the
 * allowed executables, one at a time, after a warning the user confirms.
 */
export function TerminalSettings() {
  const { modules } = useAppContext()
  const module = modules.find((m) => m.id === TERMINAL_MODULE)
  return (
    <>
      {module && <ModuleSettingsForm module={module} exclude={[VARIABLE_SHELLS]} />}
      {module && <VariableShells module={module} />}
    </>
  )
}

function VariableShells({ module }: { module: ModuleInfo }) {
  const { t } = useTranslation()
  const { setModules, refresh } = useAppContext()
  const shells = settingLines(module.configValues, VARIABLE_SHELLS)
  const executables = settingLines(module.configValues, ALLOWED_EXECUTABLES)
  const candidates = executables.filter((path) => !shells.includes(path))
  const save = (next: string[]) =>
    api.setModuleConfig(module.id, withVariableShells(module.configValues, next)).then(
      (modules) => {
        setModules(modules)
        refresh()
        toast.success(t("workspace:terminal.variableShells.saved"))
      },
      (e: unknown) => {
        toastFailure(t("workspace:terminal.variableShells.notSaved"), e)
        throw e
      },
    )
  return (
    <SettingsSection
      title={t("workspace:terminal.variableShells.title")}
      description={t("workspace:terminal.variableShells.description")}
    >
      <p
        className="flex max-w-xl gap-2 rounded-md border border-warning/40 p-2 text-xs"
        role="note"
      >
        <TriangleAlert className="mt-0.5 size-3.5 shrink-0 text-warning" aria-hidden />
        <span>{t("workspace:terminal.variableShells.warning")}</span>
      </p>
      {shells.length === 0 ? (
        <p className="text-sm text-muted-foreground">
          {t("workspace:terminal.variableShells.none")}
        </p>
      ) : (
        <ul
          className="grid max-w-xl divide-y border-y"
          aria-label={t("workspace:terminal.variableShells.title")}
        >
          {shells.map((path) => (
            <li key={path} className="flex min-w-0 items-center gap-2 py-2">
              <div className="min-w-0 flex-1">
                <code className="block truncate font-mono text-sm">{path}</code>
                {!executables.includes(path) && (
                  <p className="text-xs text-muted-foreground">
                    {t("workspace:terminal.variableShells.notAllowed")}
                  </p>
                )}
              </div>
              <Button
                variant="ghost"
                size="icon-sm"
                aria-label={t("workspace:terminal.variableShells.remove", { path })}
                onClick={() => {
                  save(shells.filter((shell) => shell !== path)).catch(() => {})
                }}
              >
                <X className="size-4" />
              </Button>
            </li>
          ))}
        </ul>
      )}
      <div className="grid max-w-xl gap-2">
        <p className="text-xs font-medium">{t("workspace:terminal.variableShells.candidates")}</p>
        {candidates.length === 0 ? (
          <p className="text-xs text-muted-foreground">
            {t("workspace:terminal.variableShells.noCandidates")}
          </p>
        ) : (
          <ul className="grid gap-1">
            {candidates.map((path) => (
              <li key={path} className="flex min-w-0 items-center gap-2">
                <code className="min-w-0 flex-1 truncate font-mono text-sm">{path}</code>
                <ConfirmDialog
                  trigger={
                    <Button variant="outline" size="sm">
                      {t("workspace:terminal.variableShells.allow")}
                    </Button>
                  }
                  icon={TriangleAlert}
                  title={t("workspace:terminal.variableShells.confirmTitle", { path })}
                  description={t("workspace:terminal.variableShells.confirmDescription", {
                    path,
                  })}
                  confirmLabel={t("workspace:terminal.variableShells.confirm")}
                  onConfirm={() => save([...shells, path])}
                >
                  <p className="text-sm">{t("workspace:terminal.variableShells.warning")}</p>
                </ConfirmDialog>
              </li>
            ))}
          </ul>
        )}
      </div>
    </SettingsSection>
  )
}
