// Pure protocol helpers shared by the D-Bus client and the tests. No GNOME imports: this file
// runs under Node (see tests/node) as well as inside GNOME Shell.

export const SERVICE_NAME = 'org.clipboardhistory.Service';
export const SERVICE_PATH = '/org/clipboardhistory/Service';
export const SERVICE_IFACE = 'org.clipboardhistory.Service';

/** Raises an id above every other so a restart cannot reuse it. */
export function nextEventId(prefix, seq) {
    return `${prefix}-${seq.toString(36)}`;
}

export function newInstancePrefix(random, now) {
    const noise = Math.floor(random() * 0x100000000).toString(36);
    return `${now().toString(36)}${noise}`;
}

const isObject = v => v !== null && typeof v === 'object' && !Array.isArray(v);

/** Normalises what the daemon sent. Unknown or broken records are dropped, never rendered. */
export function parseEntries(json) {
    let data;
    try {
        data = typeof json === 'string' ? JSON.parse(json) : json;
    } catch {
        return [];
    }
    if (!Array.isArray(data)) return [];
    const out = [];
    for (const item of data) {
        if (!isObject(item)) continue;
        const {id, text, ts, pinned, sourceApp} = item;
        if (typeof id !== 'string' || id === '') continue;
        if (typeof text !== 'string' || text === '') continue;
        if (typeof ts !== 'number' || !Number.isFinite(ts)) continue;
        out.push({id, text, ts, pinned: pinned === true, sourceApp: typeof sourceApp === 'string' ? sourceApp : null});
    }
    return out;
}

/** One entry as returned by GetEntry(id): an object, or null when it no longer exists. */
export function parseEntry(json) {
    let data;
    try {
        data = typeof json === 'string' ? JSON.parse(json) : json;
    } catch {
        return null;
    }
    if (!isObject(data)) return null;
    const {id, text, ts, pinned, sourceApp} = data;
    if (typeof id !== 'string' || id === '') return null;
    if (typeof text !== 'string' || text === '') return null;
    if (typeof ts !== 'number' || !Number.isFinite(ts)) return null;
    return {id, text, ts, pinned: pinned === true, sourceApp: typeof sourceApp === 'string' ? sourceApp : null};
}

export function parseAddResult(json) {
    let data;
    try {
        data = typeof json === 'string' ? JSON.parse(json) : json;
    } catch {
        return null;
    }
    if (!isObject(data) || typeof data.accepted !== 'boolean') return null;
    return {
        accepted: data.accepted,
        reason: typeof data.reason === 'string' ? data.reason : '',
        entryId: typeof data.entryId === 'string' ? data.entryId : null,
        pruned: typeof data.pruned === 'number' ? data.pruned : 0,
    };
}

export function parseSettings(json) {
    let data;
    try {
        data = typeof json === 'string' ? JSON.parse(json) : json;
    } catch {
        return null;
    }
    if (!isObject(data)) return null;
    const limits = isObject(data.limits) ? data.limits : {};
    const number = (value, fallback) => (typeof value === 'number' && Number.isFinite(value) ? value : fallback);
    const list = Array.isArray(data.excludedApps) ? data.excludedApps.filter(a => typeof a === 'string') : [];
    return {
        limits: {
            maxEntries: number(limits.maxEntries, 200),
            retentionDays: number(limits.retentionDays, 0),
            maxChars: number(limits.maxChars, 100000),
        },
        monitoringEnabled: data.monitoringEnabled !== false,
        privateMode: data.privateMode === true,
        detectPasswordHints: data.detectPasswordHints !== false,
        excludedApps: list,
    };
}

/** Builds the daemon payload from GSettings. `read(key)` returns the unpacked value. */
export function settingsFromGs(read) {
    const integers = key => {
        const value = read(key);
        return typeof value === 'number' && Number.isFinite(value) ? Math.trunc(value) : 0;
    };
    const excluded = read('excluded-apps');
    return {
        limits: {
            maxEntries: integers('max-entries'),
            retentionDays: integers('retention-days'),
            maxChars: integers('max-entry-chars'),
        },
        monitoringEnabled: read('monitoring-enabled') !== false,
        privateMode: read('private-mode') === true,
        detectPasswordHints: read('detect-password-hints') !== false,
        excludedApps: Array.isArray(excluded) ? excluded.filter(a => typeof a === 'string') : [],
    };
}

/**
 * One line for the popup footer. An empty string means "everything is fine, show nothing".
 * `state` is 'starting' | 'online' | 'offline'.
 */
export function describeStatus({state, pending = 0, status = null} = {}) {
    const queued = pending === 1 ? '1 copy queued' : `${pending} copies queued`;
    if (state === 'starting') return 'Starting clipboard service…';
    if (state === 'offline')
        return pending > 0 ? `Service unavailable — ${queued}` : 'Service unavailable — new copies are not being saved';
    if (pending > 0) return `Reconnecting — ${queued}`;
    if (status && status.healthy === false) return 'Storage problem — see the log for details';
    return '';
}

export function parseStatus(json) {
    let data;
    try {
        data = typeof json === 'string' ? JSON.parse(json) : json;
    } catch {
        return null;
    }
    if (!isObject(data)) return null;
    return {
        protocol: typeof data.protocol === 'number' ? data.protocol : 0,
        version: typeof data.version === 'string' ? data.version : '',
        entries: typeof data.entries === 'number' ? data.entries : 0,
        pinned: typeof data.pinned === 'number' ? data.pinned : 0,
        dbPath: typeof data.dbPath === 'string' ? data.dbPath : '',
        healthy: data.healthy !== false,
        migrated: data.migrated === true,
        note: typeof data.note === 'string' ? data.note : null,
    };
}
