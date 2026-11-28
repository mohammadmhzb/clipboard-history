// Logic tests that run with plain Node: they cover the modules the extension loads (protocol,
// outbox) and the reference implementation of the history rules (history/search/privacy), which is
// also the specification the Rust core mirrors.
//
// Run: node --test tests/node/     (the gjs suite in tests/run.js still runs under gjs)

import test from 'node:test';
import assert from 'node:assert/strict';

import {ClipboardHistory} from '../../lib/history.js';
import {filterEntries, previewMarkup, SearchController, escapeMarkup} from '../../lib/search.js';
import {PrivacyManager} from '../../lib/privacy.js';

let clock = 1000;
const makeHistory = (options = {}) => new ClipboardHistory({now: () => (clock += 10), ...options});

test('history: adds entries newest-first and keeps multiline Unicode', () => {
    const history = makeHistory();
    history.add('one');
    history.add('خط اول\nخط دوم 🌿');
    assert.deepEqual(history.entries.map(e => e.text), ['خط اول\nخط دوم 🌿', 'one']);
    assert.ok(history.entries[0].ts > history.entries[1].ts);
});

test('history: rejects consecutive duplicates', () => {
    const history = makeHistory();
    history.add('a');
    assert.equal(history.add('a'), null);
    assert.equal(history.entries.length, 1);
});

test('history: re-copy of an older entry moves it to the top and keeps the pin', () => {
    const history = makeHistory();
    history.add('a');
    history.togglePin(history.entries[0].id);
    history.add('b');
    history.add('a');
    assert.deepEqual(history.entries.map(e => e.text), ['a', 'b']);
    assert.equal(history.entries[0].pinned, true);
});

test('history: enforces max entries', () => {
    const history = makeHistory({maxEntries: 3});
    for (let i = 0; i < 10; i++) history.add(`x${i}`);
    assert.deepEqual(history.entries.map(e => e.text), ['x9', 'x8', 'x7']);
});

test('history: pinned entries survive cleanup and do not count against the limit', () => {
    const history = makeHistory({maxEntries: 2});
    history.add('keep');
    history.togglePin(history.entries[0].id);
    for (let i = 0; i < 5; i++) history.add(`x${i}`);
    assert.deepEqual(history.entries.map(e => e.text).sort(), ['keep', 'x3', 'x4']);
});

test('history: retention removes old unpinned entries only', () => {
    let now = 0;
    const history = new ClipboardHistory({retentionDays: 1, now: () => now});
    history.add('old');
    history.add('oldpin');
    history.togglePin(history.entries[0].id);
    now = 3 * 86400000;
    history.add('new');
    assert.deepEqual(history.entries.map(e => e.text).sort(), ['new', 'oldpin']);
});

test('history: delete and clear keep pins by default', () => {
    const history = makeHistory();
    history.add('a');
    history.add('b');
    history.add('c');
    assert.equal(history.remove(history.entries[1].id), true);
    assert.equal(history.remove('nope'), false);
    history.togglePin(history.entries[0].id);
    history.clear();
    assert.deepEqual(history.entries.map(e => e.text), ['c']);
    history.clear({keepPinned: false});
    assert.equal(history.entries.length, 0);
});

test('history: rejects empty, whitespace and oversized input', () => {
    const history = makeHistory({maxChars: 10});
    for (const value of [null, undefined, 42, {}, '', '   \n\t', 'x'.repeat(11)])
        assert.equal(history.add(value), null, String(value));
    assert.equal(history.entries.length, 0);
});

test('history: load drops garbage records and deduplicates by text', () => {
    const history = makeHistory();
    assert.equal(history.load(null), 0);
    assert.equal(history.load({entries: 'x'}), 0);
    const loaded = history.load({
        entries: [null, {text: 5}, {text: 'a', ts: 'x'}, {text: 'ok', ts: 5}, {text: 'ok', ts: 6},
            {text: 'p', ts: 9, pinned: true}],
    });
    assert.equal(loaded, 2);
    assert.deepEqual(history.entries.map(e => e.text), ['p', 'ok']);
    assert.ok(history.entries.every(e => e.id));
});

test('search: case-insensitive, multiline, Persian, empty query returns everything', () => {
    const history = makeHistory();
    history.add('Hello World');
    history.add('line1\nNEEDLE here');
    history.add('سلام دنیا');
    assert.equal(filterEntries(history.entries, 'needle').length, 1);
    assert.equal(filterEntries(history.entries, 'HELLO').length, 1);
    assert.equal(filterEntries(history.entries, 'دنیا').length, 1);
    assert.equal(filterEntries(history.entries, '').length, 3);
    assert.equal(filterEntries(history.entries, 'zzz').length, 0);
});

test('search: highlighting escapes markup and marks every match', () => {
    const markup = previewMarkup('a <b> & Foo foo', 'foo');
    assert.ok(markup.includes('&lt;b&gt;') && markup.includes('&amp;'));
    assert.equal((markup.match(/<span /g) || []).length, 2);
    assert.equal(escapeMarkup('<&>'), '&lt;&amp;&gt;');
});

test('search: 1000 entries still filter quickly', () => {
    const history = makeHistory({maxEntries: 5000});
    for (let i = 0; i < 1000; i++) history.add(`entry number ${i} lorem ipsum`);
    const start = performance.now();
    const results = filterEntries(history.entries, 'number 99');
    const elapsed = performance.now() - start;
    assert.ok(results.length > 0);
    assert.ok(elapsed < 50, `took ${elapsed.toFixed(2)}ms`);
});

test('search: SearchController debounces and cancels', () => {
    let fired = 0;
    let cancelled = 0;
    let pending = null;
    const controller = new SearchController({
        getEntries: () => [],
        onResults: () => fired++,
        schedule: fn => { pending = fn; return 1; },
        cancel: () => cancelled++,
    });
    controller.setQuery('a');
    controller.setQuery('ab');
    controller.setQuery('abc');
    assert.equal(fired, 0);
    assert.equal(cancelled, 2);
    pending();
    assert.equal(fired, 1);
    assert.equal(controller.query, 'abc');
});

test('privacy: paused, private mode, password hint and excluded app block capture', () => {
    const settings = {
        'monitoring-enabled': true,
        'private-mode': false,
        'detect-password-hints': true,
        'excluded-apps': ['org.keepassxc.KeePassXC'],
    };
    const privacy = new PrivacyManager(key => settings[key]);
    assert.equal(privacy.evaluate({}).capture, true);
    assert.equal(privacy.evaluate({mimeTypes: ['x-kde-passwordManagerHint']}).reason, 'sensitive-hint');
    assert.equal(privacy.evaluate({appIds: ['org.keepassxc.keepassxc.desktop']}).reason, 'excluded-app');
    settings['private-mode'] = true;
    assert.equal(privacy.evaluate({}).reason, 'private');
    settings['private-mode'] = false;
    settings['monitoring-enabled'] = false;
    assert.equal(privacy.evaluate({}).reason, 'paused');
});
