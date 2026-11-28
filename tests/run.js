// Run with:  gjs -m tests/run.js
import GLib from 'gi://GLib';
import Gio from 'gi://Gio';
import {ClipboardHistory} from '../lib/history.js';
import {filterEntries, previewMarkup, SearchController, escapeMarkup} from '../lib/search.js';
import {PrivacyManager} from '../lib/privacy.js';
import {HistoryStorage} from '../lib/storage.js';

let passed = 0, failed = 0;
const eq = (a, b, m = '') => { if (JSON.stringify(a) !== JSON.stringify(b)) throw new Error(`${m} expected ${JSON.stringify(b)} got ${JSON.stringify(a)}`); };
const ok = (c, m = 'assertion failed') => { if (!c) throw new Error(m); };
async function test(name, fn) {
    try { await fn(); passed++; print(`  ok   ${name}`); }
    catch (e) { failed++; print(`  FAIL ${name}: ${e.message}`); }
}
let t = 1000;
const mk = (o = {}) => new ClipboardHistory({now: () => (t += 10), ...o});

await test('adds entries newest-first, preserves multiline + Unicode/Persian', () => {
    const h = mk();
    h.add('one'); h.add('خط اول\nخط دوم 🌿');
    eq(h.entries.map(e => e.text), ['خط اول\nخط دوم 🌿', 'one']);
    ok(h.entries[0].ts > h.entries[1].ts, 'timestamps increase');
});
await test('rejects consecutive duplicates', () => {
    const h = mk(); h.add('a'); eq(h.add('a'), null); eq(h.entries.length, 1);
});
await test('re-copy of older entry moves it to the top, keeps pin', () => {
    const h = mk(); h.add('a'); h.togglePin(h.entries[0].id); h.add('b'); h.add('a');
    eq(h.entries.map(e => e.text), ['a', 'b']); eq(h.entries[0].pinned, true);
});
await test('enforces max entries', () => {
    const h = mk({maxEntries: 3}); for (let i = 0; i < 10; i++) h.add(`x${i}`);
    eq(h.entries.map(e => e.text), ['x9', 'x8', 'x7']);
});
await test('pinned entries survive size cleanup and do not count against the limit', () => {
    const h = mk({maxEntries: 2}); h.add('keep'); h.togglePin(h.entries[0].id);
    for (let i = 0; i < 5; i++) h.add(`x${i}`);
    eq(h.entries.map(e => e.text).sort(), ['keep', 'x3', 'x4']);
});
await test('retention removes old unpinned entries only', () => {
    let now = 0; const h = new ClipboardHistory({retentionDays: 1, now: () => now});
    h.add('old'); h.add('oldpin'); h.togglePin(h.entries[0].id);
    now = 3 * 86400000; h.add('new');
    eq(h.entries.map(e => e.text).sort(), ['new', 'oldpin']);
});
await test('delete and clear (keepPinned)', () => {
    const h = mk(); h.add('a'); h.add('b'); h.add('c');
    eq(h.remove(h.entries[1].id), true); eq(h.remove('nope'), false);
    h.togglePin(h.entries[0].id); h.clear(); eq(h.entries.map(e => e.text), ['c']);
    h.clear({keepPinned: false}); eq(h.entries.length, 0);
});
await test('invalid clipboard data is rejected', () => {
    const h = mk({maxChars: 10});
    for (const v of [null, undefined, 42, {}, '', '   \n\t', 'x'.repeat(11)]) eq(h.add(v), null, String(v));
    eq(h.entries.length, 0);
});
await test('load() drops garbage records and dedupes', () => {
    const h = mk();
    eq(h.load(null), 0); eq(h.load({entries: 'x'}), 0);
    const n = h.load({entries: [null, {text: 5}, {text: 'a', ts: 'x'}, {text: 'ok', ts: 5}, {text: 'ok', ts: 6}, {text: 'p', ts: 9, pinned: true}]});
    eq(n, 2); eq(h.entries.map(e => e.text), ['p', 'ok']); ok(h.entries.every(e => e.id));
});
await test('search: case-insensitive, multiline, Persian, empty query returns all', () => {
    const h = mk(); h.add('Hello World'); h.add('line1\nNEEDLE here'); h.add('سلام دنیا');
    eq(filterEntries(h.entries, 'needle').length, 1);
    eq(filterEntries(h.entries, 'HELLO').length, 1);
    eq(filterEntries(h.entries, 'دنیا').length, 1);
    eq(filterEntries(h.entries, '').length, 3);
    eq(filterEntries(h.entries, 'zzz').length, 0);
});
await test('search: highlight escapes markup and marks matches', () => {
    const m = previewMarkup('a <b> & Foo foo', 'foo');
    ok(m.includes('&lt;b&gt;') && m.includes('&amp;'), 'escaped');
    eq((m.match(/<span /g) || []).length, 2);
    eq(escapeMarkup('<&>'), '&lt;&amp;&gt;');
});
await test('search: 1,000 entries filter quickly', () => {
    const h = mk({maxEntries: 5000}); for (let i = 0; i < 1000; i++) h.add(`entry number ${i} lorem ipsum`);
    const s = GLib.get_monotonic_time(); const r = filterEntries(h.entries, 'number 99'); const ms = (GLib.get_monotonic_time() - s) / 1000;
    ok(r.length > 0 && ms < 50, `took ${ms}ms`); print(`       (1000 entries: ${ms.toFixed(2)} ms)`);
});
await test('SearchController debounces', () => {
    const q = []; let fired = 0, cancelled = 0, pending = null;
    const c = new SearchController({getEntries: () => [], onResults: () => fired++, schedule: fn => { pending = fn; return 1; }, cancel: () => cancelled++});
    c.setQuery('a'); c.setQuery('ab'); c.setQuery('abc'); eq(fired, 0); eq(cancelled, 2); pending(); eq(fired, 1); eq(c.query, 'abc');
});
await test('private mode / paused / password hint / excluded app block capture', () => {
    const s = {'monitoring-enabled': true, 'private-mode': false, 'detect-password-hints': true, 'excluded-apps': ['org.keepassxc.KeePassXC']};
    const p = new PrivacyManager(k => s[k]);
    eq(p.evaluate({}).capture, true);
    eq(p.evaluate({mimeTypes: ['x-kde-passwordManagerHint']}).reason, 'sensitive-hint');
    eq(p.evaluate({appIds: ['org.keepassxc.keepassxc.desktop']}).reason, 'excluded-app');
    s['private-mode'] = true; eq(p.evaluate({}).reason, 'private');
    s['private-mode'] = false; s['monitoring-enabled'] = false; eq(p.evaluate({}).reason, 'paused');
});

