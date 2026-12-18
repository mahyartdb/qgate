<script lang="ts">
    import { router } from '@inertiajs/svelte';
    import { Schema } from 'effect';
    import { apiFetch, readError } from '@/lib/api';
    import { RelayProps } from '@/lib/schema';
    import Menu from '@/lib/Menu.svelte';

    let { props }: { props: unknown } = $props();

    const page = $derived(Schema.decodeUnknownSync(RelayProps)(props));
    const relays = $derived(page.relays ?? []);

    let termsAccepted = $state(false);
    let deployName = $state('');
    let deployPlatform = $state('cloudflare');
    let deployCredential = $state('');
    let deployAllowlist = $state('');
    let deployEndpointUrl = $state('');
    let deploying = $state(false);

    let plaintextSecret = $state('');
    let errorMessage = $state('');
    let statusMessage = $state('');

    async function destroy(relay: { name: string }) {
        errorMessage = '';
        statusMessage = '';
        try {
            const answer = await apiFetch(`/api/relay/${encodeURIComponent(relay.name)}`, 'DELETE');
            if (!answer.ok) {
                errorMessage = await readError(answer);
                return;
            }
            statusMessage = `Deleted relay ${relay.name}.`;
            router.reload();
        } catch (error) {
            errorMessage = error instanceof Error ? error.message : String(error);
        }
    }

    async function deploy(event: SubmitEvent) {
        event.preventDefault();
        if (deploying) {
            return;
        }
        errorMessage = '';
        statusMessage = '';
        deploying = true;
        try {
            const allowlist = deployAllowlist
                .split(/[\r\n,]+/)
                .map((entry) => entry.trim())
                .filter(Boolean);

            const payload: Record<string, unknown> = {
                name: deployName.trim(),
                platform: deployPlatform,
                allowlist,
                platform_credential: deployCredential.trim(),
                acknowledge_terms: termsAccepted,
            };
            if (deployEndpointUrl.trim() !== '') {
                payload.endpoint_url = deployEndpointUrl.trim();
            }

            const answer = await apiFetch('/api/relay/deploy', 'POST', payload);
            if (!answer.ok) {
                let termsSummary = '';
                let errorSource = answer;
                if (answer.headers.get('content-type')?.includes('application/json')) {
                    const text = await answer.text();
                    try {
                        const body = JSON.parse(text) as Record<string, unknown>;
                        if (
                            body.terms &&
                            typeof body.terms === 'object' &&
                            typeof (body.terms as Record<string, unknown>).summary === 'string'
                        ) {
                            termsSummary = (body.terms as Record<string, unknown>).summary as string;
                        }
                    } catch {
                        // Let readError fall back to the HTTP status.
                    }
                    errorSource = new Response(text, {
                        status: answer.status,
                        statusText: answer.statusText,
                        headers: answer.headers,
                    });
                }
                const detail = await readError(errorSource);
                errorMessage = termsSummary ? `${detail} — ${termsSummary}` : detail;
                return;
            }

            const body = Schema.decodeUnknownSync(
                Schema.Struct({
                    name: Schema.optional(Schema.String),
                    relay_secret: Schema.optional(Schema.String),
                    secret: Schema.optional(Schema.String),
                }),
            )(JSON.parse(await answer.text()) as unknown);
            plaintextSecret = body.relay_secret ?? body.secret ?? '';
            deployName = '';
            deployCredential = '';
            deployAllowlist = '';
            deployEndpointUrl = '';
            statusMessage = body.name ? `Deployed relay ${body.name}.` : 'Relay deployed.';
            router.reload();
        } catch (error) {
            errorMessage = error instanceof Error ? error.message : String(error);
        } finally {
            deploying = false;
        }
    }
</script>

<Menu />

