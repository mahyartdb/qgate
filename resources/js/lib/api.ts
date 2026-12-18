// Shared JSON fetch helper for `/api/*` and `/settings/password` endpoints.
// Every Console write must carry `application/json` (enforced by the Guard)
// and echo the `XSRF-TOKEN` cookie in `X-XSRF-TOKEN`.

function xsrfToken(): string {
    const match = document.cookie.match(/(?:^|;\s*)XSRF-TOKEN=([^;]*)/);
    return match ? decodeURIComponent(match[1]) : '';
}

export async function apiFetch(path: string, method = 'POST', body?: Record<string, unknown>): Promise<Response> {
    const options: RequestInit = { method, credentials: 'same-origin' };
    if (method !== 'GET' && method !== 'HEAD') {
        options.headers = {
            'Content-Type': 'application/json',
            'X-XSRF-TOKEN': xsrfToken(),
        };
        options.body = JSON.stringify(body ?? {});
    }
    return fetch(path, options);
}

export async function readError(answer: Response): Promise<string> {
    try {
        const data: unknown = await answer.json();
        if (typeof data === 'string' && data.trim() !== '') {
            return data;
        }
        if (data && typeof data === 'object') {
            const obj = data as Record<string, unknown>;
            if (typeof obj.error === 'string' && obj.error.trim() !== '') {
                return obj.error;
            }
            if (obj.error && typeof obj.error === 'object') {
                const nested = obj.error as Record<string, unknown>;
                if (typeof nested.message === 'string' && nested.message.trim() !== '') {
                    return nested.message;
                }
            }
            if (typeof obj.message === 'string' && obj.message.trim() !== '') {
                return obj.message;
            }
            if (obj.errors && typeof obj.errors === 'object') {
                const parts: string[] = [];
                for (const [field, value] of Object.entries(obj.errors as Record<string, unknown>)) {
                    const text = Array.isArray(value) ? value.join(', ') : String(value);
                    parts.push(`${field}: ${text}`);
                }
                if (parts.length > 0) {
                    return parts.join('; ');
                }
            }
        }
    } catch {
        // Fall through to status text when body is not JSON.
    }
    return answer.statusText
        ? `Request failed (${answer.status} ${answer.statusText})`
        : `Request failed (${answer.status})`;
}
