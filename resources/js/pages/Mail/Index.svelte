<script lang="ts">
    import { router } from '@inertiajs/svelte';
    import { Schema } from 'effect';
    import { apiFetch, readError } from '@/lib/api';
    import { MailProps } from '@/lib/schema';
    import Menu from '@/lib/Menu.svelte';

    let { props }: { props: unknown } = $props();

    const page = $derived(Schema.decodeUnknownSync(MailProps)(props));
    const domains = $derived(page.domains ?? []);

    let domainName = $state('');
    let domainWorkerSecret = $state('');
    let domainCfCredential = $state('');
    let savingDomain = $state(false);

    let plaintextSecret = $state('');
    let errorMessage = $state('');
    let statusMessage = $state('');

    let extractRaw = $state('');
    let extractAnswer = $state<{
        codes: { code: string; score: number; context: string }[];
        links: { url: string; kind: string; label: string }[];
    } | null>(null);
    let extracting = $state(false);

    async function toggle(domain: { domain: string; enabled: boolean }) {
        errorMessage = '';
        statusMessage = '';
        try {
            const answer = await apiFetch(`/api/mail/domains/${encodeURIComponent(domain.domain)}/toggle`, 'POST');
            if (!answer.ok) {
                errorMessage = await readError(answer);
                return;
            }
            statusMessage = domain.enabled ? `Disabled ${domain.domain}.` : `Enabled ${domain.domain}.`;
            router.reload();
        } catch (error) {
            errorMessage = error instanceof Error ? error.message : String(error);
        }
    }

    async function destroy(domain: { domain: string }) {
        errorMessage = '';
        statusMessage = '';
        try {
            const answer = await apiFetch(`/api/mail/domains/${encodeURIComponent(domain.domain)}`, 'DELETE');
            if (!answer.ok) {
                errorMessage = await readError(answer);
                return;
            }
            statusMessage = `Deleted ${domain.domain}.`;
            router.reload();
        } catch (error) {
            errorMessage = error instanceof Error ? error.message : String(error);
        }
    }

    async function createDomain(event: SubmitEvent) {
        event.preventDefault();
        if (savingDomain) {
            return;
        }
        errorMessage = '';
        statusMessage = '';
        savingDomain = true;
        try {
            const payload: Record<string, unknown> = { domain: domainName.trim() };
            if (domainWorkerSecret !== '') {
                payload.worker_secret = domainWorkerSecret;
            }
            if (domainCfCredential.trim() !== '') {
                payload.cf_credential = domainCfCredential.trim();
            }

            const answer = await apiFetch('/api/mail/domains', 'POST', payload);
            if (!answer.ok) {
                errorMessage = await readError(answer);
                return;
            }
            const body = Schema.decodeUnknownSync(
                Schema.Struct({
                    domain: Schema.optional(Schema.String),
                    created: Schema.optional(Schema.Boolean),
                    worker_secret: Schema.optional(Schema.NullOr(Schema.String)),
                }),
            )(await answer.json());
            if (body.worker_secret) {
                plaintextSecret = body.worker_secret;
            }
            domainName = '';
            domainWorkerSecret = '';
            domainCfCredential = '';
            statusMessage = body.created ? `Added domain ${body.domain ?? ''}.`.trim() : 'Domain saved.';
            router.reload();
        } catch (error) {
            errorMessage = error instanceof Error ? error.message : String(error);
        } finally {
            savingDomain = false;
        }
    }

    async function extract() {
        if (extracting || extractRaw.trim() === '') {
            return;
        }
        extracting = true;
        errorMessage = '';
        extractAnswer = null;
        try {
            const answer = await apiFetch('/api/mail/extract', 'POST', { raw: extractRaw });
            if (!answer.ok) {
                errorMessage = await readError(answer);
                return;
            }
            extractAnswer = await answer.json();
        } catch (error) {
            errorMessage = error instanceof Error ? error.message : String(error);
        } finally {
            extracting = false;
        }
    }
</script>

<Menu />

