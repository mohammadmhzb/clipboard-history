import Gio from 'gi://Gio';
import GLib from 'gi://GLib';

const WRITE_FLAGS = Gio.FileCreateFlags.PRIVATE | Gio.FileCreateFlags.REPLACE_DESTINATION; // 0600, atomic replace

const ENTRY_KEYS = ['id', 'text', 'ts', 'pinned'];

const isRecord = v => v !== null && typeof v === 'object' && !Array.isArray(v);
const onlyKeys = (o, keys) => Object.keys(o).every(k => keys.includes(k));

/**
 * Can this document be rewritten without losing anything?
 * 'ok'      - yes.
 * 'partial' - the layout is right, but some records would be dropped or altered by a rewrite.
 * 'invalid' - not a history document this version understands.
 */
export function inspect(data) {
    if (!isRecord(data) || data.version !== 1 || !Array.isArray(data.entries) ||
        !onlyKeys(data, ['version', 'entries']))
        return 'invalid';
    const texts = new Set();
    for (const e of data.entries) {
        if (!isRecord(e) || !onlyKeys(e, ENTRY_KEYS) ||
            typeof e.text !== 'string' || e.text.trim() === '' || texts.has(e.text) ||
            !Number.isFinite(e.ts) ||
            (e.id !== undefined && typeof e.id !== 'string') ||
            (e.pinned !== undefined && typeof e.pinned !== 'boolean'))
            return 'partial';
        texts.add(e.text);
    }
    return 'ok';
}

// Never log clipboard contents or parser snippets here, only fixed messages.
//
// Rule: the history file is only ever replaced if it did not exist, or if it was read and
// understood completely. A failed or partial read is never treated as an empty history.
export class HistoryStorage {
    constructor(dir, {saveDelayMs = 500} = {}) {
        this._dir = dir;
        this._path = GLib.build_filenamev([dir, 'history.json']);
        this._file = Gio.File.new_for_path(this._path);
        this._delay = saveDelayMs;
        this._timer = 0;
        this._writing = false;
        this._dirty = false;
        this._getData = null;
        this._state = 'unloaded';   // 'unloaded' | 'writable' | 'blocked'
    }

    /**
     * Async read. callback(data | null, problem | null).
     * With a problem ({reason: 'unreadable' | 'invalid' | 'partial', backupPath}) the file is left
     * as it is and nothing is saved until a later start reads it successfully. `data` is then
     * non-null only for 'partial', so that the readable entries can still be used.
     */
    load(callback) {
        GLib.mkdir_with_parents(this._dir, 0o700);
        this._file.load_contents_async(null, (file, res) => {
            let bytes;
            try {
                [, bytes] = file.load_contents_finish(res);
            } catch (e) {
                if (e.matches(Gio.IOErrorEnum, Gio.IOErrorEnum.NOT_FOUND)) {
                    this._state = 'writable';
                    callback(null, null);
                } else {
                    this._block('unreadable', null, null, callback);
                }
                return;
            }
            let data;
            try {
                // fatal: replacing bad bytes and saving would destroy the originals.
                data = JSON.parse(new TextDecoder('utf-8', {fatal: true}).decode(bytes));
            } catch {
                this._block('invalid', bytes, null, callback);
                return;
            }
            const verdict = inspect(data);
            if (verdict !== 'ok') {
                this._block(verdict, bytes, verdict === 'partial' ? data : null, callback);
                return;
            }
            this._state = 'writable';
            callback(data, null);
        });
    }

    _block(reason, bytes, data, callback) {
        this._state = 'blocked';
        const backupPath = bytes?.length ? this._backup(bytes) : null;   // nothing to keep if empty
        console.error(`clipboard-history: history file is ${reason}; it will not be changed` +
            (backupPath ? ` (backup: ${backupPath})` : ''));
        callback(data, {reason, backupPath});
    }

    /** Copies the content under a name derived from it, so no backup is ever overwritten. */
    _backup(bytes) {
        const sum = GLib.compute_checksum_for_data(GLib.ChecksumType.SHA256, bytes).slice(0, 16);
        const path = `${this._path}.backup-${sum}`;
        if (GLib.file_test(path, GLib.FileTest.EXISTS)) return path;
        try {
            Gio.File.new_for_path(path).replace_contents(bytes, null, false, WRITE_FLAGS, null);
            return path;
        } catch {
            console.error('clipboard-history: could not write a backup of the history file');
            return null;
        }
    }

    _mayWrite() {
        // Before the load has finished, only a file that does not exist yet is safe to write.
        return this._state === 'writable' ||
            (this._state === 'unloaded' && !this._file.query_exists(null));
    }

    /** Debounced, non-blocking save. getData is called when the write actually happens. */
    scheduleSave(getData) {
        this._getData = getData;
        if (this._timer) return;
        this._timer = GLib.timeout_add(GLib.PRIORITY_DEFAULT, this._delay, () => {
            this._timer = 0;
            this._write();
            return GLib.SOURCE_REMOVE;
        });
    }

    _encode() {
        return new TextEncoder().encode(JSON.stringify(this._getData()));
    }

    _write() {
        if (!this._getData || !this._mayWrite()) return;
        if (this._writing) {
            this._dirty = true;
            return;
        }
        this._writing = true;
        GLib.mkdir_with_parents(this._dir, 0o700);
        this._file.replace_contents_bytes_async(new GLib.Bytes(this._encode()), null, false,
            WRITE_FLAGS, null, (file, res) => {
                try {
                    file.replace_contents_finish(res);
                } catch {
                    console.error('clipboard-history: could not write history file');
                }
                this._writing = false;
                if (this._dirty) {
                    this._dirty = false;
                    this._write();
                }
            });
    }

    /** Blocking write; only used on disable()/shutdown so nothing is lost. */
    flushSync() {
        if (this._timer) {
            GLib.source_remove(this._timer);
            this._timer = 0;
        }
        if (!this._getData || !this._mayWrite()) return;
        try {
            GLib.mkdir_with_parents(this._dir, 0o700);
            this._file.replace_contents(this._encode(), null, false, WRITE_FLAGS, null);
        } catch {
            console.error('clipboard-history: could not write history file');
        }
    }

    destroy() {
        this.flushSync();
        this._getData = null;
    }
}