const dir = GLib.dir_make_tmp('cbh-test-XXXXXX');
const load = st => new Promise(res => st.load(res));
await test('persistence across restart (file is 0600), pinned survives', async () => {
    const h = mk(); h.add('persist me — سلام'); h.add('pinned one'); h.togglePin(h.entries[0].id);
    const st = new HistoryStorage(dir); st.scheduleSave(() => h.serialize()); st.destroy();
    const info = Gio.File.new_for_path(`${dir}/history.json`).query_info('unix::mode', 0, null);
    eq(info.get_attribute_uint32('unix::mode') & 0o777, 0o600);
    const h2 = mk(); h2.load(await load(new HistoryStorage(dir)));
    eq(h2.entries.map(e => [e.text, e.pinned]), [['pinned one', true], ['persist me — سلام', false]]);
});
await test('async debounced save writes the file', async () => {
    const h = mk(); h.add('async'); const st = new HistoryStorage(dir, {saveDelayMs: 20});
    await load(st);
    st.scheduleSave(() => h.serialize());
    await new Promise(r => GLib.timeout_add(GLib.PRIORITY_DEFAULT, 300, () => { r(); return GLib.SOURCE_REMOVE; }));
    const h2 = mk(); h2.load(await load(new HistoryStorage(dir))); eq(h2.entries[0].text, 'async');
});
// --- data-loss regressions: whatever cannot be read completely is never overwritten -------------
const ENCODER = new TextEncoder();
const read = path => new TextDecoder().decode(GLib.file_get_contents(path)[1]);
const tick = ms => new Promise(r => GLib.timeout_add(GLib.PRIORITY_DEFAULT, ms, () => { r(); return GLib.SOURCE_REMOVE; }));
const backups = d => {
    const out = [];
    const it = Gio.File.new_for_path(d).enumerate_children('standard::name', 0, null);
    for (let i; (i = it.next_file(null));)
        if (i.get_name().startsWith('history.json.backup-')) out.push(`${d}/${i.get_name()}`);
    return out;
};

/** What extension.js does at start-up, then a copy, a clear, a debounced save and shutdown. */
async function session(d) {
    const st = new HistoryStorage(d, {saveDelayMs: 10}), h = mk();
    let problem;
    const data = await new Promise(res => st.load((x, p) => { problem = p; res(x); }));
    if (data) h.load(data);
    h.add('new copy');
    st.scheduleSave(() => h.serialize()); await tick(60);
    h.clear();
    st.scheduleSave(() => h.serialize()); st.destroy(); await tick(30);
    return {problem, history: h};
}

