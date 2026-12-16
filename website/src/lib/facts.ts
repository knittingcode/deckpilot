/**
 * The facts of the release the site offers (src/lib/facts-model.ts says
 * where they come from). Read once per build.
 */
import repositoryFacts from '../../../docs/generated/facts.json';
import { factsForRelease, parseFacts, type Facts, type FactsSource } from './facts-model';
import { getReleases } from './releases';

const snapshots: Record<string, unknown> = Object.fromEntries(
  Object.entries(import.meta.glob('../data/release-facts/*.json', { eager: true, import: 'default' })).map(([path, value]) => [
    path.replace(/^.*\/(.+)\.json$/, '$1'),
    value,
  ]),
);

async function load(): Promise<{ facts: Facts; source: FactsSource }> {
  const { primary } = await getReleases();
  const repository = parseFacts(repositoryFacts);
  if (!repository) throw new Error('docs/generated/facts.json is not a facts file this site understands');
  // Invented release lists (tests) and a site with nothing published.
  if (process.env.RELEASES_FILE || !primary) return { facts: repository, source: 'repository' };
  const found = factsForRelease(primary.version, primary.meta, snapshots);
  if (!found) {
    throw new Error(
      `no facts for ${primary.tag}: neither its release-meta.json nor src/data/release-facts/${primary.version}.json has them`,
    );
  }
  return found;
}

let cached: Promise<{ facts: Facts; source: FactsSource }> | undefined;

/** The facts of the release on offer. */
export function getFacts(): Promise<{ facts: Facts; source: FactsSource }> {
  cached ??= load();
  return cached;
}
