/**
 * The built-in modules and bundled plugins the homepage lists, in the
 * order shown. Names are product names, the same in every language; what
 * each one does is in the dictionaries (`actions.moduleTexts`,
 * `actions.pluginTexts`), keyed by id.
 */
export const BUILTIN_MODULES = [
  { id: 'general', name: 'General' },
  { id: 'deck', name: 'Deck' },
  { id: 'system', name: 'System' },
  { id: 'http', name: 'HTTP' },
  { id: 'notifications', name: 'Notifications' },
  { id: 'work-session', name: 'Work Session' },
  { id: 'terminal', name: 'Terminal' },
  { id: 'key-effects', name: 'Key Effects' },
] as const;

export const BUNDLED_PLUGINS = [
  { id: 'deckpilot.docker', name: 'Docker' },
  { id: 'deckpilot.git', name: 'Git' },
  { id: 'deckpilot.github', name: 'GitHub' },
  { id: 'deckpilot.gitlab', name: 'GitLab' },
  { id: 'deckpilot.jira', name: 'Jira' },
  { id: 'deckpilot.key-effects', name: 'Key Effects' },
  { id: 'deckpilot.notifications', name: 'Notifications' },
  { id: 'deckpilot.projects', name: 'Projects' },
  { id: 'deckpilot.scripts', name: 'Scripts' },
  { id: 'deckpilot.workflows', name: 'Workflows' },
  { id: 'deckpilot.workspace', name: 'Workspace' },
] as const;