const damaged = {
    'newer format': '{"version":2,"items":[{"text":"precious"}]}',
    'entries is not a list': '{"version":1,"entries":{"0":{"text":"precious","ts":1}}}',
    'top level is a list': '[{"text":"precious","ts":1}]',
    'JSON null': 'null',
    'missing version': '{"entries":[{"text":"precious","ts":1}]}',
    'unknown top-level field': '{"version":1,"entries":[],"folders":["precious"]}',
    'unknown entry field': '{"version":1,"entries":[{"text":"a","ts":1,"html":"precious"}]}',
    'one bad record': '{"version":1,"entries":[{"text":"precious","ts":1},{"text":"b","ts":"x"}]}',
    'duplicate record': '{"version":1,"entries":[{"text":"precious","ts":1},{"text":"precious","ts":2,"pinned":true}]}',
    'pinned is not a boolean': '{"version":1,"entries":[{"text":"precious","ts":1,"pinned":"yes"}]}',
    'truncated': '{"version":1,"entries":[{"text":"precious","ts":1},{"te',
    'not JSON': '{not json precious',
    'empty file': '',
};
for (const [label, content] of Object.entries(damaged)) {
    await test(`preserved byte for byte, with a backup: ${label}`, async () => {
        const d = GLib.dir_make_tmp('cbh-bad-XXXXXX'), path = `${d}/history.json`;
        GLib.file_set_contents(path, content);
        const {problem} = await session(d);
        eq(read(path), content, 'original');
        ok(problem, 'problem reported');
        const expected = content === '' ? 0 : 1;      // an empty file has nothing to back up
        eq(backups(d).length, expected, 'backups');
        if (expected) eq(read(backups(d)[0]), content, 'backup');
        await session(d);           // GNOME re-enables extensions after every screen unlock
        eq(read(path), content, 'original after a second start');
        eq(backups(d).length, expected, 'identical content is backed up once');
    });
}
await test('invalid UTF-8 is preserved, not silently re-encoded', async () => {
    const d = GLib.dir_make_tmp('cbh-utf8-XXXXXX'), path = `${d}/history.json`;
    const bytes = [...ENCODER.encode('{"version":1,"entries":[{"text":"a'), 0xff, ...ENCODER.encode('b","ts":1}]}')];
    GLib.file_set_contents(path, new Uint8Array(bytes));
    const {problem} = await session(d);
    ok(problem, 'problem reported');
    eq(Array.from(GLib.file_get_contents(path)[1]), bytes);
});
await test('valid records of a partly damaged file are still shown', async () => {
    const d = GLib.dir_make_tmp('cbh-part-XXXXXX');
    GLib.file_set_contents(`${d}/history.json`, damaged['one bad record']);
    const {problem, history} = await session(d);
    eq(problem.reason, 'partial');
    ok(history.load(JSON.parse(damaged['one bad record'])) === 1);
});
await test('a failed read is not an empty history: nothing is written', async () => {
    // A directory in the file's place makes the read fail, even when running as root.
    const d = GLib.dir_make_tmp('cbh-unreadable-XXXXXX');
    GLib.mkdir_with_parents(`${d}/history.json`, 0o700);
    GLib.file_set_contents(`${d}/history.json/keep`, 'precious');
    const {problem} = await session(d);
    eq(problem.reason, 'unreadable');
    eq(read(`${d}/history.json/keep`), 'precious');
});
await test('saving before the load has finished cannot overwrite the file', async () => {
    const d = GLib.dir_make_tmp('cbh-early-XXXXXX'), path = `${d}/history.json`;
    const content = '{"version":1,"entries":[{"text":"precious","ts":1}]}';
    GLib.file_set_contents(path, content);
    const st = new HistoryStorage(d, {saveDelayMs: 5});
    st.scheduleSave(() => mk().serialize()); await tick(40); st.destroy();
    eq(read(path), content);
});
await test('a healthy file is loaded and updated as before, without backups', async () => {
    const d = GLib.dir_make_tmp('cbh-good-XXXXXX'), path = `${d}/history.json`;
    GLib.file_set_contents(path, '{"version":1,"entries":[{"text":"old","ts":1},{"id":"p","text":"pin","ts":2,"pinned":true}]}');
    const {problem} = await session(d);
    eq(problem, null); eq(backups(d).length, 0);
    eq(JSON.parse(read(path)).entries.map(e => e.text), ['pin']);
});
await test('missing file on first run is fine', async () => {
    eq(await load(new HistoryStorage(GLib.dir_make_tmp('cbh-empty-XXXXXX'))), null);
});

print(`\n${passed} passed, ${failed} failed`);
imports.system.exit(failed ? 1 : 0);
