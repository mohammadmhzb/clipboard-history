// D-Bus client for the Rust service. This is the only file in the extension that talks to
// org.clipboardhistory.Service; everything asynchronous is callback based (no synchronous IPC on
// the shell's main thread).
//
// Lifecycle:
//   enable()  -> restore the spooled queue, create the proxy, probe, watch the name owner
//   unavailable / crashed -> state 'offline', copies go to the outbox (and are spooled to disk),
//                            retried with backoff
//   available again -> re-apply settings, reload history, flush the outbox
//   Changed signal -> refresh the mirror (also covers writes from other clients)
//   disable() -> persist anything still pending, stop timers, drop the proxy

import Gio from 'gi://Gio';
import GLib from 'gi://GLib';

import {Outbox} from './outbox.js';
import {SpoolFile} from './spool-file.js';
import {decodeSpool, encodeSpool} from './spool.js';
import {
    SERVICE_NAME,
    SERVICE_PATH,
    SERVICE_IFACE,
    nextEventId,
    newInstancePrefix,
    parseAddResult,
    parseEntries,
    parseEntry,
    parseSettings,
    parseStatus,
} from './protocol.js';

const PROBE_TIMEOUT_MS = 1500;
const CALL_TIMEOUT_MS = 3000;
const MUTATION_TIMEOUT_MS = 2000;
const RETRY_INTERVAL_MS = 3000;
const REFRESH_DEBOUNCE_MS = 120;
export const DEFAULT_LIST_LIMIT = 500;
export const DEFAULT_SEARCH_LIMIT = 200;

export class ClipboardService {
    constructor({onEntries, onState, onCopyRequested, logger = console} = {}) {
        this._onEntries = onEntries ?? (() => {});
        this._onState = onState ?? (() => {});
        // Called when a desktop client (the Slint application) asks for an entry to be copied.
        this._onCopyRequested = onCopyRequested ?? (() => {});
        this._log = message => logger.log(`clipboard-history: ${message}`);

        this._proxy = null;
        this._state = 'starting';        // 'starting' | 'online' | 'offline'
        this._status = null;
        this._settings = null;
        this._prefix = 'cbh';
        this._seq = 0;
        this._retryId = 0;
        this._refreshId = 0;
        this._creating = false;
        this._checking = false;
        this._closed = false;

        this._outbox = new Outbox({
            send: record => this._sendAdd(record),
            onDrop: count => this._log(`${count} buffered copy/copies dropped (queue full)`),
            onPendingChange: () => this._onPendingChanged(),
        });
        // Durable copy of the queue, so a shell restart does not lose undelivered copies.
        this._spool = new SpoolFile({logger});
    }

    get available() {
        return this._state === 'online';
    }

    get state() {
        return this._state;
    }

    get status() {
        return this._status;
    }

    enable() {
        this._closed = false;
        this._prefix = newInstancePrefix(Math.random, Date.now);
        this._restoreSpool();
        this._createProxy();
    }

    disable() {
        this._closed = true;
        this._stopRetry();
        if (this._refreshId) {
            GLib.source_remove(this._refreshId);
            this._refreshId = 0;
        }
        // Keep undelivered copies for the next session. This is the last chance to persist them.
        const pendingRecords = this._outbox.records;
        try {
            if (pendingRecords.length > 0) {
                if (this._spool.saveSync(encodeSpool(pendingRecords)))
                    this._log(`${pendingRecords.length} pending cop(y/ies) kept on disk for the next session`);
            } else {
                this._spool.clearSync();
            }
        } catch (e) {
            this._log(`could not persist pending copies: ${e.message}`);
        }
        this._spool.destroy();
        if (this._proxy) {
            try {
                this._proxy.run_dispose();
            } catch {
                // Older shells may not have run_dispose on the proxy; dropping the reference is enough.
            }
        }
        this._proxy = null;
        this._outbox.destroy();
        this._onEntries = () => {};
        this._onState = () => {};
        this._onCopyRequested = () => {};
    }

    // ---- durable queue ---------------------------------------------------------------------

    _restoreSpool() {
        this._spool.loadAsync((text, problem) => {
            if (this._closed) return;
            if (problem) {
                this._log(`cannot read the spooled copies (${problem}); continuing without them`);
                return;
            }
            if (!text) return;

            const {records, dropped, error} = decodeSpool(text);
            if (error) {
                const backup = this._spool.quarantineSync();
                this._log(`the spool file was unreadable (${error})` +
                    (backup ? `; moved to ${backup}` : ''));
                return;
            }
            if (dropped > 0) this._log(`discarded ${dropped} unusable spooled cop(y/ies)`);
            if (records.length === 0) {
                this._spool.clear();
                return;
            }
            for (const record of records) this._outbox.enqueue(record);
            this._log(`recovered ${records.length} spooled cop(y/ies) from the previous session`);
            this._emitState();
            void this._outbox.flush();
        });
    }

