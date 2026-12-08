<script lang="ts">
    import { onMount } from 'svelte';
    import { clearRequests, listRequests } from './api';
    import {
        DEFAULT_SORTING,
        STATUS_CLASSES,
        addressOf,
        clockTime,
        durationLabel,
        isFailure,
        matchingEntries,
        methodsOf,
        readable,
        sizeLabel,
        sortedEntries,
        sortingAfter,
        withNewer,
    } from './requestLog';
    import type { LogFilter, SortKey, Sorting } from './requestLog';
    import type { Endpoint, LoggedBody, RequestEntry } from './types';

    interface Props {
        /** The registered endpoints, to name the one that answered each request. */
        endpoints: Endpoint[];
        /** Opens an endpoint in the editor. */
        onopen: (id: number) => void;
        onerror: (reason: string) => void;
    }

    let { endpoints, onopen, onerror }: Props = $props();

    const POLL_INTERVAL_MS = 2000;
    const COLUMNS: { key: SortKey; label: string }[] = [
        { key: 'time', label: 'Time' },
        { key: 'method', label: 'Method' },
        { key: 'path', label: 'Path' },
        { key: 'status', label: 'Status' },
        { key: 'duration', label: 'Took' },
    ];

    let entries = $state<RequestEntry[]>([]);
    /** How many requests the server keeps. `null` until the first answer, zero when the log is off. */
    let capacity = $state<number | null>(null);
    let paused = $state(false);
    let filter = $state<LogFilter>({ method: '', status: '', text: '' });
    let sorting = $state<Sorting>(DEFAULT_SORTING);
    /** The id of the entry whose detail is open, if any. */
    let openId = $state<number | null>(null);
    /** Set while a call is on its way, so a slow server is not asked twice at once. */
    let asking = false;

    const found = $derived(matchingEntries(entries, filter));
    const shown = $derived(sortedEntries(found, sorting));
    const methods = $derived(methodsOf(entries));
    const filtering = $derived(filter.method !== '' || filter.status !== '' || filter.text.trim() !== '');

    onMount(() => {
        void load();
        const timer = setInterval(poll, POLL_INTERVAL_MS);

        return () => clearInterval(timer);
    });

    /** Asks for the whole log, replacing what is held. */
    async function load() {
        await ask(async () => {
            const listing = await listRequests();
            capacity = listing.capacity;
            entries = listing.entries;
        });
    }

    /** Asks only for what arrived since the newest entry held. */
    async function poll() {
        if (paused || document.hidden || capacity === 0) {
            return;
        }

        await ask(async () => {
            const newest = entries[0]?.id ?? 0;
            const listing = await listRequests(newest);
            capacity = listing.capacity;

            // The server holds older ids than this view does: it has restarted since.
            if (listing.lastId < newest) {
                entries = (await listRequests()).entries;

                return;
            }

            if (listing.entries.length > 0) {
                entries = withNewer(entries, listing.entries, listing.capacity);
            }
        });
    }

    async function ask(action: () => Promise<void>) {
        if (asking) {
            return;
        }

        asking = true;

        try {
            await action();
        } catch (error) {
            // One notice is enough: polling stops until the user asks again.
            paused = true;
            onerror(error instanceof Error ? error.message : 'Failed to load the requests');
        } finally {
            asking = false;
        }
    }

    async function clear() {
        await ask(async () => {
            await clearRequests();
            entries = [];
            openId = null;
        });
    }

    function resume() {
        paused = false;
        void load();
    }

    function toggle(id: number) {
        openId = openId === id ? null : id;
    }

    function endpointOf(entry: RequestEntry): Endpoint | undefined {
        return endpoints.find((endpoint) => endpoint.id === entry.endpoint?.id);
    }

    function ariaSort(key: SortKey): 'ascending' | 'descending' | 'none' {
        if (sorting.key !== key) {
            return 'none';
        }

        return sorting.descending ? 'descending' : 'ascending';
    }
</script>

