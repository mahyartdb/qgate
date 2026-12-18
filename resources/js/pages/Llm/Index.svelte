<script lang="ts">
    import { router } from '@inertiajs/svelte';
    import { Schema } from 'effect';
    import { apiFetch, readError } from '@/lib/api';
    import { LlmProps } from '@/lib/schema';
    import Menu from '@/lib/Menu.svelte';

    let { props }: { props: unknown } = $props();

    const page = $derived(Schema.decodeUnknownSync(LlmProps)(props));
    const endpoints = $derived(page.endpoints ?? []);
    const keys = $derived(page.keys ?? []);

    let plaintextKey = $state('');
    let errorMessage = $state('');
    let statusMessage = $state('');

    // Endpoint create form state
    let epName = $state('');
    let epBaseUrl = $state('');
    let epShape = $state('openai');
    let epCredential = $state('');
    let savingEndpoint = $state(false);

    // LLM Key create form state
    let keyName = $state('');
    let keyAllowedModels = $state('');
    let keyExpiresAt = $state('');
    let creatingKey = $state(false);

    async function destroyEndpoint(endpoint: { name: string }) {
        errorMessage = '';
        statusMessage = '';
        try {
            const answer = await apiFetch(`/api/llm/endpoints/${encodeURIComponent(endpoint.name)}`, 'DELETE');
            if (!answer.ok) {
                errorMessage = await readError(answer);
                return;
            }
            statusMessage = `Deleted endpoint ${endpoint.name}.`;
            router.reload();
        } catch (error) {
            errorMessage = error instanceof Error ? error.message : String(error);
        }
    }

    async function createEndpoint(event: SubmitEvent) {
        event.preventDefault();
        if (savingEndpoint) {
            return;
        }
        errorMessage = '';
        statusMessage = '';
        savingEndpoint = true;
        try {
            const answer = await apiFetch('/api/llm/endpoints', 'POST', {
                name: epName.trim(),
                base_url: epBaseUrl.trim(),
                shape: epShape,
                credential: epCredential,
                owner_owned: true,
            });
            if (!answer.ok) {
                errorMessage = await readError(answer);
                return;
            }
            epName = '';
            epBaseUrl = '';
            epShape = 'openai';
            epCredential = '';
            statusMessage = 'Endpoint saved.';
            router.reload();
        } catch (error) {
            errorMessage = error instanceof Error ? error.message : String(error);
        } finally {
            savingEndpoint = false;
        }
    }

    async function toggleKey(key: { id: number; name: string; disabled: boolean }) {
        errorMessage = '';
        statusMessage = '';
        const action = key.disabled ? 'enable' : 'disable';
        try {
            const answer = await apiFetch(`/api/llm/keys/${key.id}/${action}`, 'POST');
            if (!answer.ok) {
                errorMessage = await readError(answer);
                return;
            }
            statusMessage = key.disabled ? `Enabled key ${key.name}.` : `Disabled key ${key.name}.`;
            router.reload();
        } catch (error) {
            errorMessage = error instanceof Error ? error.message : String(error);
        }
    }

    async function destroyKey(key: { id: number; name: string }) {
        errorMessage = '';
        statusMessage = '';
        try {
            const answer = await apiFetch(`/api/llm/keys/${key.id}`, 'DELETE');
            if (!answer.ok) {
                errorMessage = await readError(answer);
                return;
            }
            statusMessage = `Deleted key ${key.name}.`;
            router.reload();
        } catch (error) {
            errorMessage = error instanceof Error ? error.message : String(error);
        }
    }

    async function createKey(event: SubmitEvent) {
        event.preventDefault();
        if (creatingKey) {
            return;
        }
        errorMessage = '';
        statusMessage = '';
        creatingKey = true;
        try {
            const payload: Record<string, unknown> = { name: keyName.trim() };
            const models = keyAllowedModels
                .split(/[\r\n,]+/)
                .map((m) => m.trim())
                .filter(Boolean);
            if (models.length > 0) {
                payload.allowed_models = models;
            }
            if (keyExpiresAt.trim() !== '') {
                const parsed = new Date(keyExpiresAt);
                if (Number.isNaN(parsed.getTime())) {
                    errorMessage = 'Invalid expiration date.';
                    return;
                }
                payload.expires_at = parsed.toISOString();
            }

            const answer = await apiFetch('/api/llm/keys', 'POST', payload);
            if (!answer.ok) {
                errorMessage = await readError(answer);
                return;
            }
            const body = Schema.decodeUnknownSync(
                Schema.Struct({
                    key: S_optionalString,
                    data: Schema.optional(Schema.Struct({ prefix: Schema.String })),
                }),
            )(await answer.json());
            plaintextKey = body.key ?? '';
            keyName = '';
            keyAllowedModels = '';
            keyExpiresAt = '';
            router.reload();
        } catch (error) {
            errorMessage = error instanceof Error ? error.message : String(error);
        } finally {
            creatingKey = false;
        }
    }

    const S_optionalString = Schema.optional(Schema.String);

    function formatExpiry(value: string | number): string {
        if (typeof value === 'number') {
            return new Date(value * 1000).toLocaleString();
        }
        return value;
    }
