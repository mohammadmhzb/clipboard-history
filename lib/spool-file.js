// File access for the durable spool (see spool.js for the format and the validation).
//
// Location: $XDG_CACHE_HOME/clipboard-history-manager@local/outbox.v1.json, mode 0600 inside a 0700
// directory. It contains clipboard text, so it is treated like the database: private, short-lived,
// and deleted as soon as the queue is empty.

import Gio from 'gi://Gio';
import GLib from 'gi://GLib';

const FILE_NAME = 'outbox.v1.json';
const WRITE_DELAY_MS = 400;
const WRITE_FLAGS = Gio.FileCreateFlags.PRIVATE | Gio.FileCreateFlags.REPLACE_DESTINATION;
const ENCODER = new TextEncoder();

export class SpoolFile {
    constructor({dir = null, delayMs = WRITE_DELAY_MS, logger = console} = {}) {
        this._dir = dir ?? GLib.build_filenamev([
            GLib.get_user_cache_dir(), 'clipboard-history-manager@local',
        ]);
        this._path = GLib.build_filenamev([this._dir, FILE_NAME]);
        this._file = Gio.File.new_for_path(this._path);
        this._delay = delayMs;
        this._timer = 0;
        this._want = null;        // {text} | {remove:true}
        this._writing = false;
        this._again = false;
        this._log = message => logger.log(`clipboard-history: ${message}`);
    }

    get path() {
        return this._path;
    }

    /** Async read. callback(text|null, problem|null); a missing file is not a problem. */
    loadAsync(callback) {
        this._file.load_contents_async(null, (file, res) => {
            let bytes;
            try {
                [, bytes] = file.load_contents_finish(res);
            } catch (e) {
                if (e?.matches?.(Gio.IOErrorEnum, Gio.IOErrorEnum.NOT_FOUND)) {
                    callback(null, null);
                    return;
                }
                callback(null, e?.message ?? String(e));
                return;
            }
            try {
                callback(new TextDecoder('utf-8', {fatal: true}).decode(bytes), null);
            } catch {
                callback(null, 'the spool file is not valid UTF-8');
            }
        });
    }

    /**
     * Stores the pending queue (debounced) or removes the file. `source` may be a string or a
     * function returning one: a function is evaluated only when the debounce fires, so a burst of
     * copies is serialised once instead of on every keystroke.
     */
    save(source) {
        this._want = {source};
        this._schedule();
    }

    clear() {
        this._want = {remove: true};
        this._schedule();
    }

    /** Blocking write used on disable(), where the process may be going away immediately. */
    saveSync(text) {
        this._cancel();
        try {
            this._ensureDir();
            this._file.replace_contents(ENCODER.encode(text), null, false, WRITE_FLAGS, null);
            return true;
        } catch (e) {
            this._log(`could not write the pending-copy spool: ${e.message}`);
            return false;
        }
    }

    clearSync() {
        this._cancel();
        this._deleteNow();
    }

    /** Moves an unreadable spool aside instead of deleting clipboard text silently. */
    quarantineSync() {
        this._cancel();
        const target = Gio.File.new_for_path(`${this._path}.corrupt-${Date.now()}`);
        try {
            this._file.move(target, Gio.FileCopyFlags.NONE, null, null);
            return target.get_path();
        } catch (e) {
            this._log(`could not set aside the unreadable spool file: ${e.message}`);
            return null;
        }
    }

    destroy() {
        this._cancel();
        this._want = null;
    }

    _schedule() {
        if (this._timer) return;
        this._timer = GLib.timeout_add(GLib.PRIORITY_DEFAULT, this._delay, () => {
            this._timer = 0;
            this._flush();
            return GLib.SOURCE_REMOVE;
        });
    }

    _cancel() {
        if (!this._timer) return;
        GLib.source_remove(this._timer);
        this._timer = 0;
    }

    _flush() {
        if (!this._want) return;
        if (this._writing) {
            this._again = true;
            return;
        }
        const want = this._want;
        this._want = null;

        if (want.remove) {
            this._deleteNow();
            return;
        }

        let text;
        try {
            text = typeof want.source === 'function' ? want.source() : want.source;
        } catch (e) {
            this._log(`could not serialise the pending copies: ${e.message}`);
            return;
        }
        if (typeof text !== 'string') {
            this._log('could not serialise the pending copies; keeping the previous spool file');
            return;
        }

        this._writing = true;
        try {
            this._ensureDir();
        } catch (e) {
            this._writing = false;
            this._log(`could not create the spool directory: ${e.message}`);
            return;
        }
        this._file.replace_contents_bytes_async(
            new GLib.Bytes(ENCODER.encode(text)), null, false, WRITE_FLAGS, null,
            (file, res) => {
                try {
                    file.replace_contents_finish(res);
                } catch (e) {
                    this._log(`could not write the pending-copy spool: ${e.message}`);
                }
                this._writing = false;
                if (this._again || this._want) {
                    this._again = false;
                    this._flush();
                }
            });
    }

    _deleteNow() {
        try {
            this._file.delete(null);
        } catch {
            // Missing already: nothing to do.
        }
    }

    _ensureDir() {
        GLib.mkdir_with_parents(this._dir, 0o700);
    }
}
