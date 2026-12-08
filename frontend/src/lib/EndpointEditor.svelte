<script lang="ts">
    import { onMount, untrack } from 'svelte';
    import { fetchContent } from './api';
    import {
        canKeepResponse,
        draftOf,
        emptyDraft,
        formatJson,
        GRAPHQL_PATH,
        GRPC_PATH,
        hasOwnPath,
        SAMPLE_SCRIPT,
        toFormData,
    } from './registration';
    import type { ResponseSource } from './registration';
    import { groupsOf } from './grouping';
    import { siblingsOf, statusOf } from './summary';
    import { ENDPOINT_KINDS, HTTP_METHODS } from './types';
    import type { Endpoint, EndpointKind } from './types';

    interface Props {
        /** The endpoint being changed, or `null` to register a new one. */
        endpoint: Endpoint | null;
        /** Every registered endpoint: the source of group suggestions and of what else answers on the path. */
        endpoints: Endpoint[];
        /** Sends the form and tells whether the server accepted it. */
        onsave: (form: FormData) => Promise<boolean>;
        ondelete: (endpoint: Endpoint) => void;
        /** Called with the reason when the draft cannot be sent as it is. */
        oninvalid: (reason: string) => void;
    }

    let { endpoint, endpoints, onsave, ondelete, oninvalid }: Props = $props();

    // The editor is created again for each endpoint, so the props are only read once.
    const editingId = untrack(() => endpoint?.id ?? null);
    const editing = editingId !== null;
    let kind = $state<EndpointKind>(untrack(() => endpoint?.type ?? 'REST'));
    let draft = $state(untrack(() => (endpoint ? draftOf(endpoint) : emptyDraft())));
    let fileInput = $state<HTMLInputElement>();
    /** The response the endpoint holds on the server, once it has been loaded. */
    let storedText = $state<string | null>(null);

    const RESPONSE_SOURCES: { source: ResponseSource; label: string }[] = [
        { source: 'file', label: 'File' },
        { source: 'text', label: 'Text' },
    ];

    onMount(showStoredResponse);

    /** A gRPC endpoint holds one response per mock, so there is no single one to show. */
    async function showStoredResponse() {
        if (!endpoint || endpoint.type === 'gRPC') {
            return;
        }

        try {
            storedText = await fetchContent(endpoint.id);
            draft.responseText = storedText;
            draft.responseSource = 'text';
        } catch {
            // The editor still works without it: a file can be chosen to replace the response.
        }
    }

    const isWebSocket = $derived(kind === 'WebSocket');
    const ownPath = $derived(hasOwnPath(kind));
    const fixedPath = $derived(kind === 'GraphQL' ? GRAPHQL_PATH : GRPC_PATH);
    const title = $derived(ownPath ? draft.path || 'New endpoint' : fixedPath);
    const fileIsOptional = $derived(canKeepResponse(kind, editing));
    const groups = $derived(groupsOf(endpoints));
    const siblings = $derived(ownPath ? siblingsOf(endpoints, draft.path, editingId) : []);
    /** The methods this endpoint will answer. A WebSocket connection always starts as a GET. */
    const answered = $derived(HTTP_METHODS.filter((method) => (isWebSocket ? method === 'GET' : draft.methods[method])));
    /** Methods answered here that another endpoint of the path already answers: saving replaces that one. */
    const replacedMethods = $derived(
        answered.filter((method) => siblings.some((sibling) => sibling.method.includes(method))),
    );
    /** What the response step calls its content. */
    const content = $derived(isWebSocket ? 'script' : 'response');

    function selectFile(event: Event & { currentTarget: HTMLInputElement }) {
        draft.file = event.currentTarget.files?.[0] ?? null;
    }

    /** The chosen file lives in the element, not in the draft. */
    function clearFile() {
        draft.file = null;

        if (fileInput) {
            fileInput.value = '';
        }
    }

    function useSampleScript() {
        draft.responseText = SAMPLE_SCRIPT;
    }

    function format() {
        try {
            draft.responseText = formatJson(draft.responseText);
        } catch (error) {
            oninvalid(error instanceof Error ? error.message : `The ${content} could not be formatted`);
        }
    }

    async function submit(event: SubmitEvent) {
        event.preventDefault();

        let form: FormData;

        try {
            form = toFormData(kind, draft, editingId, storedText);
        } catch (error) {
            oninvalid(error instanceof Error ? error.message : 'The form could not be sent');
            return;
        }

        if (await onsave(form)) {
            clearFile();
        }
    }
</script>

