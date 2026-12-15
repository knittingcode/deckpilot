// Fields whose text is passed on as typed: programs, arguments, paths,
// commands, URLs, keys, templates and code. macOS replaces straight quotes
// with typographic ones (`"x"` → „x” in Polish), `--` with a dash and
// misspelt words as the user types, in WKWebView too, wherever the system's
// "Use smart quotes and dashes" and "Correct spelling automatically" are on.
// WebKit leaves a field alone when spell checking is off for it
// (`spellcheck="false"`, which also turns off smart quotes and dashes on
// macOS, WebKit r246311); `autocorrect` and `autocapitalize` turn off the
// rest where WebKit reads them. Spread onto such an <input> or <textarea>.

/** The attributes of a field whose text must reach its program as typed. */
export const LITERAL_TEXT = {
  spellCheck: false,
  autoCorrect: "off",
  autoCapitalize: "off",
} as const