{#snippet body(logged: LoggedBody, label: string)}
    <div class="block">
        <div class="block-heading">
            <span class="block-label">{label}</span>
            <span class="status-meta">
                {sizeLabel(logged.size)}{logged.truncated ? ', only the beginning is shown' : ''}
            </span>
        </div>
        {#if logged.size === 0}
            <p class="hint">No body.</p>
        {:else if logged.text === null}
            <p class="hint">Not text, so it is not shown.</p>
        {:else}
            <pre>{readable(logged.text)}</pre>
        {/if}
    </div>
{/snippet}

<section class="request-log" aria-label="Requests the mocks answered">
    <div class="pane-heading">
        <span>Requests</span>
        {#if capacity !== null && capacity > 0}
            <span class="count">
                {filtering ? `${found.length} of ${entries.length}` : entries.length}, the last {capacity} are kept
            </span>
        {/if}
    </div>

    {#if capacity === 0}
        <div class="empty-state">
            <p><strong>The request log is off.</strong></p>
            <p>The server was started with <code>--request-log 0</code>. Start it without that option, or with the number of requests to keep.</p>
        </div>
    {:else if capacity !== null}
        <div class="log-toolbar">
            <input
                type="search"
                class="nav-search"
                aria-label="Search the path or the query"
                placeholder="Search path or query"
                bind:value={filter.text}
            />
            <select aria-label="Method" bind:value={filter.method}>
                <option value="">Any method</option>
                {#each methods as method}
                    <option value={method}>{method}</option>
                {/each}
            </select>
            <select aria-label="Status" bind:value={filter.status}>
                <option value="">Any status</option>
                {#each STATUS_CLASSES as statusClass}
                    <option value={statusClass}>{statusClass}</option>
                {/each}
            </select>
            <span class="log-actions">
                {#if paused}
                    <button class="btn-secondary" type="button" onclick={resume}>Resume</button>
                {:else}
                    <button class="btn-secondary" type="button" onclick={() => (paused = true)}>Pause</button>
                {/if}
                <button class="btn-secondary" type="button" disabled={entries.length === 0} onclick={clear}>Clear</button>
            </span>
        </div>

        {#if entries.length === 0}
            <div class="empty-state">
                <p><strong>No requests yet.</strong></p>
                <p>Call one of your endpoints and it shows up here, with what was sent and what was answered.</p>
            </div>
        {:else if found.length === 0}
            <p class="empty-state">No request matches the filters.</p>
        {:else}
            <div class="table-scroll">
                <table class="request-table">
                    <thead>
                        <tr>
                            {#each COLUMNS as column}
                                <th scope="col" aria-sort={ariaSort(column.key)} class="col-{column.key}">
                                    <button type="button" onclick={() => (sorting = sortingAfter(sorting, column.key))}>
                                        {column.label}
                                        {#if sorting.key === column.key}
                                            <span aria-hidden="true">{sorting.descending ? '↓' : '↑'}</span>
                                        {/if}
                                    </button>
                                </th>
                            {/each}
                            <th scope="col">Endpoint</th>
                        </tr>
                    </thead>
                    <tbody>
                        {#each shown as entry (entry.id)}
                            {@const endpoint = endpointOf(entry)}
                            <tr class="entry" class:open={openId === entry.id} onclick={() => toggle(entry.id)}>
                                <td class="col-time">
                                    <button
                                        type="button"
                                        class="row-toggle"
                                        aria-expanded={openId === entry.id}
                                        aria-label="Show what was sent and answered"
                                        onclick={(event) => {
                                            event.stopPropagation();
                                            toggle(entry.id);
                                        }}
                                    >
                                        {clockTime(entry.time)}
                                    </button>
                                </td>
                                <td><span class="method method-{entry.method.toLowerCase()}">{entry.method}</span></td>
                                <td class="col-path" title={addressOf(entry)}>{addressOf(entry)}</td>
                                <td>
                                    <span class="status-pill" class:status-pill-error={isFailure(entry.status)}>
                                        {entry.status}
                                    </span>
                                </td>
                                <td class="col-duration">{durationLabel(entry.durationMicros)}</td>
                                <td class="col-endpoint">
                                    {#if endpoint}
                                        <button
                                            type="button"
                                            class="link"
                                            title="Open this endpoint in the editor"
                                            onclick={(event) => {
                                                event.stopPropagation();
                                                onopen(endpoint.id);
                                            }}
                                        >
                                            {entry.endpoint?.type}
                                        </button>
                                    {:else if entry.endpoint}
                                        <span class="status-meta" title="The endpoint was deleted or registered again since">
                                            {entry.endpoint.type}, gone
                                        </span>
                                    {:else}
                                        <span class="status-meta">none</span>
                                    {/if}
                                </td>
                            </tr>
                            {#if openId === entry.id}
                                <tr class="detail">
                                    <td colspan={COLUMNS.length + 1}>
                                        <div class="exchange">
                                            <div class="block">
                                                <span class="block-label">Request headers</span>
                                                <dl class="headers">
                                                    {#each Object.entries(entry.request.headers) as [name, value]}
                                                        <dt>{name}</dt>
                                                        <dd>{value}</dd>
                                                    {/each}
                                                </dl>
                                                {@render body(entry.request.body, 'Request body')}
                                            </div>
                                            <div class="block">
                                                <span class="block-label">Response</span>
                                                <dl class="headers">
                                                    <dt>status</dt>
                                                    <dd>{entry.status}</dd>
                                                    <dt>content-type</dt>
                                                    <dd>{entry.response.contentType ?? 'none'}</dd>
                                                </dl>
                                                {@render body(entry.response.body, 'Response body')}
                                            </div>
                                        </div>
                                    </td>
                                </tr>
                            {/if}
                        {/each}
                    </tbody>
                </table>
            </div>
        {/if}
    {/if}
</section>