<section class="editor">
    <header class="editor-heading">
        <div class="identity">
            {#if endpoint}
                <span class="method-row">
                    {#each endpoint.method as method}
                        <span class="method method-{method.toLowerCase()}">{method}</span>
                    {/each}
                </span>
            {/if}
            <h1 title={title}>{title}</h1>
            <span class="tag tag-kind">{kind}</span>
            {#if endpoint?.group}
                <span class="tag">group: {endpoint.group}</span>
            {/if}
        </div>

        <div class="actions">
            {#if endpoint}
                <button class="btn-danger" type="button" onclick={() => ondelete(endpoint)}>Delete</button>
            {/if}
            <button class="btn-primary" type="submit" form="endpoint-form">
                {editing ? 'Save changes' : 'Register endpoint'}
            </button>
        </div>
    </header>

    {#if !editing}
        <div class="tabs" role="group" aria-label="Endpoint type">
            {#each ENDPOINT_KINDS as tab}
                <button
                    type="button"
                    class="tab-btn"
                    class:tab-active={kind === tab}
                    aria-pressed={kind === tab}
                    onclick={() => (kind = tab)}
                >
                    {tab}
                </button>
            {/each}
        </div>
    {/if}

    <form id="endpoint-form" onsubmit={submit}>
        <section class="step" aria-labelledby="step-route">
            <header>
                <h2 id="step-route">Route</h2>
                <p>Where the endpoint answers.</p>
            </header>

            <div class="step-fields route-fields">
                {#if ownPath}
                    <div class="form-group">
                        <label for="path">Path</label>
                        <input
                            type="text"
                            id="path"
                            class="code"
                            bind:value={draft.path}
                            readonly={editing}
                            placeholder={isWebSocket ? '/ws/prices' : '/api/example'}
                        />
                        {#if editing}
                            <small>To answer on another path, register a new endpoint.</small>
                        {:else}
                            <small>
                                Use {'{name}'} for a segment that matches any value, as in
                                {isWebSocket ? '/ws/rooms/{room}' : '/api/users/{id}'}.
                            </small>
                        {/if}
                    </div>
                {:else if kind === 'gRPC'}
                    <div class="form-group">
                        <label for="service">Service</label>
                        <input
                            type="text"
                            id="service"
                            class="code"
                            bind:value={draft.grpcService}
                            placeholder="com.example.MyService"
                        />
                    </div>
                    <div class="form-group">
                        <label for="rpc">RPC Method</label>
                        <input type="text" id="rpc" class="code" bind:value={draft.grpcRpc} placeholder="GetSomething" />
                    </div>
                {/if}

                <div class="form-group">
                    <label for="group">Group</label>
                    <input type="text" id="group" list="known-groups" bind:value={draft.group} placeholder="users" />
                    <datalist id="known-groups">
                        {#each groups as group}
                            <option value={group}></option>
                        {/each}
                    </datalist>
                    <small>Optional. A label to sort the list by.</small>
                </div>

                {#if kind === 'REST'}
                    <div class="form-group wide">
                        <span class="group-label">HTTP Methods</span>
                        <div class="checkbox-group">
                            {#each HTTP_METHODS as method}
                                <label class="check">
                                    <input type="checkbox" id={method} bind:checked={draft.methods[method]} />
                                    <span>{method}</span>
                                </label>
                            {/each}
                        </div>
                    </div>
                {:else if isWebSocket}
                    <small class="wide">
                        Clients open a WebSocket on this path. The connection starts as a GET, so it takes the place of
                        an endpoint that answers GET here.
                    </small>
                {/if}

                {#if ownPath && siblings.length > 0}
                    <div class="wide">
                        <p class="path-note">
                            Also on this path:
                            {#each siblings as sibling, index}
                                {#if index > 0}, {/if}<strong>{sibling.method.join(', ')}</strong> ({statusOf(sibling)})
                            {/each}. Each one has its own response.
                        </p>

                        {#if replacedMethods.length > 0}
                            <p class="path-note path-warning">
                                {replacedMethods.join(', ')} is already answered on this path. Saving replaces that endpoint.
                            </p>
                        {/if}
                    </div>
                {:else if kind === 'gRPC'}
                    <small class="wide">
                        Every gRPC mock answers POST {GRPC_PATH}. Fill in a service and a method to add one or replace it.
                    </small>
                {:else if kind === 'GraphQL'}
                    <small class="wide">A GraphQL endpoint always answers POST {GRAPHQL_PATH}.</small>
                {/if}
            </div>
        </section>

        <section class="step step-response" aria-labelledby="step-response">
            <header>
                {#if isWebSocket}
                    <h2 id="step-response">Script</h2>
                    <p>What every client is sent, and when, as JSON.</p>
                {:else}
                    <h2 id="step-response">Response</h2>
                    <p>What callers get back, as JSON.</p>
                {/if}

                <div class="segmented" role="group" aria-label={isWebSocket ? 'Script source' : 'Response source'}>
                    {#each RESPONSE_SOURCES as { source, label }}
                        <button
                            type="button"
                            class:active={draft.responseSource === source}
                            aria-pressed={draft.responseSource === source}
                            onclick={() => (draft.responseSource = source)}
                        >
                            {label}
                        </button>
                    {/each}
                </div>
            </header>

            <div class="form-group">
                {#if draft.responseSource === 'file'}
                    <label for="response-file">JSON file</label>
                {:else}
                    <label for="response-text">JSON text</label>
                {/if}

                <!-- Hidden, not removed: the chosen file lives in the element. -->
                <input
                    type="file"
                    id="response-file"
                    accept="application/json"
                    hidden={draft.responseSource !== 'file'}
                    bind:this={fileInput}
                    onchange={selectFile}
                />

                {#if draft.responseSource === 'text'}
                    <textarea
                        id="response-text"
                        class="code"
                        rows="9"
                        spellcheck="false"
                        bind:value={draft.responseText}
                        placeholder={isWebSocket ? SAMPLE_SCRIPT : '{ "message": "Hello, world!" }'}
                    ></textarea>
                    <div class="response-footer">
                        <small>
                            {#if storedText !== null && isWebSocket}
                                This is the script the endpoint plays now. Saving closes the connections that are open.
                            {:else if storedText !== null}
                                This is what the endpoint answers now. Change it and save.
                            {:else if fileIsOptional}
                                Leave it empty to keep the current {content}.
                            {:else if isWebSocket}
                                onConnect is sent at once, periodic one message per interval. Every field is optional.
                            {:else}
                                Type or paste the response.
                            {/if}
                        </small>
                        {#if isWebSocket && draft.responseText.trim() === ''}
                            <button class="btn-secondary" type="button" onclick={useSampleScript}>Use an example</button>
                        {/if}
                        <button class="btn-secondary" type="button" onclick={format}>Format</button>
                    </div>
                {:else if fileIsOptional}
                    <small>Leave it empty to keep the current {content}.</small>
                {/if}
            </div>
        </section>

        <section class="step" aria-labelledby="step-behaviour">
            <header>
                <h2 id="step-behaviour">Behaviour</h2>
                {#if isWebSocket}
                    <p>Optional. Make the endpoint slow to start.</p>
                {:else}
                    <p>Optional. Simulate errors, slow answers and limits.</p>
                {/if}
            </header>

            <div class="step-fields">
                {#if !isWebSocket}
                    <div class="form-group">
                        <label for="status">Status Code</label>
                        <input type="number" id="status" bind:value={draft.statusCode} placeholder="200" />
                    </div>
                {/if}

                <div class="form-group">
                    <label for="delay">Delay (ms)</label>
                    <input type="number" id="delay" bind:value={draft.delay} placeholder="0" />
                    {#if isWebSocket}
                        <small>Waited once, before the first message</small>
                    {/if}
                </div>

                {#if !isWebSocket}
                    <div class="form-group">
                        <label for="limit">Rate Limit</label>
                        <input type="text" id="limit" bind:value={draft.rateLimit} placeholder="10/1000" />
                        <small>Requests / window in ms</small>
                    </div>
                {/if}

                {#if kind !== 'gRPC'}
                    <div class="form-group wide">
                        <label class="check">
                            <input type="checkbox" id="with-dynamic-vars" bind:checked={draft.dynamicVars} />
                            {#if isWebSocket}
                                <span>
                                    Replace {'{{name}}'} placeholders in the messages with values from the path and
                                    query of the connection
                                </span>
                            {:else}
                                <span>Replace {'{{name}}'} placeholders in the response with values from the request</span>
                            {/if}
                        </label>
                    </div>
                {/if}
            </div>
        </section>

        <section class="step" aria-labelledby="step-authentication">
            <header>
                <h2 id="step-authentication">Authentication</h2>
                <p>Optional. Ask callers for credentials.</p>
            </header>

            <div class="step-fields">
                <div class="form-group">
                    <label for="auth">Type</label>
                    <select id="auth" bind:value={draft.authType}>
                        <option value="none">No Auth</option>
                        <option value="basic">Basic Auth</option>
                        <option value="token">Token Auth</option>
                    </select>
                </div>

                {#if draft.authType === 'basic'}
                    <div class="form-group">
                        <label for="username">Username</label>
                        <input type="text" id="username" bind:value={draft.username} />
                    </div>
                    <div class="form-group">
                        <label for="pwd">Password</label>
                        <input type="password" id="pwd" bind:value={draft.password} />
                    </div>
                {:else if draft.authType === 'token'}
                    <div class="form-group wide">
                        <label for="token">Token Data (JSON)</label>
                        <textarea id="token" class="code" rows="3" bind:value={draft.tokenData}></textarea>
                        {#if isWebSocket}
                            <small>
                                A client that cannot set headers, such as a browser, may send the token as
                                ?access_token= in the address.
                            </small>
                        {/if}
                    </div>
                {/if}
            </div>
        </section>
    </form>
</section>
