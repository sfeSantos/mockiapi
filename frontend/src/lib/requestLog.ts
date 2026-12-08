import type { RequestEntry } from './types';

export const STATUS_CLASSES = ['1xx', '2xx', '3xx', '4xx', '5xx'] as const;
export type StatusClass = (typeof STATUS_CLASSES)[number];

/** What the view narrows the log by. An empty value leaves that side open. */
export interface LogFilter {
    method: string;
    status: StatusClass | '';
    /** Text the path or the query has to contain, whatever its case. */
    text: string;
}

export const SORT_KEYS = ['time', 'method', 'path', 'status', 'duration'] as const;
export type SortKey = (typeof SORT_KEYS)[number];

export interface Sorting {
    key: SortKey;
    descending: boolean;
}

/** Newest first, which is the order the server lists them in. */
export const DEFAULT_SORTING: Sorting = { key: 'time', descending: true };

export function statusClassOf(status: number): StatusClass {
    return `${Math.floor(status / 100)}xx` as StatusClass;
}

/** A status the client would treat as a failure. */
export function isFailure(status: number): boolean {
    return status >= 400;
}

/** The path with its query, as the client sent it. */
export function addressOf(entry: RequestEntry): string {
    return entry.query === '' ? entry.path : `${entry.path}?${entry.query}`;
}

export function matchingEntries(entries: RequestEntry[], filter: LogFilter): RequestEntry[] {
    const wanted = filter.text.trim().toLowerCase();

    return entries.filter(
        (entry) =>
            (filter.method === '' || entry.method === filter.method) &&
            (filter.status === '' || statusClassOf(entry.status) === filter.status) &&
            (wanted === '' || addressOf(entry).toLowerCase().includes(wanted)),
    );
}

/** The methods the entries were sent with, in alphabetical order, for the filter to offer. */
export function methodsOf(entries: RequestEntry[]): string[] {
    return [...new Set(entries.map((entry) => entry.method))].sort();
}

function compare(first: RequestEntry, second: RequestEntry, key: SortKey): number {
    switch (key) {
        case 'method':
            return first.method.localeCompare(second.method);
        case 'path':
            return addressOf(first).localeCompare(addressOf(second));
        case 'status':
            return first.status - second.status;
        case 'duration':
            return first.durationMicros - second.durationMicros;
        case 'time':
            return 0;
    }
}

/** A sorted copy. Entries that tie stay in the order they arrived, by their id. */
export function sortedEntries(entries: RequestEntry[], sorting: Sorting): RequestEntry[] {
    const direction = sorting.descending ? -1 : 1;

    return [...entries].sort(
        (first, second) => direction * (compare(first, second, sorting.key) || first.id - second.id),
    );
}

/** Choosing the column that is already sorted turns it around. A new column starts ascending. */
export function sortingAfter(current: Sorting, key: SortKey): Sorting {
    if (current.key === key) {
        return { key, descending: !current.descending };
    }

    return { key, descending: key === 'time' };
}

/** Puts the entries a poll brought in front of the ones already held, and keeps what the server keeps. */
export function withNewer(held: RequestEntry[], newer: RequestEntry[], capacity: number): RequestEntry[] {
    return [...newer, ...held].slice(0, capacity);
}

function padded(value: number, width: number): string {
    return String(value).padStart(width, '0');
}

/** The time of day an entry was answered, to the millisecond. */
export function clockTime(time: number): string {
    const moment = new Date(time);
    const clock = [moment.getHours(), moment.getMinutes(), moment.getSeconds()]
        .map((part) => padded(part, 2))
        .join(':');

    return `${clock}.${padded(moment.getMilliseconds(), 3)}`;
}

/** How long the server took, in the unit that keeps the number short. */
export function durationLabel(micros: number): string {
    if (micros < 1000) {
        return `${micros} µs`;
    }

    if (micros < 1_000_000) {
        return `${(micros / 1000).toFixed(1)} ms`;
    }

    return `${(micros / 1_000_000).toFixed(2)} s`;
}

export function sizeLabel(bytes: number): string {
    if (bytes < 1024) {
        return `${bytes} B`;
    }

    if (bytes < 1024 * 1024) {
        return `${(bytes / 1024).toFixed(1)} KB`;
    }

    return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

/** A body ready to read: JSON is indented, anything else is shown as it came. */
export function readable(text: string): string {
    try {
        return JSON.stringify(JSON.parse(text), null, 2);
    } catch {
        return text;
    }
}
