<script lang="ts">
    import { onDestroy, untrack } from 'svelte';
    import {
        canConnectFromBrowser,
        closeReason,
        LOG_LIMIT,
        socketUrl,
        websocatFor,
        withAccessToken,
    } from './connection';
    import type { ConnectionState, LogEntry } from './connection';
    import type { Endpoint } from './types';

    interface Props {
        endpoint: Endpoint;
    }

    let { endpoint }: Props = $props();

    // The panel is created again for each endpoint, so the props are only read once.
    let url = $state(untrack(() => socketUrl(endpoint, window.location.origin)));
    let connection = $state<ConnectionState>('idle');
    let log = $state<LogEntry[]>([]);
    let received = $state(0);

    let socket: WebSocket | null = null;
    let startedAt = 0;
    let nextId = 0;

    const connectable = $derived(canConnectFromBrowser(endpoint));
    const command = $derived(websocatFor(url, endpoint));
    const hasPlaceholder = $derived(url.includes('{'));

    onDestroy(disconnect);

    function record(kind: LogEntry['kind'], text: string) {
        log.push({ id: nextId++, at: Math.round(performance.now() - startedAt), kind, text });

        if (log.length > LOG_LIMIT) {
            log.shift();
        }
    }

    function connect(event: SubmitEvent) {
        event.preventDefault();

        log = [];
        received = 0;
        startedAt = performance.now();

        let opened: WebSocket;

        try {
            opened = new WebSocket(withAccessToken(url, endpoint));
        } catch {
            record('event', 'this is not an address a WebSocket can open');
            return;
        }

        socket = opened;
        connection = 'connecting';

        opened.onopen = () => {
            connection = 'open';
            record('event', 'connected');
        };
        opened.onmessage = (message: MessageEvent) => {
            received += 1;
            record('message', typeof message.data === 'string' ? message.data : '(binary frame)');
        };
        opened.onclose = (closed: CloseEvent) => {
            // A connection that never opened was refused: the browser hides the status the server gave.
            record('event', connection === 'connecting' ? 'the server refused the connection' : closeReason(closed));
            connection = 'idle';
            socket = null;
        };
    }

    function disconnect() {
        socket?.close(1000);
    }
</script>

<div class="trial-request">
    {#if connectable}
        <form onsubmit={connect}>
            <div class="request-line">
                <input
                    type="text"
                    class="code"
                    aria-label="WebSocket address"
                    bind:value={url}
                    readonly={connection !== 'idle'}
                />
            </div>

            {#if hasPlaceholder}
                <p class="hint">Replace each {'{name}'} in the address with a value before connecting.</p>
            {/if}

            {#if endpoint.authentication}
                <p class="hint">The registered token is sent as ?access_token=, since a browser cannot set a header here.</p>
            {/if}

            <div class="connection-actions">
                {#if connection === 'idle'}
                    <button class="btn-primary" type="submit">Connect</button>
                {:else}
                    <button class="btn-secondary" type="button" onclick={disconnect}>Disconnect</button>
                {/if}
            </div>
        </form>
    {:else}
        <p class="hint">
            This endpoint asks for a username and a password, which a browser cannot send when it opens a WebSocket.
            Connect from a terminal with the command below.
        </p>
    {/if}

    <div class="block">
        <span class="block-label">websocat</span>
        <pre class="curl">{command}</pre>
    </div>
</div>

<div class="block trial-response">
    <div class="block-heading">
        <span class="block-label">Messages</span>
        {#if connection !== 'idle'}
            <span class="status-pill">{connection === 'open' ? 'Connected' : 'Connecting'}</span>
        {/if}
        {#if received > 0}
            <span class="status-meta">{received} received</span>
        {/if}
    </div>

    {#if log.length > 0}
        <ol class="message-log" aria-live="polite">
            {#each log as entry (entry.id)}
                <li class:log-event={entry.kind === 'event'}>
                    <span class="log-time">+{entry.at} ms</span>
                    <span class="log-text">{entry.text}</span>
                </li>
            {/each}
        </ol>
    {:else if connectable}
        <p class="hint">Connect to see the messages the endpoint sends, as they arrive.</p>
    {:else}
        <p class="hint">The messages show up in the terminal that runs the command.</p>
    {/if}
</div>
