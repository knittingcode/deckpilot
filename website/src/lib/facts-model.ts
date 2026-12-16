/**
 * The facts the site states about DeckPilot (built-in modules, bundled
 * plugins, device models, installers, release switches): those of the
 * release the site offers, never of unreleased `main`. Pure functions, no
 * I/O: src/lib/facts.ts does the reading, tests/unit/facts-model.test.ts
 * covers the rules.
 *
 * The facts are generated from the code (`deckpilot-dev export-facts`,
 * docs/generated/facts.json; docs/releasing.md, "Public documents").
 * Where they come from, in this order:
 * 1. the `facts` of the release's own release-meta.json, which the release
 *    workflow copies from the tagged commit;
 * 2. for a release published before release-meta.json carried them, a
 *    snapshot exported from its tag (src/data/release-facts/<version>.json);
 * 3. builds from invented release lists (tests) and a site without any
 *    release use the repository's file.
 * A published release without facts in either place fails the build: the
 * previous deployment stays online rather than show `main`'s facts.
 */

export const FACTS_VERSION = 1;

export type PlatformId = 'macos' | 'windows' | 'linux';
export const PLATFORM_IDS: PlatformId[] = ['macos', 'windows', 'linux'];

export type Localized = { en: string; pl: string };

export type ModuleFact = {
  id: string;
  name: string;
  description: string;
  platforms: PlatformId[];
  enabledByDefault: boolean;
  actionTypes: { id: string; name: string; deprecated: boolean }[];
};

export type PluginFact = { id: string; version: string; class: string; name: Localized; description: Localized };

export type DeviceFact = {
  id: string;
  vendor: string;
  name: string;
  keys: { rows: number; columns: number } | null;
  dials: number | null;
  touchZones: number | null;
  support: 'verified' | 'unverified' | 'descriptorOnly';
  verification: Record<PlatformId, string>;
};

export type InstallerFact = {
  id: string;
  os: PlatformId;
  arch: string;
  format: string;
  stableOnly: boolean;
  signing: string;
  assets: string[];
};

export type Facts = {
  factsVersion: number;
  version: string;
  ipcProtocol: number;
  databaseSchema: number;
  pluginApi: string;
  features: { windowsTerminalSessions: boolean };
  modules: ModuleFact[];
  bundledPlugins: PluginFact[];
  devices: DeviceFact[];
  installers: InstallerFact[];
};

export type FactsSource = 'release' | 'snapshot' | 'repository';

/** The facts if `value` is a facts record this site understands, else null. */
export function parseFacts(value: unknown): Facts | null {
  if (typeof value !== 'object' || value === null) return null;
  const facts = value as Partial<Facts>;
  if (facts.factsVersion !== FACTS_VERSION || typeof facts.version !== 'string') return null;
  for (const list of [facts.modules, facts.bundledPlugins, facts.devices, facts.installers]) {
    if (!Array.isArray(list)) return null;
  }
  if (typeof facts.features?.windowsTerminalSessions !== 'boolean') return null;
  return facts as Facts;
}

/**
 * The facts of the release with `version`: from its release-meta.json, then
 * from a snapshot of its tag. Facts that describe another version are
 * refused, so a mismatched file can never put another build's lists on
 * the page.
 */
export function factsForRelease(
  version: string,
  meta: unknown,
  snapshots: Record<string, unknown>,
): { facts: Facts; source: FactsSource } | null {
  const fromMeta = parseFacts((meta as { facts?: unknown } | null)?.facts);
  if (fromMeta?.version === version) return { facts: fromMeta, source: 'release' };
  const snapshot = parseFacts(snapshots[version]);
  if (snapshot?.version === version) return { facts: snapshot, source: 'snapshot' };
  return null;
}

/** The platforms a module does not run on, in the file's order. */
export function missingPlatforms(module: ModuleFact): PlatformId[] {
  return PLATFORM_IDS.filter((platform) => !module.platforms.includes(platform));
}

/** The package formats offered for an OS, in the packaging matrix's order, once each. */
export function formatsFor(facts: Facts, os: PlatformId): string[] {
  return [...new Set(facts.installers.filter((installer) => installer.os === os).map((installer) => installer.format))];
}

/** Platforms with a given verification level for a device. */
export function platformsAt(device: DeviceFact, level: string): PlatformId[] {
  return PLATFORM_IDS.filter((platform) => device.verification[platform] === level);
}
