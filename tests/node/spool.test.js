// Durable spool tests: the queue that survives a shell restart.

import test from 'node:test';
import assert from 'node:assert/strict';

import {
    SPOOL_VERSION,
    capRecords,
    decodeSpool,
    encodeSpool,
} from '../../lib/spool.js';

function record(eventId, text, extra = {}) {
    return {eventId, text, ts: 1, sourceApp: null, appIds: [], mimeTypes: [], ...extra};
}

test('encode/decode roundtrip keeps order and fields', () => {
    const records = [
        record('a', 'first', {sourceApp: 'org.gnome.Nautilus', appIds: ['x'], mimeTypes: ['text/plain']}),
        record('b', 'second'),
    ];
    const decoded = decodeSpool(encodeSpool(records));
    assert.equal(decoded.error, null);
    assert.equal(decoded.dropped, 0);
    assert.deepEqual(decoded.records, [
        record('a', 'first', {sourceApp: 'org.gnome.Nautilus', appIds: ['x'], mimeTypes: ['text/plain']}),
        record('b', 'second'),
    ]);
});

test('the document carries its version and a timestamp', () => {
    const doc = JSON.parse(encodeSpool([record('a', 'x')]));
    assert.equal(doc.version, SPOOL_VERSION);
    assert.equal(typeof doc.savedAt, 'number');
    assert.equal(doc.records.length, 1);
});

test('unknown versions and broken JSON are rejected as a whole', () => {
    assert.equal(decodeSpool(`{"version":2,"records":[]}`).error, 'unsupported-format');
    assert.equal(decodeSpool(`{"records":[]}`).error, 'unsupported-format');
    assert.equal(decodeSpool('[1,2,3]').error, 'unsupported-format');
    assert.equal(decodeSpool('{not json').error, 'not-json');
    assert.equal(decodeSpool('').error, 'empty');
    assert.deepEqual(decodeSpool('{not json').records, []);
});

test('unusable records are dropped but the readable ones survive', () => {
    const raw = JSON.stringify({
        version: SPOOL_VERSION,
        records: [
            record('a', 'keep me'),
            {eventId: '', text: 'no id', ts: 1},
            {eventId: 'c', text: '', ts: 1},
            {eventId: 'd', text: 'bad ts', ts: 'x'},
            {eventId: 'e', text: 'keep me too', ts: 2, appIds: 'not-a-list'},
            null,
            'nope',
        ],
    });
    const decoded = decodeSpool(raw);
    assert.equal(decoded.error, null);
    assert.deepEqual(decoded.records.map(r => r.eventId), ['a', 'e']);
    assert.equal(decoded.dropped, 5);
    assert.deepEqual(decoded.records[1].appIds, [], 'a bad appIds value is replaced by an empty list');
});

test('duplicate event ids are collapsed', () => {
    const raw = JSON.stringify({
        version: SPOOL_VERSION,
        records: [record('same', 'one'), record('same', 'two'), record('other', 'three')],
    });
    const decoded = decodeSpool(raw);
    assert.deepEqual(decoded.records.map(r => r.text), ['one', 'three']);
    assert.equal(decoded.dropped, 1);
});

test('the cap drops the oldest records first', () => {
    const records = [record('1', 'a'), record('2', 'b'), record('3', 'c')];
    assert.deepEqual(capRecords(records, {maxRecords: 2}).records.map(r => r.text), ['b', 'c']);
    assert.equal(capRecords(records, {maxRecords: 2}).dropped, 1);

    const chars = capRecords([
        record('1', 'x'.repeat(10)),
        record('2', 'y'.repeat(10)),
        record('3', 'z'.repeat(10)),
    ], {maxChars: 25});
    assert.deepEqual(chars.records.map(r => r.eventId), ['2', '3']);
    assert.equal(chars.dropped, 1);
});

test('encode applies the cap so a spool file cannot grow without bound', () => {
    const many = Array.from({length: 10}, (_, i) => record(`e${i}`, 'x'.repeat(100)));
    const doc = JSON.parse(encodeSpool(many, {maxRecords: 4, maxChars: 1000}));
    assert.equal(doc.records.length, 4);
    assert.deepEqual(doc.records.map(r => r.eventId), ['e6', 'e7', 'e8', 'e9']);
});

test('decode also applies the cap it is given', () => {
    const raw = JSON.stringify({
        version: SPOOL_VERSION,
        records: [record('1', 'a'), record('2', 'b'), record('3', 'c')],
    });
    const decoded = decodeSpool(raw, {maxRecords: 1});
    assert.deepEqual(decoded.records.map(r => r.eventId), ['3']);
    assert.equal(decoded.dropped, 2);
});
