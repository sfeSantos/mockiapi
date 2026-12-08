export const HTTP_METHODS = ['GET', 'POST', 'PUT', 'PATCH', 'DELETE'] as const;
export type HttpMethod = (typeof HTTP_METHODS)[number];

export const ENDPOINT_KINDS = ['REST', 'GraphQL', 'gRPC', 'WebSocket'] as const;
export type EndpointKind = (typeof ENDPOINT_KINDS)[number];

export type AuthType = 'none' | 'basic' | 'token';

export interface RateLimit {
    requests: number;
    window_ms: number;
}

/** Basic auth fills the username and password, a bearer token fills `tokenData`. */
export interface AuthData {
    username: string | null;
    password: string | null;
    tokenData: string | null;
}

/**
 * An endpoint as `GET /list` describes it.
 *
 * A path can hold several, one for each set of methods, so the id is what tells them apart.
 */
export interface Endpoint {
    id: number;
    path: string;
    /** The label the list sorts it under, when it was given one. */
    group: string | null;
    type: EndpointKind;
    method: string[];
    file: string;
    status_code: number | null;
    delay: number | null;
    rate_limit: RateLimit | null;
    with_dynamic_vars: boolean | null;
    /** Present only when the endpoint asks for credentials. */
    authentication?: AuthData;
}

/** What `POST /import` answers for a mocks file it registered. */
export interface ImportResult {
    registered: number;
    /** What the file held that could not become an endpoint, such as a Postman request with no example. */
    warnings: string[];
}

/** A body as the request log keeps it: its size, and its beginning when it is text. */
export interface LoggedBody {
    size: number;
    /** Whether the body was longer than what the log keeps of one. */
    truncated: boolean;
    /** `null` for a body that is not text. */
    text: string | null;
}

/** One request a mock answered, as `GET /logs` describes it. */
export interface RequestEntry {
    id: number;
    /** When the answer was ready, in milliseconds since the Unix epoch. */
    time: number;
    method: string;
    path: string;
    query: string;
    status: number;
    durationMicros: number;
    /** The endpoint that answered. `null` when the request reached none. */
    endpoint: { id: number; type: EndpointKind } | null;
    request: { headers: Record<string, string>; body: LoggedBody };
    response: { contentType: string | null; body: LoggedBody };
}

/** What `GET /logs` answers. */
export interface RequestListing {
    /** How many requests the server keeps. Zero means the log is off. */
    capacity: number;
    /** The id of the newest entry the server ever took. */
    lastId: number;
    /** Newest first. */
    entries: RequestEntry[];
}

export type NoticeKind = 'success' | 'error';

export interface Notice {
    id: number;
    kind: NoticeKind;
    message: string;
}