    _onPendingChanged() {
        this._emitState();
        const records = this._outbox.records;
        try {
            if (records.length === 0) this._spool.clear();
            // Serialised only when the debounce fires, so bursts do not block the shell.
            else this._spool.save(() => encodeSpool(this._outbox.records));
        } catch (e) {
            this._log(`could not spool pending copies: ${e.message}`);
        }
    }

    // ---- copy requests from desktop clients -------------------------------------------------

    /**
     * A desktop client asked for an entry to be copied. The daemon records the request and emits
     * the signal; the shell performs the actual clipboard write, because only the compositor's
     * shell can do that reliably on Wayland.
     */
    async _handleCopyRequested() {
        if (this._closed) return;
        const id = await this._request(
            'TakePendingCopy', null, [], out => (typeof out[0] === 'string' ? out[0] : ''));
        if (!id || this._closed) return;

        const payload = await this._request(
            'GetEntry', '(s)', [id], out => (typeof out[0] === 'string' ? out[0] : ''));
        if (!payload || this._closed) return;

        const entry = parseEntry(payload);
        if (!entry) {
            this._log('a requested copy refers to an entry that no longer exists');
            return;
        }
        try {
            this._onCopyRequested(entry.text);
        } catch (e) {
            this._log(`copying a requested entry failed: ${e.message}`);
        }
    }

    // ---- clipboard events ------------------------------------------------------------------

    /** Queues one copy. Never blocks and never throws; delivery is guaranteed while we live. */
    add(text, {appIds = [], mimeTypes = [], sourceApp = null} = {}) {
        if (this._closed || typeof text !== 'string' || text === '') return;
        const record = {
            eventId: nextEventId(this._prefix, this._seq++),
            text,
            ts: Date.now(),
            sourceApp,
            appIds: Array.isArray(appIds) ? appIds.filter(a => typeof a === 'string') : [],
            mimeTypes: Array.isArray(mimeTypes) ? mimeTypes.filter(m => typeof m === 'string') : [],
        };
        this._outbox.enqueue(record);
        this._emitState();
        void this._outbox.flush();
    }

    async _sendAdd(record) {
        try {
            const out = await this._call(
                'Add',
                new GLib.Variant('(sssasas)', [
                    record.text,
                    record.eventId,
                    record.sourceApp ?? '',
                    record.mimeTypes,
                    record.appIds,
                ]),
                MUTATION_TIMEOUT_MS);
            const result = parseAddResult(out[0]);
            if (!result) return false;   // unreadable answer: keep the copy and retry
            if (this._state !== 'online') this._goOnline();
            // A rejected copy (private mode, excluded app, duplicate) was still handled: never retry.
            this._refreshSoon();
            return true;
        } catch {
            return false;
        }
    }

    // ---- queries and mutations -------------------------------------------------------------

    async list(limit = DEFAULT_LIST_LIMIT) {
        return this._request('List', '(u)', [limit], out => parseEntries(out[0]));
    }

    async search(query, limit = DEFAULT_SEARCH_LIMIT) {
        return this._request('Search', '(su)', [String(query), limit], out => parseEntries(out[0]));
    }

    async pin(id, pinned) {
        const result = await this._request('Pin', '(sb)', [id, pinned === true], out => out[0] === true);
        this._refreshSoon();
        return result;
    }

    async remove(id) {
        const result = await this._request('Delete', '(s)', [id], out => out[0] === true);
        this._refreshSoon();
        return result;
    }

    async clear(keepPinned = true) {
        const result = await this._request('Clear', '(b)', [keepPinned === true], out => out[0]);
        this._refreshSoon();
        return result;
    }

    async getSettings() {
        return this._request('GetSettings', null, [], out => parseSettings(out[0]));
    }

    /** Remembers the payload so it can be re-applied after a service restart. */
    async updateSettings(settings) {
        this._settings = settings;
        // Before the proxy exists the payload is only cached; _goOnline() applies it.
        if (!this._proxy) return null;
        const applied = await this._request(
            'UpdateSettings', '(s)', [JSON.stringify(settings)], out => parseSettings(out[0]));
        if (applied) this._refreshSoon();
        return applied;
    }

    async status() {
        return this._request('Status', null, [], out => {
            this._status = parseStatus(out[0]);
            this._emitState();
            return this._status;
        });
    }

    async flush() {
        return this._request('Flush', null, [], out => out[0] === true);
    }