<main class="mx-auto flex min-h-[60vh] max-w-3xl flex-col gap-8 px-6 py-12 text-[#1b1b18]">
    <header>
        <h1 class="font-serif text-4xl">Mailbox</h1>
        <p class="mt-2 text-sm text-[#706f6c]">
            Domains that receive Email through a Mail Worker, and the code
            or link pulled out of each message.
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
            data-qgate="mail/worker-secret"
            class="rounded-lg border border-[#b91c1c]/40 bg-[#b91c1c]/5 p-4 text-sm text-[#b91c1c]"
            role="status"
        >
            <p class="font-medium">Copy this Worker secret now — it will not be shown again:</p>
            <p class="mt-1 font-mono break-all">{plaintextSecret}</p>
        </div>
    {/if}

    <section data-qgate="mail/domains" class="rounded-lg border border-[#1b1b18]/10 p-6">
        <h2 class="text-sm font-medium">Domains</h2>
        {#if domains.length === 0}
            <p class="mt-2 text-sm text-[#706f6c]">None yet.</p>
        {:else}
            <ul class="mt-3 flex flex-col gap-3 text-sm">
                {#each domains as domain (domain.domain)}
                    <li
                        data-qgate={`mail/domain-${domain.domain}`}
                        class="flex flex-col gap-1 rounded-lg border border-[#1b1b18]/10 p-3"
                    >
                        <div class="flex items-center justify-between gap-4">
                            <code class="font-medium">{domain.domain}</code>
                            <span class="text-[#706f6c]">{domain.enabled ? 'Enabled' : 'Disabled'}</span>
                        </div>
                        <div class="flex justify-between gap-4 text-[#706f6c]">
                            <span>Worker secret <code>····{domain.worker_secret_last4 ?? '—'}</code></span>
                            <span>Cloudflare credential <code>····{domain.cf_credential_last4 ?? '—'}</code></span>
                        </div>
                        <div class="mt-1 flex gap-3">
                            <button
                                data-qgate={`mail/domain-${domain.domain}-toggle`}
                                type="button"
                                onclick={() => toggle(domain)}
                                class="text-[#706f6c] underline underline-offset-4"
                            >
                                {domain.enabled ? 'Disable' : 'Enable'}
                            </button>
                            <button
                                data-qgate={`mail/domain-${domain.domain}-delete`}
                                type="button"
                                onclick={() => destroy(domain)}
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

    <form onsubmit={createDomain} class="flex flex-col gap-4 rounded-lg border border-[#1b1b18]/10 p-6">
        <h2 class="text-sm font-medium">Add a Domain</h2>

        <label class="flex flex-col gap-1 text-sm">
            <span class="font-medium">Domain</span>
            <input
                data-qgate="mail/domain-name"
                bind:value={domainName}
                name="domain"
                required
                placeholder="example.com"
                class="rounded-lg border border-[#1b1b18]/20 px-3 py-2"
            />
        </label>

        <label class="flex flex-col gap-1 text-sm">
            <span class="font-medium">Worker secret (optional; one is made when left empty)</span>
            <input
                data-qgate="mail/domain-worker-secret"
                bind:value={domainWorkerSecret}
                name="worker_secret"
                type="password"
                autocomplete="off"
                class="rounded-lg border border-[#1b1b18]/20 px-3 py-2"
            />
        </label>

        <label class="flex flex-col gap-1 text-sm">
            <span class="font-medium">Cloudflare credential (optional)</span>
            <input
                data-qgate="mail/domain-cf-credential"
                bind:value={domainCfCredential}
                name="cf_credential"
                type="password"
                autocomplete="off"
                class="rounded-lg border border-[#1b1b18]/20 px-3 py-2"
            />
        </label>

        <button
            data-qgate="mail/domain-submit"
            type="submit"
            disabled={savingDomain}
            class="rounded-lg bg-[#1b1b18] px-4 py-2 font-medium text-white disabled:opacity-50"
        >
            {savingDomain ? 'Saving.' : 'Save domain'}
        </button>
    </form>

    <section class="rounded-lg border border-[#1b1b18]/10 p-6">
        <h2 class="text-sm font-medium">Extract a code or link</h2>
        <p class="mt-1 text-sm text-[#706f6c]">
            Paste one Email and see what would be pulled out. Nothing is stored.
        </p>
        <textarea
            data-qgate="mail/extract-input"
            bind:value={extractRaw}
            rows="6"
            spellcheck="false"
            placeholder="The raw Email, headers and all"
            class="mt-3 w-full rounded-lg border border-[#1b1b18]/20 px-3 py-2 font-mono text-xs"
        ></textarea>
        <button
            data-qgate="mail/extract-send"
            type="button"
            onclick={extract}
            disabled={extracting}
            class="mt-3 rounded-lg bg-[#1b1b18] px-4 py-2 font-medium text-white disabled:opacity-50"
        >
            {extracting ? 'Extracting.' : 'Extract'}
        </button>

        {#if extractAnswer}
            <div data-qgate="mail/extract-result" class="mt-4 flex flex-col gap-2 text-sm">
                <p class="font-medium">Codes</p>
                {#if extractAnswer.codes.length === 0}
                    <p class="text-[#706f6c]">None found.</p>
                {:else}
                    <ul class="flex flex-col gap-1">
                        {#each extractAnswer.codes as found, i (`${found.code}-${i}`)}
                            <li class="flex justify-between gap-4">
                                <code class="font-medium">{found.code}</code>
                                <span class="text-[#706f6c]">{found.context}</span>
                            </li>
                        {/each}
                    </ul>
                {/if}
                <p class="font-medium">Links</p>
                {#if extractAnswer.links.length === 0}
                    <p class="text-[#706f6c]">None found.</p>
                {:else}
                    <ul class="flex flex-col gap-1">
                        {#each extractAnswer.links as found, i (`${found.url}-${i}`)}
                            <li class="flex justify-between gap-4">
                                <code class="font-medium break-all">{found.url}</code>
                                <span class="text-[#706f6c]">{found.kind}</span>
                            </li>
                        {/each}
                    </ul>
                {/if}
            </div>
        {/if}
    </section>
</main>
