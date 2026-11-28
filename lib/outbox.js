// Buffers clipboard events while the Rust service is unreachable. Pure: timers and the sender are
// injected, so this is unit-tested under Node and runs unchanged in GNOME Shell.
//
// Guarantees:
// - A record is only removed from the queue after the sender confirmed it. A failed send keeps it.
// - Each record carries an event id generated once. Retries reuse it and the daemon deduplicates
//   on it, so a reconnect or a timeout can never create a second entry.
// - The queue is bounded: if the service stays down, the oldest copies are dropped (and reported)
//   instead of growing without limit inside the shell process.
// - Retries back off exponentially with jitter, so a crashed service does not spin.

const DEFAULT_MAX = 500;
const DEFAULT_RETRY_BASE_MS = 500;
const DEFAULT_RETRY_MAX_MS = 30000;

export class Outbox {
    constructor({
        send,
        max = DEFAULT_MAX,
        retryBaseMs = DEFAULT_RETRY_BASE_MS,
        retryMaxMs = DEFAULT_RETRY_MAX_MS,
        now = () => Date.now(),
        random = Math.random,
        schedule = (fn, ms) => setTimeout(fn, ms),
        cancel = id => clearTimeout(id),
        onDrop = null,
        onPendingChange = null,
    }) {
        if (typeof send !== 'function') throw new Error('Outbox needs a send function');
        this._send = send;
        this._max = Math.max(1, max);
        this._retryBase = Math.max(1, retryBaseMs);
        this._retryMax = Math.max(this._retryBase, retryMaxMs);
        this._now = now;
        this._random = random;
        this._schedule = schedule;
        this._cancel = cancel;
        this._onDrop = onDrop;
        this._onPendingChange = onPendingChange;

        this._queue = [];
        this._known = new Set();     // event ids currently queued
        this._timer = 0;
        this._retryMs = this._retryBase;
        this._flushing = false;
        this._again = false;
        this._destroyed = false;
    }

    get size() {
        return this._queue.length;
    }

    get pending() {
        return this._queue.length;
    }

    /** Copy of the queue in delivery order; used to persist it across a shell restart. */
    get records() {
        return this._queue.slice();
    }

    /** `record` is {eventId, text, ts, sourceApp, appIds, mimeTypes}. */
    enqueue(record) {
        if (this._destroyed) return {queued: false, dropped: 0};
        if (!record || typeof record.eventId !== 'string' || record.eventId === '')
            throw new Error('Outbox.enqueue needs an eventId');
        if (this._known.has(record.eventId)) return {queued: false, dropped: 0};

        this._queue.push(record);
        this._known.add(record.eventId);

        let dropped = 0;
        while (this._queue.length > this._max) {
            const oldest = this._queue.shift();
            this._known.delete(oldest.eventId);
            dropped++;
        }
        if (dropped > 0) this._onDrop?.(dropped);
        this._notifyPending();
        return {queued: true, dropped};
    }

    /** Sends queued records in order. Safe to call repeatedly; never sends a record twice. */
    async flush() {
        if (this._destroyed) return;
        if (this._flushing) {
            this._again = true;
            return;
        }
        this._flushing = true;
        try {
            while (this._queue.length > 0 && !this._destroyed) {
                const record = this._queue[0];
                let ok = false;
                try {
                    ok = await this._send(record);
                } catch {
                    ok = false;
                }
                if (!ok) {
                    this.markOffline();
                    return;
                }
                // Only drop it once the daemon confirmed it.
                this._queue.shift();
                this._known.delete(record.eventId);
                this._retryMs = this._retryBase;
                this._notifyPending();
            }
            this._cancelTimer();
        } finally {
            this._flushing = false;
            // A caller asked for another flush while we were busy. Do not restart immediately if a
            // retry timer is already pending, otherwise a failing service is hammered.
            if (this._again) {
                this._again = false;
                if (this._queue.length > 0 && !this._timer) void this.flush();
            }
        }
    }

    markOnline() {
        if (this._destroyed) return;
        this._retryMs = this._retryBase;
        this._cancelTimer();
        if (this._queue.length > 0) void this.flush();
    }

    markOffline() {
        if (this._destroyed) return;
        this._scheduleRetry();
    }

    /** Stops timers. Returns how many records were still queued (they are lost by design). */
    destroy() {
        this._destroyed = true;
        this._cancelTimer();
        const pending = this._queue.length;
        this._queue = [];
        this._known.clear();
        return pending;
    }

    _scheduleRetry() {
        if (this._destroyed || this._timer) return;
        const jitter = 1 + this._random() * 0.2;
        const delay = Math.min(this._retryMs, this._retryMax) * jitter;
        this._retryMs = Math.min(this._retryMs * 2, this._retryMax);
        this._timer = this._schedule(() => {
            this._timer = 0;
            void this.flush();
        }, Math.round(delay));
    }

    _cancelTimer() {
        if (!this._timer) return;
        this._cancel(this._timer);
        this._timer = 0;
    }

    _notifyPending() {
        this._onPendingChange?.(this._queue.length);
    }
}