    /** Reloads the mirror. Resolves to the new entries, or null while offline. */
    async refresh(limit = DEFAULT_LIST_LIMIT) {
        const entries = await this.list(limit);
        if (entries) this._onEntries(entries);
        return entries;
    }

    // ---- connection handling ---------------------------------------------------------------

    _createProxy() {
        if (this._closed || this._creating) return;
        this._creating = true;
        Gio.DBusProxy.new_for_bus(Gio.BusType.SESSION, Gio.DBusProxyFlags.NONE, null,
            SERVICE_NAME, SERVICE_PATH, SERVICE_IFACE, null,
            (source, res) => {
                this._creating = false;
                if (this._closed) return;
                let proxy;
                try {
                    proxy = Gio.DBusProxy.new_for_bus_finish(res);
                } catch (e) {
                    this._log(`cannot reach ${SERVICE_NAME}: ${e.message}`);
                    this._goOffline();
                    return;
                }
                this._proxy = proxy;
                proxy.connect('notify::g-name-owner', () => this._onOwnerChanged());
                // The daemon emits Changed after a mutation that altered history (including ones
                // made by another client). A missed signal only costs one refresh.
                proxy.connect('g-signal', (_proxy, _sender, signal) => {
                    if (signal === 'Changed') this._refreshSoon();
                    else if (signal === 'CopyRequested') void this._handleCopyRequested();
                });
                void this._check();
            });
    }

    _onOwnerChanged() {
        if (this._closed) return;
        const owner = this._proxy?.get_name_owner?.() ?? null;
        if (owner) void this._check();
        else this._goOffline();
    }

    async _check() {
        if (this._closed || !this._proxy || this._checking) return;
        this._checking = true;
        try {
            await this._call('Ping', null, PROBE_TIMEOUT_MS);
            this._goOnline();
        } catch {
            this._goOffline();
        } finally {
            this._checking = false;
        }
    }

    _goOnline() {
        const wasOffline = this._state !== 'online';
        this._setState('online');
        this._stopRetry();
        if (!wasOffline) return;

        this._log('service available');
        if (this._settings) void this.updateSettings(this._settings);
        void this.refresh();
        void this.status();
        // A client may have asked for a copy while we were disconnected.
        void this._handleCopyRequested();
        this._outbox.markOnline();
    }

    _goOffline() {
        if (this._state !== 'offline') this._log('service unavailable; copies are buffered');
        this._setState('offline');
        this._startRetry();
    }

    _setState(state) {
        const changed = this._state !== state;
        this._state = state;
        if (changed) this._emitState();
    }

    _emitState() {
        try {
            this._onState({state: this._state, pending: this._outbox.pending, status: this._status});
        } catch (e) {
            this._log(`state callback failed: ${e.message}`);
        }
    }

    _startRetry() {
        if (this._retryId || this._closed) return;
        this._retryId = GLib.timeout_add(GLib.PRIORITY_DEFAULT, RETRY_INTERVAL_MS, () => {
            if (this._closed) {
                this._retryId = 0;
                return GLib.SOURCE_REMOVE;
            }
            if (!this._proxy) this._createProxy();
            else void this._check();
            return GLib.SOURCE_CONTINUE;
        });
    }

    _stopRetry() {
        if (!this._retryId) return;
        GLib.source_remove(this._retryId);
        this._retryId = 0;
    }

    _refreshSoon() {
        if (this._closed || this._refreshId) return;
        this._refreshId = GLib.timeout_add(GLib.PRIORITY_DEFAULT, REFRESH_DEBOUNCE_MS, () => {
            this._refreshId = 0;
            void this.refresh();
            return GLib.SOURCE_REMOVE;
        });
    }

    _call(method, parameters, timeoutMs) {
        return new Promise((resolve, reject) => {
            if (this._closed) {
                reject(new Error('service disabled'));
                return;
            }
            if (!this._proxy) {
                reject(new Error('no proxy'));
                return;
            }
            this._proxy.call(method, parameters, Gio.DBusCallFlags.NONE, timeoutMs, null, (source, res) => {
                try {
                    const reply = source.call_finish(res);
                    resolve(reply && typeof reply.deep_unpack === 'function' ? reply.deep_unpack() : []);
                } catch (e) {
                    reject(e);
                }
            });
        });
    }

    async _request(method, signature, args, parse, timeout = CALL_TIMEOUT_MS) {
        try {
            const parameters = signature ? new GLib.Variant(signature, args) : null;
            const out = await this._call(method, parameters, timeout);
            return parse ? parse(out) : out;
        } catch (e) {
            this._log(`${method} failed: ${e.message}`);
            // A rejected argument also lands here; let a probe decide whether we are really offline.
            if (this._state === 'online') void this._check();
            return null;
        }
    }
}
