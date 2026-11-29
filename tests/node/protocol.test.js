// Protocol payload tests: the extension must never render a broken daemon answer, and must send
// settings the daemon can clamp.

import test from 'node:test';
import assert from 'node:assert/strict';

import {
    describeStatus,
    newInstancePrefix,
    nextEventId,
    parseAddResult,
    parseEntries,
    parseEntry,
    parseSettings,
    parseStatus,
    settingsFromGs,
} from '../../lib/protocol.js';

test('parseEntries keeps valid records and drops everything else', () => {
    const entries = parseEntries(JSON.stringify([
        {id: 'a', text: 'hello', ts: 1, pinned: true},
        {id: 'b', text: 'world', ts: 2},
        {id: '', text: 'no id', ts: 3},
        {id: 'c', text: '', ts: 4},
        {id: 'd', text: 'bad ts', ts: 'x'},
        {id: 'e', text: 'source', ts: 5, sourceApp: 'org.gnome.Nautilus'},
        null,
        'nope',
    ]));
    assert.deepEqual(entries, [
        {id: 'a', text: 'hello', ts: 1, pinned: true, sourceApp: null},
        {id: 'b', text: 'world', ts: 2, pinned: false, sourceApp: null},
        {id: 'e', text: 'source', ts: 5, pinned: false, sourceApp: 'org.gnome.Nautilus'},
    ]);
    assert.deepEqual(parseEntries('not json'), []);
    assert.deepEqual(parseEntries('{"not":"a list"}'), []);
    assert.deepEqual(parseEntries(undefined), []);
});

test('parseEntry reads a single entry and rejects null', () => {
    const entry = parseEntry('{"id":"a","text":"hello","ts":1,"pinned":true}');
    assert.deepEqual(entry, {id: 'a', text: 'hello', ts: 1, pinned: true, sourceApp: null});
    assert.equal(parseEntry('null'), null);
    assert.equal(parseEntry('{"id":"","text":"x","ts":1}'), null);
    assert.equal(parseEntry('{"id":"a","text":"","ts":1}'), null);
    assert.equal(parseEntry('not json'), null);
});

test('parseAddResult understands accepted, rejected and malformed answers', () => {
    assert.deepEqual(parseAddResult('{"accepted":true,"reason":"","entryId":"x","pruned":0}'),
        {accepted: true, reason: '', entryId: 'x', pruned: 0});
    assert.deepEqual(parseAddResult('{"accepted":false,"reason":"private"}'),
        {accepted: false, reason: 'private', entryId: null, pruned: 0});
    assert.equal(parseAddResult('{"accepted":"yes"}'), null);
    assert.equal(parseAddResult('garbage'), null);
});

test('parseSettings fills defaults and keeps camelCase', () => {
    const settings = parseSettings('{"limits":{"maxEntries":50},"excludedApps":["a",5]}');
    assert.deepEqual(settings, {
        limits: {maxEntries: 50, retentionDays: 0, maxChars: 100000},
        monitoringEnabled: true,
        privateMode: false,
        detectPasswordHints: true,
        excludedApps: ['a'],
    });
    assert.equal(parseSettings('nope'), null);
});

test('settingsFromGs maps every GSettings key the daemon needs', () => {
    const bag = {
        'max-entries': 500,
        'retention-days': 7,
        'max-entry-chars': 2000,
        'monitoring-enabled': true,
        'private-mode': false,
        'detect-password-hints': true,
        'excluded-apps': ['org.keepassxc.KeePassXC.desktop', 7],
    };
    assert.deepEqual(settingsFromGs(key => bag[key]), {
        limits: {maxEntries: 500, retentionDays: 7, maxChars: 2000},
        monitoringEnabled: true,
        privateMode: false,
        detectPasswordHints: true,
        excludedApps: ['org.keepassxc.KeePassXC.desktop'],
    });

    // A schema that fails to provide a key must not produce NaN over D-Bus.
    const broken = settingsFromGs(() => undefined);
    assert.deepEqual(broken.limits, {maxEntries: 0, retentionDays: 0, maxChars: 0});
    assert.equal(broken.monitoringEnabled, true);
});

test('describeStatus explains every state and stays quiet when healthy', () => {
    assert.equal(describeStatus({state: 'online', pending: 0, status: {healthy: true}}), '');
    assert.equal(describeStatus({state: 'starting'}), 'Starting clipboard service…');
    assert.equal(describeStatus({state: 'offline', pending: 0}), 'Service unavailable — new copies are not being saved');
    assert.match(describeStatus({state: 'offline', pending: 3}), /3 copies queued/);
    assert.match(describeStatus({state: 'offline', pending: 1}), /1 copy queued/);
    assert.match(describeStatus({state: 'online', pending: 2}), /Reconnecting/);
    assert.match(describeStatus({state: 'online', status: {healthy: false}}), /Storage problem/);
});

test('parseStatus validates the health report', () => {
    const status = parseStatus('{"protocol":1,"version":"0.2.0","entries":3,"pinned":1,' +
        '"dbPath":"/tmp/x.sqlite3","healthy":true,"migrated":true,"note":null}');
    assert.deepEqual(status, {
        protocol: 1, version: '0.2.0', entries: 3, pinned: 1, dbPath: '/tmp/x.sqlite3',
        healthy: true, migrated: true, note: null,
    });
    assert.equal(parseStatus('[]'), null);
    assert.equal(parseStatus(undefined), null);
});

test('event ids are unique and stable in shape', () => {
    let counter = 0;
    const random = () => 0.5;
    const now = () => 1700000000000;
    const prefix = newInstancePrefix(random, now);
    const first = nextEventId(prefix, counter++);
    const second = nextEventId(prefix, counter++);
    assert.match(first, /^[0-9a-z]+-[0-9a-z]+$/);
    assert.notEqual(first, second);
    assert.ok(first.startsWith(prefix));
    assert.notEqual(newInstancePrefix(random, now), newInstancePrefix(() => 0.9, now));
});
