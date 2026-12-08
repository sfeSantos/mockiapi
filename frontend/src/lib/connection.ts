import { authorizationFor, shellQuote } from './trial';
import type { Endpoint } from './types';

/** What a WebSocket endpoint sent, or something that happened to the connection. */
export interface LogEntry {
    id: number;
    /** Milliseconds since the connection was asked for. */
    at: number;
    kind: 'message' | 'event';
    text: string;
}

export type ConnectionState = 'idle' | 'connecting' | 'open';

/** How many entries the log keeps. A script on a loop would otherwise fill the page. */
export const LOG_LIMIT = 200;

/**
 * Whether this page can open the connection itself.
 *
 * A browser sets no headers on a WebSocket. A bearer token can go in the query, where the
 * server also reads it, but basic credentials only travel in a header.
 */
export function canConnectFromBrowser(endpoint: Endpoint): boolean {
    return endpoint.authentication === undefined || Boolean(endpoint.authentication.tokenData);
}

/** The address of the endpoint, on the server this page came from. */
export function socketUrl(endpoint: Endpoint, origin: string): string {
    return origin.replace(/^http/, 'ws') + endpoint.path;
}

/** The address with the token of the endpoint in its query, for a client that sets no headers. */
export function withAccessToken(url: string, endpoint: Endpoint): string {
    const token = endpoint.authentication?.tokenData;

    if (!token) {
        return url;
    }

    const separator = url.includes('?') ? '&' : '?';

    return `${url}${separator}access_token=${encodeURIComponent(token)}`;
}

/** The `websocat` command that opens the same connection from a terminal, credentials in a header. */
export function websocatFor(url: string, endpoint: Endpoint): string {
    const authorization = authorizationFor(endpoint.authentication);
    const parts = ['websocat'];

    if (authorization !== null) {
        parts.push(`-H=${shellQuote(`Authorization: ${authorization}`)}`);
    }

    parts.push(shellQuote(url));

    return parts.join(' ');
}

/** Why a connection ended, in words. */
export function closeReason(event: CloseEvent): string {
    const reason = event.reason ? `: ${event.reason}` : '';

    return `closed with code ${event.code}${reason}`;
}
