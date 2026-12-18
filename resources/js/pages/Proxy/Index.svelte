<script lang="ts">
    import { router } from '@inertiajs/svelte';
    import { Schema } from 'effect';
    import { apiFetch, readError } from '@/lib/api';
    import { ProxyProps } from '@/lib/schema';
    import Menu from '@/lib/Menu.svelte';

    let { props }: { props: unknown } = $props();

    const page = $derived(Schema.decodeUnknownSync(ProxyProps)(props));
    const proxies = $derived(page.proxies ?? []);

    let importName = $state('');
    let importKind = $state('share_link');
    let importPayload = $state('');
    let importing = $state(false);

    let errorMessage = $state('');
    let statusMessage = $state('');

    const payloadRequired = $derived(importKind !== 'warp');

    const payloadPlaceholder = $derived.by(() => {
        switch (importKind) {
            case 'share_link':
                return 'vless://... or ss://... or trojan://...';
            case 'wireguard':
                return 'WireGuard .conf text';
            case 'proxy_url':
                return 'socks5://user:pass@host:1080 or http://host:8080';
            case 'openvpn':
                return 'OpenVPN .ovpn text';
            case 'psiphon':
                return 'Psiphon JSON config';
            case 'warp':
                return 'Optional WARP endpoint override (host:port)';
            case 'chain':
                return 'Two existing Proxy names, one per line (entry then exit)';
        }
    });

    async function act(proxy: { name: string; enabled: boolean }, action: 'toggle' | 'check' | 'delete') {
        errorMessage = '';
        statusMessage = '';
        const encoded = encodeURIComponent(proxy.name);
        const path =
            action === 'delete'
                ? `/api/proxy/${encoded}`
                : action === 'check'
                  ? `/api/proxy/${encoded}/check`
                  : proxy.enabled
                    ? `/api/proxy/${encoded}/disable`
                    : `/api/proxy/${encoded}/enable`;
        const method = action === 'delete' ? 'DELETE' : 'POST';

        try {
            const answer = await apiFetch(path, method);
            if (!answer.ok) {
                errorMessage = await readError(answer);
                return;
            }
            if (action === 'check') {
                const result = Schema.decodeUnknownSync(
                    Schema.Struct({
                        ok: Schema.Boolean,
                        latency_ms: Schema.optional(Schema.NullOr(Schema.Number)),
                        error: Schema.optional(Schema.NullOr(Schema.String)),
                    }),
                )(await answer.json());
                if (result.ok) {
                    statusMessage =
                        result.latency_ms !== undefined && result.latency_ms !== null
                            ? `Check passed for ${proxy.name} (${result.latency_ms} ms).`
                            : `Check passed for ${proxy.name}.`;
                } else {
                    errorMessage = result.error || `Check failed for ${proxy.name}.`;
                }
            } else if (action === 'delete') {
                statusMessage = `Deleted proxy ${proxy.name}.`;
            } else {
                statusMessage = proxy.enabled ? `Disabled proxy ${proxy.name}.` : `Enabled proxy ${proxy.name}.`;
            }
            router.reload();
        } catch (error) {
            errorMessage = error instanceof Error ? error.message : String(error);
        }
    }

    async function importProxy(event: SubmitEvent) {
        event.preventDefault();
        if (importing) {
            return;
        }
        errorMessage = '';
        statusMessage = '';
        importing = true;
        try {
            const payload: Record<string, unknown> = {
                name: importName.trim(),
                kind: importKind,
            };
            const trimmed = importPayload.trim();
            if (importKind === 'share_link') {
                payload.link = trimmed;
            } else if (importKind === 'proxy_url') {
                payload.url = trimmed;
            } else if (importKind === 'chain') {
                payload.hops = trimmed
                    .split(/[\r\n,]+/)
                    .map((hop) => hop.trim())
                    .filter(Boolean);
            } else if (importKind === 'warp') {
                if (trimmed !== '') {
                    payload.endpoint_override = trimmed;
                }
            } else {
                payload.config = trimmed;
            }

            const answer = await apiFetch('/api/proxy/import', 'POST', payload);
            if (!answer.ok) {
                errorMessage = await readError(answer);
                return;
            }
            importName = '';
            importPayload = '';
            statusMessage = 'Proxy imported.';
            router.reload();
        } catch (error) {
            errorMessage = error instanceof Error ? error.message : String(error);
        } finally {
            importing = false;
        }
    }
</script>

<Menu />

