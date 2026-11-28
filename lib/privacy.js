// Decides whether a clipboard change may be recorded. Pure; settings are read through `read(key)`.

// Password managers (KeePassXC, Bitwarden, 1Password, ...) are *supposed* to set this MIME type on secrets.
// Apps that do not set it cannot be detected; this is a hint, not a guarantee.
export const SENSITIVE_MIME_HINTS = ['x-kde-passwordManagerHint'];

const norm = s => String(s).toLowerCase().replace(/\.desktop$/, '');

export class PrivacyManager {
    constructor(read) {
        this._read = read;
    }

    /** @returns {{capture: boolean, reason: string}} */
    evaluate({mimeTypes = [], appIds = []} = {}) {
        if (!this._read('monitoring-enabled')) return {capture: false, reason: 'paused'};
        if (this._read('private-mode')) return {capture: false, reason: 'private'};
        if (this._read('detect-password-hints') &&
            mimeTypes.some(m => SENSITIVE_MIME_HINTS.includes(m)))
            return {capture: false, reason: 'sensitive-hint'};
        const excluded = (this._read('excluded-apps') ?? []).map(norm).filter(Boolean);
        if (excluded.length && appIds.some(a => a && excluded.includes(norm(a))))
            return {capture: false, reason: 'excluded-app'};
        return {capture: true, reason: ''};
    }
}
