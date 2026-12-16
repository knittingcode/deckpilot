import assert from 'node:assert/strict';
import { readdirSync, readFileSync } from 'node:fs';
import { test } from 'node:test';
import { factsForRelease, formatsFor, missingPlatforms, parseFacts, platformsAt, type Facts } from '../../src/lib/facts-model.ts';

const readJson = (url: URL) => JSON.parse(readFileSync(url, 'utf8'));
const repository = parseFacts(readJson(new URL('../../../docs/generated/facts.json', import.meta.url))) as Facts;
const snapshotsDir = new URL('../../src/data/release-facts/', import.meta.url);
const withVersion = (version: string) => ({ ...repository, version });

test('the repository file is a facts file this site understands', () => {
  assert.ok(repository);
  assert.ok(repository.modules.length > 0 && repository.bundledPlugins.length > 0 && repository.devices.length > 0);
});

test('facts of another format version are refused', () => {
  assert.equal(parseFacts({ ...repository, factsVersion: 2 }), null);
  assert.equal(parseFacts({ ...repository, modules: undefined }), null);
  assert.equal(parseFacts(null), null);
  assert.equal(parseFacts('facts'), null);
});

test('a release’s own release-meta.json comes first', () => {
  const found = factsForRelease('1.0.0', { facts: withVersion('1.0.0') }, { '1.0.0': withVersion('1.0.0') });
  assert.equal(found?.source, 'release');
});

test('a release published before release-meta.json carried facts uses the snapshot of its tag', () => {
  const found = factsForRelease('1.0.0', { tag: 'v1.0.0' }, { '1.0.0': withVersion('1.0.0') });
  assert.equal(found?.source, 'snapshot');
  assert.equal(found?.facts.version, '1.0.0');
});

test('facts of another version are never shown for a release', () => {
  // main's facts in a release's record, or a snapshot of another tag
  assert.equal(factsForRelease('1.0.0', { facts: withVersion('1.1.0') }, {}), null);
  assert.equal(factsForRelease('1.0.0', null, { '1.0.0': withVersion('0.9.0') }), null);
  assert.equal(factsForRelease('1.0.0', null, {}), null);
});

test('every snapshot is the facts of the release its file names', () => {
  for (const name of readdirSync(snapshotsDir).filter((file) => file.endsWith('.json'))) {
    const facts = parseFacts(readJson(new URL(name, snapshotsDir)));
    assert.ok(facts, name);
    assert.equal(`${facts.version}.json`, name);
  }
});

test('a module that does not run everywhere says where it does not', () => {
  const terminal = repository.modules.find((module) => module.id === 'terminal');
  assert.ok(terminal);
  assert.deepEqual(missingPlatforms(terminal), repository.features.windowsTerminalSessions ? [] : ['windows']);
});

test('installer formats and device evidence come from the facts', () => {
  assert.ok(formatsFor(repository, 'linux').includes('deb'));
  assert.deepEqual(formatsFor(repository, 'macos'), ['app']);
  const mk2 = repository.devices.find((device) => device.name === 'Stream Deck MK.2');
  assert.ok(mk2);
  assert.deepEqual(platformsAt(mk2, 'physicallyVerified'), ['macos']);
});
