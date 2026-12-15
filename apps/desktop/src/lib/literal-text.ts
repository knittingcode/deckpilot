// Fields whose text is passed on as typed: programs, arguments, paths,
// commands, URLs, keys, templates and code. macOS replaces straight quotes
// with typographic ones (`"x"` → „x” in Polish), `--` with a dash and
// misspelt words as the user types, in WKWebView too, wherever the system's
// "Use smart quotes and dashes" and "Correct spelling automatically" are on.
// WebKit leaves a field alone when spell checking is off for it
// (`spellcheck="false"`, which also turns off smart quotes and dashes on
// macOS, WebKit r246311); `autocorrect` and `autocapitalize` turn off the
// rest where WebKit reads them. Spread onto such an <input> or <textarea>.
// Prose people read (a prompt, a notification's text, a title) keeps the
// system's spell checking.

import type { ParameterSpec } from "@/lib/types"

/** The attributes of a field whose text must reach its program as typed. */
export const LITERAL_TEXT = {
  spellCheck: false,
  autoCorrect: "off",
  autoCapitalize: "off",
} as const

/**
 * Text parameter keys that hold prose for people to read, not text a
 * program takes as typed: a notification's `title`, `body` and `details`,
 * a log `message`, a session `title` (modules/notifications, general,
 * terminal). Parameters do not say what their text is (`ParameterKind`
 * has no prose kind), so the key decides; any other text stays literal.
 */
const PROSE_KEYS: ReadonlySet<string> = new Set(["title", "body", "details", "message"])

/** Whether `spec`'s text is prose (spell checked) rather than passed on as typed. */
export function isProse(spec: ParameterSpec): boolean {
  return spec.kind.type === "text" && PROSE_KEYS.has(spec.key)
}