<main class="mx-auto flex min-h-[60vh] max-w-3xl flex-col gap-8 px-6 py-12 text-[#1b1b18]">
    <header>
        <h1 class="font-serif text-4xl">Relays</h1>
        <p class="mt-2 text-sm text-[#706f6c]">
            Forwarding programs deployed to your own hosting accounts, each
            bound to an Allowlist and a Relay secret.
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

    {#if plaintextSecret}
        <div
            data-qgate="relay/secret-plaintext"
            class="rounded-lg border border-[#b91c1c]/40 bg-[#b91c1c]/5 p-4 text-sm text-[#b91c1c]"
            role="status"
        >
            <p class="font-medium">Copy this Relay secret now — it will not be shown again:</p>
            <p class="mt-1 font-mono break-all">{plaintextSecret}</p>
        </div>
    {/if}

    <section
        data-qgate="relay/terms"
        class="rounded-lg border border-[#b91c1c]/40 bg-[#b91c1c]/5 p-6 text-sm text-[#b91c1c]"
    >
        <h2 class="font-medium">Before you deploy: read this</h2>
        <p class="mt-2">
            Cloudflare and Vercel both forbid proxying in their terms of
            service, and Netlify's Acceptable Use Policy restricts
            general-purpose proxying. Deploying a Relay may violate those
            terms and get the hosting account that carries it suspended.
            Deploying one is the Owner's decision and the Owner's account
            risk; Qgateway only sends the files.
        </p>
        <label class="mt-3 flex items-center gap-2 font-medium">
            <input data-qgate="relay/terms-checkbox" type="checkbox" bind:checked={termsAccepted} />
            <span>I have read this and I accept the risk on my own account.</span>
        </label>
    </section>

    <section data-qgate="relay/list" class="rounded-lg border border-[#1b1b18]/10 p-6">
        <h2 class="text-sm font-medium">Relays</h2>
        {#if relays.length === 0}
            <p class="mt-2 text-sm text-[#706f6c]">None yet.</p>
        {:else}
            <ul class="mt-3 flex flex-col gap-3 text-sm">
                {#each relays as relay (relay.name)}
                    <li
                        data-qgate={`relay/${relay.name}`}
                        class="flex flex-col gap-1 rounded-lg border border-[#1b1b18]/10 p-3"
                    >
                        <div class="flex items-center justify-between gap-4">
                            <span class="font-medium">{relay.name}</span>
                            <span class="text-[#706f6c]">{relay.platform}</span>
                        </div>
                        <div class="flex justify-between gap-4 text-[#706f6c]">
                            <code>{relay.endpoint_url}</code>
                            <span>Secret <code>····{relay.secret_last4 ?? '—'}</code></span>
                        </div>
                        {#if relay.allowlist.length > 0}
                            <p class="text-[#706f6c]">Allowlist: {relay.allowlist.join(', ')}</p>
                        {/if}
                        <div class="mt-1 flex gap-3">
                            <button
                                data-qgate={`relay/${relay.name}-delete`}
                                type="button"
                                onclick={() => destroy(relay)}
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

    <form onsubmit={deploy} class="flex flex-col gap-4 rounded-lg border border-[#1b1b18]/10 p-6">
        <h2 class="text-sm font-medium">Deploy a Relay</h2>

        <label class="flex flex-col gap-1 text-sm">
            <span class="font-medium">Name</span>
            <input
                data-qgate="relay/deploy-name"
                bind:value={deployName}
                name="name"
                required
                pattern="[a-z0-9][a-z0-9_-]*"
                class="rounded-lg border border-[#1b1b18]/20 px-3 py-2"
            />
        </label>

        <label class="flex flex-col gap-1 text-sm">
            <span class="font-medium">Platform</span>
            <select
                data-qgate="relay/deploy-platform"
                bind:value={deployPlatform}
                name="platform"
                class="rounded-lg border border-[#1b1b18]/20 px-3 py-2"
            >
                <option value="cloudflare">cloudflare</option>
                <option value="vercel">vercel</option>
                <option value="netlify">netlify</option>
            </select>
        </label>

        <label class="flex flex-col gap-1 text-sm">
            <span class="font-medium">Platform credential</span>
            <input
                data-qgate="relay/deploy-credential"
                bind:value={deployCredential}
                name="platform_credential"
                type="password"
                required
                autocomplete="off"
                class="rounded-lg border border-[#1b1b18]/20 px-3 py-2"
            />
        </label>

        <label class="flex flex-col gap-1 text-sm">
            <span class="font-medium">Allowlist (exact target hostnames, one per line)</span>
            <textarea
                data-qgate="relay/deploy-allowlist"
                bind:value={deployAllowlist}
                name="allowlist"
                rows="4"
                required
                spellcheck="false"
                placeholder="api.example.com&#10;hooks.example.org"
                class="rounded-lg border border-[#1b1b18]/20 px-3 py-2 font-mono text-xs"
            ></textarea>
        </label>

        <label class="flex flex-col gap-1 text-sm">
            <span class="font-medium">Endpoint URL (optional)</span>
            <input
                data-qgate="relay/deploy-endpoint-url"
                bind:value={deployEndpointUrl}
                name="endpoint_url"
                type="url"
                placeholder="https://relay.example.workers.dev"
                class="rounded-lg border border-[#1b1b18]/20 px-3 py-2"
            />
        </label>

        <button
            data-qgate="relay/deploy-submit"
            type="submit"
            disabled={deploying || !termsAccepted}
            class="rounded-lg bg-[#1b1b18] px-4 py-2 font-medium text-white disabled:opacity-50"
        >
            {deploying ? 'Deploying.' : 'Deploy'}
        </button>
    </form>
</main>
