// Durable spool for clipboard events that could not be delivered yet. Pure data handling: the file
// access lives in spool-file.js, so this module is unit-tested under Node.
//
// The spool stores *pending events*, never the history. It exists so that a GNOME Shell restart (or
// a crash) does not lose copies that the Rust service had not accepted yet.
//
// Format (version 1):
//   {"version":1,"savedAt":1700000000000,"records":[{"eventId":"…","text":"…","ts":0,
//     "sourceApp":null,"appIds":[],"mimeTypes":[]}]}
//
// Records are in delivery order (oldest first), like the outbox.

export const SPOOL_VERSION = 1;
export const DEFAULT_MAX_RECORDS = 500;
export const DEFAULT_MAX_CHARS = 1_000_000;

const isObject = v => v !== null && typeof v === 'object' && !Array.isArray(v);

export function textLength(record) {
    return typeof record?.text === 'string' ? record.text.length : 0;
}

/** Drops records from the front (oldest) until both limits hold. */
export function capRecords(records, {maxRecords = DEFAULT_MAX_RECORDS, maxChars = DEFAULT_MAX_CHARS} = {}) {
    const kept = [];
    let dropped = 0;
    let chars = records.reduce((sum, record) => sum + textLength(record), 0);

    let start = 0;
    while (start < records.length && (records.length - start > maxRecords || chars > maxChars)) {
        chars -= textLength(records[start]);
        start++;
        dropped++;
    }
    kept.push(...records.slice(start));
    return {records: kept, dropped};
}

export function encodeSpool(records, options = {}) {
    const {records: capped} = capRecords(Array.isArray(records) ? records : [], options);
    return JSON.stringify({
        version: SPOOL_VERSION,
        savedAt: Date.now(),
        records: capped,
    });
}

function normalizeRecord(item) {
    if (!isObject(item)) return null;
    const {eventId, text, ts, sourceApp} = item;
    if (typeof eventId !== 'string' || eventId === '') return null;
    if (typeof text !== 'string' || text === '') return null;
    if (typeof ts !== 'number' || !Number.isFinite(ts)) return null;
    const strings = value => (Array.isArray(value) ? value.filter(v => typeof v === 'string') : []);
    return {
        eventId,
        text,
        ts,
        sourceApp: typeof sourceApp === 'string' ? sourceApp : null,
        appIds: strings(item.appIds),
        mimeTypes: strings(item.mimeTypes),
    };
}

/**
 * Parses a spool file defensively.
 * @returns {{records: Array, dropped: number, error: string|null}}
 *   `error` is set when the document as a whole is unusable; then `records` is empty.
 */
export function decodeSpool(raw, options = {}) {
    if (typeof raw !== 'string' || raw.trim() === '') {
        return {records: [], dropped: 0, error: raw === '' ? 'empty' : 'invalid'};
    }
    let doc;
    try {
        doc = JSON.parse(raw);
    } catch {
        return {records: [], dropped: 0, error: 'not-json'};
    }
    if (!isObject(doc) || doc.version !== SPOOL_VERSION || !Array.isArray(doc.records))
        return {records: [], dropped: 0, error: 'unsupported-format'};

    const seen = new Set();
    const valid = [];
    let dropped = 0;
    for (const item of doc.records) {
        const record = normalizeRecord(item);
        if (!record || seen.has(record.eventId)) {
            dropped++;
            continue;
        }
        seen.add(record.eventId);
        valid.push(record);
    }

    const capped = capRecords(valid, options);
    return {records: capped.records, dropped: dropped + capped.dropped, error: null};
}
