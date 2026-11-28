// Pure helpers: filtering, highlighting and debounce control. No GNOME imports.

const _lowerCache = new WeakMap();

function lowered(entry) {
    let v = _lowerCache.get(entry);
    if (v === undefined || v.src !== entry.text) {
        v = {src: entry.text, low: entry.text.toLocaleLowerCase()};
        _lowerCache.set(entry, v);
    }
    return v.low;
}

export function normalizeQuery(q) {
    return (q ?? '').toLocaleLowerCase();
}

/** Case-insensitive substring search over (multiline) text. Keeps input order. */
export function filterEntries(entries, query) {
    const q = normalizeQuery(query).trim();
    if (!q) return entries.slice();
    return entries.filter(e => lowered(e).includes(q));
}

export function escapeMarkup(s) {
    return s.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;')
        .replace(/"/g, '&quot;').replace(/'/g, '&#39;');
}

function highlight(slice, q) {
    if (!q) return escapeMarkup(slice);
    const low = slice.toLocaleLowerCase();
    // Some characters change length when lowercased; skip highlighting rather than mis-highlight.
    if (low.length !== slice.length) return escapeMarkup(slice);
    let out = '';
    let i = 0;
    for (;;) {
        const j = low.indexOf(q, i);
        if (j < 0) break;
        out += escapeMarkup(slice.slice(i, j)) +
            `<span background="#3584e4" foreground="#ffffff">${escapeMarkup(slice.slice(j, j + q.length))}</span>`;
        i = j + q.length;
    }
    return out + escapeMarkup(slice.slice(i));
}

/** Pango markup for a short preview: at most maxLines lines / maxChars chars, window centred on first match. */
export function previewMarkup(text, query, {maxLines = 4, maxChars = 240} = {}) {
    const q = normalizeQuery(query).trim();
    let start = 0;
    if (q) {
        const low = text.toLocaleLowerCase();
        const idx = low.length === text.length ? low.indexOf(q) : -1;
        if (idx > maxChars - q.length) start = Math.max(0, idx - 40);
    }
    let slice = text.slice(start, start + maxChars);
    let truncated = start > 0 || start + maxChars < text.length;
    const lines = slice.split('\n');
    if (lines.length > maxLines) {
        slice = lines.slice(0, maxLines).join('\n');
        truncated = true;
    }
    return (start > 0 ? '… ' : '') + highlight(slice, q) + (truncated ? ' …' : '');
}

/** Debounces query changes. Timer functions are injected so this can be tested without a main loop. */
export class SearchController {
    constructor({getEntries, onResults, schedule, cancel, delayMs = 80}) {
        this._getEntries = getEntries;
        this._onResults = onResults;
        this._schedule = schedule;
        this._cancel = cancel;
        this._delay = delayMs;
        this._id = 0;
        this.query = '';
    }

    setQuery(q) {
        this.query = q;
        this._cancelPending();
        this._id = this._schedule(() => {
            this._id = 0;
            this.run();
        }, this._delay);
    }

    run() {
        this._cancelPending();
        this._onResults(filterEntries(this._getEntries(), this.query), this.query);
    }

    clear() {
        this.query = '';
        this.run();
    }

    destroy() {
        this._cancelPending();
    }

    _cancelPending() {
        if (this._id) this._cancel(this._id);
        this._id = 0;
    }
}
