// Outbox tests: buffering while the Rust service is down, exactly-once delivery across retries and
// bounded memory. These run under Node with injected timers, so they are deterministic and fast.

import test from 'node:test';
import assert from 'node:assert/strict';

import {Outbox} from '../../lib/outbox.js';

const settle = async () => {
    for (let i = 0; i < 6; i++) await new Promise(resolve => setImmediate(resolve));
};

function fakeTimers() {
    let nextId = 1;
    const timers = new Map();
    return {
        schedule(fn, ms) {
            const id = nextId++;
            timers.set(id, {fn, ms});
            return id;
        },
        cancel(id) {
            timers.delete(id);
        },
        get count() {
            return timers.size;
        },
        get next() {
            const entry = [...timers.entries()][0];
            return entry ? {id: entry[0], ...entry[1]} : null;
        },
        async runNext() {
            const entry = this.next;
            if (!entry) return false;
            timers.delete(entry.id);
            entry.fn();
            await settle();
            return true;
        },
    };
}

function record(eventId, text) {
    return {eventId, text, ts: 1, sourceApp: null, appIds: [], mimeTypes: []};
}

test('delivers queued copies in order', async () => {
    const sent = [];
    const outbox = new Outbox({send: async r => { sent.push(r.text); return true; }});
    outbox.enqueue(record('1', 'a'));
    outbox.enqueue(record('2', 'b'));

    assert.equal(outbox.pending, 2);
    await outbox.flush();
    assert.deepEqual(sent, ['a', 'b']);
    assert.equal(outbox.pending, 0);
});

test('keeps a record when delivery fails and retries with the same event id', async () => {
    const timers = fakeTimers();
    const attempts = [];
    const outbox = new Outbox({
        send: async r => { attempts.push(r.eventId); return attempts.length > 1; },
        schedule: timers.schedule,
        cancel: timers.cancel,
        retryBaseMs: 100,
        retryMaxMs: 1000,
        random: () => 0,
    });
    outbox.enqueue(record('evt', 'copy'));

    await outbox.flush();
    assert.equal(outbox.pending, 1, 'not delivered, so it stays queued');
    assert.equal(timers.count, 1, 'a retry was scheduled');
    assert.equal(timers.next.ms, 100);

    await timers.runNext();
    assert.equal(outbox.pending, 0, 'delivered on retry');
    assert.deepEqual(attempts, ['evt', 'evt'], 'the retry reuses the event id');
    assert.equal(timers.count, 0, 'no timer left behind');
});

test('a copy the daemon rejects is not retried', async () => {
    const outbox = new Outbox({send: async () => true});   // policy rejections resolve as handled
    outbox.enqueue(record('evt', 'private'));
    await outbox.flush();
    assert.equal(outbox.pending, 0);
});

test('the same event id is never queued twice', async () => {
    const sent = [];
    const outbox = new Outbox({send: async r => { sent.push(r.eventId); return true; }});
    outbox.enqueue(record('evt', 'a'));
    const second = outbox.enqueue(record('evt', 'a'));
    assert.equal(second.queued, false);
    await outbox.flush();
    assert.deepEqual(sent, ['evt']);
});

test('the queue is bounded and reports what it dropped', async () => {
    const drops = [];
    const outbox = new Outbox({send: async () => false, max: 2, onDrop: n => drops.push(n)});
    outbox.enqueue(record('1', 'a'));
    outbox.enqueue(record('2', 'b'));
    outbox.enqueue(record('3', 'c'));

    assert.equal(outbox.pending, 2);
    assert.deepEqual(drops, [1], 'oldest copy is dropped, and the drop is reported');
});

test('retry delay grows exponentially and is capped', async () => {
    const timers = fakeTimers();
    const outbox = new Outbox({
        send: async () => false,
        schedule: timers.schedule,
        cancel: timers.cancel,
        retryBaseMs: 100,
        retryMaxMs: 300,
        random: () => 0,
    });
    outbox.enqueue(record('evt', 'a'));

    await outbox.flush();
    assert.equal(timers.next.ms, 100);
    await timers.runNext();
    assert.equal(timers.next.ms, 200);
    await timers.runNext();
    assert.equal(timers.next.ms, 300);
    await timers.runNext();
    assert.equal(timers.next.ms, 300, 'capped');
});

test('markOnline flushes immediately and resets the backoff', async () => {
    const timers = fakeTimers();
    let online = false;
    const sent = [];
    const outbox = new Outbox({
        send: async r => { if (!online) return false; sent.push(r.text); return true; },
        schedule: timers.schedule,
        cancel: timers.cancel,
        retryBaseMs: 100,
        random: () => 0,
    });
    outbox.enqueue(record('1', 'a'));
    await outbox.flush();
    assert.equal(timers.count, 1);

    online = true;
    outbox.markOnline();
    await settle();
    assert.deepEqual(sent, ['a']);
    assert.equal(outbox.pending, 0);
    assert.equal(timers.count, 0, 'pending retry cancelled');
});

test('concurrent flushes do not send a record twice', async () => {
    const sent = [];
    let release;
    const gate = new Promise(resolve => { release = resolve; });
    const outbox = new Outbox({
        send: async r => { sent.push(r.text); await gate; return true; },
    });
    outbox.enqueue(record('1', 'a'));

    const first = outbox.flush();
    const second = outbox.flush();
    release();
    await Promise.all([first, second]);
    assert.deepEqual(sent, ['a']);
    assert.equal(outbox.pending, 0);
});

test('destroy cancels timers and reports the undelivered copies', async () => {
    const timers = fakeTimers();
    const outbox = new Outbox({
        send: async () => false,
        schedule: timers.schedule,
        cancel: timers.cancel,
        random: () => 0,
    });
    outbox.enqueue(record('1', 'a'));
    await outbox.flush();
    assert.equal(timers.count, 1);

    assert.equal(outbox.destroy(), 1);
    assert.equal(timers.count, 0);
    assert.equal(outbox.pending, 0);
    outbox.enqueue(record('2', 'b'));
    assert.equal(outbox.pending, 0, 'a destroyed outbox accepts nothing');
});
