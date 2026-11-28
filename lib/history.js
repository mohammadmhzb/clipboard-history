// Pure logic (no GNOME imports) so it can be unit-tested with plain `gjs -m`.
// Entries are kept newest-first: { id, text, ts (ms epoch), pinned }.

const DAY_MS = 86400000;

export class ClipboardHistory {
    constructor({maxEntries = 200, retentionDays = 0, maxChars = 100000, now = () => Date.now()} = {}) {
        this.maxEntries = maxEntries;
        this.retentionDays = retentionDays;
        this.maxChars = maxChars;
        this._now = now;
        this._seq = 0;
        this.entries = [];
    }

    _newId() {
        return `${this._now().toString(36)}-${(this._seq++).toString(36)}`;
    }

    /** Returns the entry if the history changed, null if input was rejected or a consecutive duplicate. */
    add(text) {
        if (typeof text !== 'string' || text.trim() === '' || text.length > this.maxChars)
            return null;
        if (this.entries.length > 0 && this.entries[0].text === text)
            return null; // consecutive duplicate

        let entry;
        const idx = this.entries.findIndex(e => e.text === text);
        if (idx >= 0) {
            // Re-copy of an older entry: bump it to the top, keep its pinned state.
            [entry] = this.entries.splice(idx, 1);
            entry.ts = this._now();
        } else {
            entry = {id: this._newId(), text, ts: this._now(), pinned: false};
        }
        this.entries.unshift(entry);
        this.prune();
        return entry;
    }

    /** Applies retention + size limits. Pinned entries are never removed. */
    prune() {
        const cutoff = this.retentionDays > 0 ? this._now() - this.retentionDays * DAY_MS : -Infinity;
        const before = this.entries.length;
        let kept = 0;
        this.entries = this.entries.filter(e => {
            if (e.pinned) return true;
            if (e.ts < cutoff) return false;
            return ++kept <= this.maxEntries;
        });
        return this.entries.length !== before;
    }

    remove(id) {
        const i = this.entries.findIndex(e => e.id === id);
        if (i < 0) return false;
        this.entries.splice(i, 1);
        return true;
    }

    togglePin(id) {
        const e = this.entries.find(x => x.id === id);
        if (!e) return null;
        e.pinned = !e.pinned;
        return e.pinned;
    }

    clear({keepPinned = true} = {}) {
        this.entries = keepPinned ? this.entries.filter(e => e.pinned) : [];
    }

    serialize() {
        return {version: 1, entries: this.entries};
    }

    /** Loads untrusted data from disk. Invalid records are dropped. Returns number loaded. */
    load(data) {
        if (!data || typeof data !== 'object' || !Array.isArray(data.entries))
            return 0;
        const seen = new Set();
        const good = [];
        for (const e of data.entries) {
            if (!e || typeof e.text !== 'string' || e.text.trim() === '' || seen.has(e.text))
                continue;
            if (!Number.isFinite(e.ts)) continue;
            seen.add(e.text);
            good.push({
                id: typeof e.id === 'string' && e.id ? e.id : this._newId(),
                text: e.text,
                ts: e.ts,
                pinned: e.pinned === true,
            });
        }
        good.sort((a, b) => b.ts - a.ts);
        this.entries = good;
        this.prune();
        return this.entries.length;
    }
}