<main class="mx-auto flex min-h-[60vh] max-w-3xl flex-col gap-8 px-6 py-12 text-[#1b1b18]">
    <header>
        <h1 class="font-serif text-4xl">Proxies</h1>
        <p class="mt-2 text-sm text-[#706f6c]">
            One loopback listener per Proxy, on this machine only. Every
            listener answers 127.0.0.1.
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

    <section data-qgate="proxy/list" class="rounded-lg border border-[#1b1b18]/10 p-6">
        <h2 class="text-sm font-medium">Proxies</h2>
        {#if proxies.length === 0}
            <p class="mt-2 text-sm text-[#706f6c]">None yet.</p>
        {:else}
            <ul class="mt-3 flex flex-col gap-3 text-sm">
                {#each proxies as proxy (proxy.name)}
                    {@const proxyError = proxy.last_error ?? proxy.last_check?.error ?? null}
                    <li
                        data-qgate={`proxy/${proxy.name}`}
                        class="flex flex-col gap-1 rounded-lg border border-[#1b1b18]/10 p-3"
                    >
                        <div class="flex items-center justify-between gap-4">
                            <span class="font-medium">{proxy.name}</span>
                            <span class="flex items-center gap-3 text-[#706f6c]">
                                <span data-qgate={`proxy/${proxy.name}-ready`}>{proxy.ready ? 'Ready' : 'Not ready'}</span>
                                <span>{proxy.enabled ? 'Enabled' : 'Disabled'}</span>
                            </span>
                        </div>
                        <div class="flex justify-between gap-4 text-[#706f6c]">
                            <span>
                                {proxy.kind}
                                {#if proxy.last_check?.ok && proxy.last_check.latency_ms !== undefined && proxy.last_check.latency_ms !== null}
                                    · {proxy.last_check.latency_ms} ms
                                {/if}
                            </span>
                            {#if proxy.address}
                                <code>{proxy.address}</code>
                            {/if}
                            {#if proxy.region}
                                <span>{proxy.region}</span>
                            {/if}
                        </div>
                        {#if proxyError}
                            <p class="text-[#b91c1c]">{proxyError}</p>
                        {/if}
                        <div class="mt-1 flex gap-3">
                            <button
                                data-qgate={`proxy/${proxy.name}-toggle`}
                                type="button"
                                onclick={() => act(proxy, 'toggle')}
                                class="text-[#706f6c] underline underline-offset-4"
                            >
                                {proxy.enabled ? 'Disable' : 'Enable'}
                            </button>
                            <button
                                data-qgate={`proxy/${proxy.name}-check`}
                                type="button"
                                onclick={() => act(proxy, 'check')}
                                class="text-[#706f6c] underline underline-offset-4"
                            >
                                Check
                            </button>
                            <button
                                data-qgate={`proxy/${proxy.name}-delete`}
                                type="button"
                                onclick={() => act(proxy, 'delete')}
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

    <form onsubmit={importProxy} class="flex flex-col gap-4 rounded-lg border border-[#1b1b18]/10 p-6">
        <h2 class="text-sm font-medium">Import a Proxy</h2>

        <label class="flex flex-col gap-1 text-sm">
            <span class="font-medium">Name</span>
            <input
                data-qgate="proxy/import-name"
                bind:value={importName}
                name="name"
                required
                pattern="[a-z0-9][a-z0-9_-]*"
                class="rounded-lg border border-[#1b1b18]/20 px-3 py-2"
            />
        </label>

        <label class="flex flex-col gap-1 text-sm">
            <span class="font-medium">Kind</span>
            <select
                data-qgate="proxy/import-kind"
                bind:value={importKind}
                name="kind"
                class="rounded-lg border border-[#1b1b18]/20 px-3 py-2"
            >
                <option value="share_link">share_link</option>
                <option value="wireguard">wireguard</option>
                <option value="proxy_url">proxy_url</option>
                <option value="openvpn">openvpn</option>
                <option value="psiphon">psiphon</option>
                <option value="warp">warp</option>
                <option value="chain">chain</option>
            </select>
        </label>

        <label class="flex flex-col gap-1 text-sm">
            <span class="font-medium">Payload</span>
            <textarea
                data-qgate="proxy/import-payload"
                bind:value={importPayload}
                name="payload"
                rows="6"
                required={payloadRequired}
                spellcheck="false"
                placeholder={payloadPlaceholder}
                class="rounded-lg border border-[#1b1b18]/20 px-3 py-2 font-mono text-xs"
            ></textarea>
        </label>

        <button
            data-qgate="proxy/import-submit"
            type="submit"
            disabled={importing}
            class="rounded-lg bg-[#1b1b18] px-4 py-2 font-medium text-white disabled:opacity-50"
        >
            {importing ? 'Importing.' : 'Import'}
        </button>
    </form>
</main>
