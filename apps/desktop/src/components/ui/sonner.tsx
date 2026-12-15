import {
  CircleCheckIcon,
  InfoIcon,
  Loader2Icon,
  OctagonXIcon,
  TriangleAlertIcon,
} from "lucide-react"
import { Toaster as Sonner, type ToasterProps } from "sonner"

import { useTranslation } from "@/i18n"
import { THEME } from "@/lib/theme"

const Toaster = ({ ...props }: ToasterProps) => {
  const { t } = useTranslation()
  return (
    <Sonner
      theme={THEME}
      // The region of the toasts, named in the window's language (Sonner's own is English).
      containerAriaLabel={t("notifications:toasts.region")}
      toastOptions={{ closeButtonAriaLabel: t("notifications:toasts.close") }}
      className="toaster group"
      icons={{
        success: <CircleCheckIcon className="size-4" />,
        info: <InfoIcon className="size-4" />,
        warning: <TriangleAlertIcon className="size-4" />,
        error: <OctagonXIcon className="size-4" />,
        loading: <Loader2Icon className="size-4 animate-spin" />,
      }}
      style={
        {
          "--normal-bg": "var(--popover)",
          "--normal-text": "var(--popover-foreground)",
          "--normal-border": "var(--border)",
          "--border-radius": "var(--radius)",
        } as React.CSSProperties
      }
      {...props}
    />
  )
}

export { Toaster }
