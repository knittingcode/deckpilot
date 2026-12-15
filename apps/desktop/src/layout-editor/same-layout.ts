// Whether the editor's draft differs from the stored layout. The agent
// leaves an empty binding label out of what it stores, while the editor
// writes `label: null` (or `""` once a label is cleared), and it gives a
// binding's overrides back in key order, while the editor keeps the order
// they were overridden in: the same layout, so a key that was just dropped
// or overridden and saved is not "unsaved". Nothing here changes what is
// saved.

import { stableJson } from "@/lib/stable-json"
import type { DeviceLayout } from "@/lib/types"

/** `layout` with every empty binding label (`null`, `""`) left out. */
function withoutEmptyLabels(layout: DeviceLayout): DeviceLayout {
  return {
    ...layout,
    pages: layout.pages.map((page) => ({
      ...page,
      bindings: page.bindings.map((binding) => {
        if (binding.label !== null && binding.label !== undefined && binding.label !== "") {
          return binding
        }
        const rest: Partial<typeof binding> = { ...binding }
        delete rest.label
        return rest as typeof binding
      }),
    })),
  }
}

/** Whether `a` and `b` are the same layout, empty labels and key order however written. */
export function sameLayout(a: DeviceLayout, b: DeviceLayout): boolean {
  return stableJson(withoutEmptyLabels(a)) === stableJson(withoutEmptyLabels(b))
}
