/// <reference types="vite/client" />

interface ImportMetaEnv {
  /**
   * "1" builds the experimental plugin marketplace into the app
   * (Settings › Extensions › Plugins). Unset in normal and release builds.
   */
  readonly VITE_DECKPILOT_PLUGINS?: string
  /**
   * "1" (with VITE_DECKPILOT_PLUGINS=1) builds the connections UI in:
   * Settings › Connections and "Link remote…". It needs plugin API 1.14,
   * which no released agent provides yet; unset in release builds
   * (src/plugins/connections/availability.ts). Removed once a released
   * agent provides plugin API 1.14 and bundles Git Providers.
   */
  readonly VITE_DECKPILOT_CONNECTIONS?: string
  /** `1`: workflow files (export/import), once the agent provides them (IDW lane L2). */
  readonly VITE_DECKPILOT_WORKFLOW_FILES?: string
  /**
   * Development only: the Marketplace's storefront from a fixture instead of
   * the agent: `default`, `empty`, `hostile` or the path of a JSON fixture
   * (src/plugins/storefront/dev-fixture.ts).
   */
  readonly VITE_STOREFRONT_FIXTURE?: string
  /** Development only: delays every fixture answer by this many milliseconds. */
  readonly VITE_STOREFRONT_FIXTURE_DELAY_MS?: string
}