</script>

<Menu />

<main class="mx-auto flex min-h-[60vh] max-w-3xl flex-col gap-8 px-6 py-12 text-[#1b1b18]">
    <header>
        <h1 class="font-serif text-4xl">LLM</h1>
        <p class="mt-2 text-sm text-[#706f6c]">
            The LLM address takes model requests and sends each one to the
            Endpoint that serves its Model. A Client is admitted only with
            an LLM Key.
        </p>
    </header>

    {#if errorMessage}
        <p class="rounded-lg border border-[#b91c1c]/40 bg-[#b91c1c]/5 p-4 text-sm text-[#b91c1c]" role="alert">
            {errorMessage}
        </p>
    {/if}

    {#if statusMessage}
        <p class="text-sm text-[#1b1b18]" role="status">{statusMessage}</p>
    {/if}

    {#if plaintextKey}
        <div
            data-qgate="llm/key-plaintext"
            class="rounded-lg border border-[#b91c1c]/40 bg-[#b91c1c]/5 p-4 text-sm text-[#b91c1c]"
            role="status"
        >
            <p class="font-medium">Copy this LLM Key now — it will not be shown again:</p>
            <p class="mt-1 font-mono break-all">{plaintextKey}</p>
        </div>
    {/if}

    <section data-qgate="llm/endpoints" class="rounded-lg border border-[#1b1b18]/10 p-6">
        <h2 class="text-sm font-medium">Endpoints</h2>
        {#if endpoints.length === 0}
            <p class="mt-2 text-sm text-[#706f6c]">None yet.</p>
        {:else}
            <ul class="mt-3 flex flex-col gap-3 text-sm">
                {#each endpoints as endpoint (endpoint.name)}
                    <li
                        data-qgate={`llm/endpoint-${endpoint.name}`}
                        class="flex flex-col gap-1 rounded-lg border border-[#1b1b18]/10 p-3"
                    >
                        <div class="flex items-center justify-between gap-4">
                            <span class="font-medium">{endpoint.name}</span>
                            <span class="text-[#706f6c]">{endpoint.enabled ? 'Enabled' : 'Disabled'}</span>
                        </div>
                        <div class="flex justify-between gap-4 text-[#706f6c]">
                            <code>{endpoint.base_url}</code>
                            <span>
                                {endpoint.shape}
                                {#if endpoint.models && endpoint.models.length > 0}
                                    · {endpoint.models.length}
                                    {endpoint.models.length === 1 ? 'model' : 'models'}
                                {/if}
                            </span>
                        </div>
                        <div class="flex justify-between gap-4 text-[#706f6c]">
                            <span>Credential <code>····{endpoint.credential_last4 ?? '—'}</code></span>
                            {#if endpoint.exit_name}
                                <span>Exit {endpoint.exit_name}</span>
                            {/if}
                        </div>
                        <div class="mt-1 flex gap-3">
                            <button
                                data-qgate={`llm/endpoint-${endpoint.name}-delete`}
                                type="button"
                                onclick={() => destroyEndpoint(endpoint)}
                                class="text-[#b91c1c] underline underline-offset-4"
                            >
                                Delete
                            </button>
                        </div>
                    </li>
                {/each}
            </ul>
        {/if}
    </section>

    <form onsubmit={createEndpoint} class="flex flex-col gap-4 rounded-lg border border-[#1b1b18]/10 p-6">
        <h2 class="text-sm font-medium">Add an Endpoint</h2>

        <label class="flex flex-col gap-1 text-sm">
            <span class="font-medium">Name</span>
            <input
                data-qgate="llm/endpoint-name"
                bind:value={epName}
                name="name"
                required
                pattern="[a-z0-9][a-z0-9_-]*"
                class="rounded-lg border border-[#1b1b18]/20 px-3 py-2"
            />
        </label>

        <label class="flex flex-col gap-1 text-sm">
            <span class="font-medium">Base URL</span>
            <input
                data-qgate="llm/endpoint-base-url"
                bind:value={epBaseUrl}
                name="base_url"
                type="url"
                required
                class="rounded-lg border border-[#1b1b18]/20 px-3 py-2"
            />
        </label>

        <label class="flex flex-col gap-1 text-sm">
            <span class="font-medium">Shape</span>
            <select
                data-qgate="llm/endpoint-shape"
                bind:value={epShape}
                name="shape"
                class="rounded-lg border border-[#1b1b18]/20 px-3 py-2"
            >
                <option value="openai">openai</option>
                <option value="anthropic">anthropic</option>
            </select>
        </label>

        <label class="flex flex-col gap-1 text-sm">
            <span class="font-medium">Credential</span>
            <input
                data-qgate="llm/endpoint-credential"
                bind:value={epCredential}
                name="credential"
                type="password"
                required
                autocomplete="off"
                class="rounded-lg border border-[#1b1b18]/20 px-3 py-2"
            />
        </label>

        <button
            data-qgate="llm/endpoint-submit"
            type="submit"
            disabled={savingEndpoint}
            class="rounded-lg bg-[#1b1b18] px-4 py-2 font-medium text-white disabled:opacity-50"
        >
            {savingEndpoint ? 'Saving.' : 'Save endpoint'}
        </button>
    </form>

    <section data-qgate="llm/keys" class="rounded-lg border border-[#1b1b18]/10 p-6">
        <h2 class="text-sm font-medium">LLM Keys</h2>
        {#if keys.length === 0}
            <p class="mt-2 text-sm text-[#706f6c]">None yet.</p>
        {:else}
            <ul class="mt-3 flex flex-col gap-3 text-sm">
                {#each keys as key (key.id)}
                    <li
                        data-qgate={`llm/key-${key.id}`}
                        class="flex flex-col gap-1 rounded-lg border border-[#1b1b18]/10 p-3"
                    >
                        <div class="flex items-center justify-between gap-4">
                            <span class="font-medium">{key.name}</span>
                            <span class="text-[#706f6c]">{key.disabled ? 'Disabled' : 'Active'}</span>
                        </div>
                        <div class="flex justify-between gap-4 text-[#706f6c]">
                            <code>{key.prefix}…</code>
                            {#if key.expires_at !== undefined && key.expires_at !== null && key.expires_at !== ''}
                                <span>Expires {formatExpiry(key.expires_at)}</span>
                            {/if}
                        </div>
                        {#if key.allowed_models && key.allowed_models.length > 0}
                            <p class="text-[#706f6c]">Models: {key.allowed_models.join(', ')}</p>
                        {/if}
                        <div class="mt-1 flex gap-3">
                            <button
                                data-qgate={`llm/key-${key.id}-toggle`}
                                type="button"
                                onclick={() => toggleKey(key)}
                                class="text-[#706f6c] underline underline-offset-4"
                            >
                                {key.disabled ? 'Enable' : 'Disable'}
                            </button>
                            <button
                                data-qgate={`llm/key-${key.id}-delete`}
                                type="button"
                                onclick={() => destroyKey(key)}
                                class="text-[#b91c1c] underline underline-offset-4"
                            >
                                Delete
                            </button>
                        </div>
                    </li>
                {/each}
            </ul>
        {/if}
    </section>

    <form onsubmit={createKey} class="flex flex-col gap-4 rounded-lg border border-[#1b1b18]/10 p-6">
        <h2 class="text-sm font-medium">Create an LLM Key</h2>

        <label class="flex flex-col gap-1 text-sm">
            <span class="font-medium">Name</span>
            <input
                data-qgate="llm/key-name"
                bind:value={keyName}
                name="name"
                required
                class="rounded-lg border border-[#1b1b18]/20 px-3 py-2"
            />
        </label>

        <label class="flex flex-col gap-1 text-sm">
            <span class="font-medium">Allowed models (optional, comma or newline separated)</span>
            <input
                data-qgate="llm/key-allowed-models"
                bind:value={keyAllowedModels}
                name="allowed_models"
                placeholder="openai/gpt-4o, anthropic/claude-sonnet-4-20250514"
                class="rounded-lg border border-[#1b1b18]/20 px-3 py-2"
            />
        </label>

        <label class="flex flex-col gap-1 text-sm">
            <span class="font-medium">Expires at (optional)</span>
            <input
                data-qgate="llm/key-expires-at"
                bind:value={keyExpiresAt}
                name="expires_at"
                type="datetime-local"
                class="rounded-lg border border-[#1b1b18]/20 px-3 py-2"
            />
        </label>

        <button
            data-qgate="llm/key-submit"
            type="submit"
            disabled={creatingKey}
            class="rounded-lg bg-[#1b1b18] px-4 py-2 font-medium text-white disabled:opacity-50"
        >
            {creatingKey ? 'Creating.' : 'Create key'}
        </button>
    </form>
</main>
