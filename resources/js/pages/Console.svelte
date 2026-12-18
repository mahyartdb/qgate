<script lang="ts">
    import { router } from '@inertiajs/svelte';
    import { Schema } from 'effect';
    import { ConsoleProps } from '@/lib/schema';
    import Menu from '@/lib/Menu.svelte';

    let { props }: { props: unknown } = $props();

    const page = $derived(Schema.decodeUnknownSync(ConsoleProps)(props));
    const requests = $derived(page.requests ?? []);

    let filter = $state('');
    let selectedName = $state('');
    let payload = $state('{}');
    let sending = $state(false);
    // The answer, shown as it came: a Result or a Failure, with the
    // status code and the time the Host took.
    let outcome = $state<{ status: number; ms: number; body: string } | null>(null);

    const selected = $derived(requests.find((request) => `${request.capability}.${request.name}` === selectedName));
    const visible = $derived(
        filter.trim() === ''
            ? requests
            : requests.filter((request) =>
                  `${request.capability}.${request.name} ${request.path}`
                      .toLowerCase()
                      .includes(filter.trim().toLowerCase()),
              ),
    );

    function pick(name: string) {
        selectedName = name;
        outcome = null;
        payload = '{}';
    }

    // The CSRF token lives in the `XSRF-TOKEN` cookie; a write must echo
    // it in `X-XSRF-TOKEN`, or the framework refuses the body.
    function xsrfToken(): string {
        const match = document.cookie.match(/(?:^|;\s*)XSRF-TOKEN=([^;]*)/);
        return match ? decodeURIComponent(match[1]) : '';
    }

    async function run() {
        if (!selected || sending) {
            return;
        }
        let body: unknown;
        try {
            body = JSON.parse(payload || '{}');
        } catch {
            outcome = { status: 0, ms: 0, body: 'Payload is not valid JSON.' };
            return;
        }

        sending = true;
        outcome = null;
        const started = performance.now();
        try {
            const answer = await fetch(selected.path, {
                method: selected.method,
                credentials: 'same-origin',
                headers: {
                    'Content-Type': 'application/json',
                    'X-XSRF-TOKEN': xsrfToken(),
                },
                body: selected.method === 'GET' ? undefined : JSON.stringify(body),
            });
            const text = await answer.text();
            let pretty = text;
            try {
                pretty = JSON.stringify(JSON.parse(text), null, 2);
            } catch {
                // Keep the raw text when the Host did not answer JSON.
            }
            outcome = {
                status: answer.status,
                ms: Math.round(performance.now() - started),
                body: pretty,
            };
        } catch (error) {
            outcome = {
                status: 0,
                ms: Math.round(performance.now() - started),
                body: error instanceof Error ? error.message : String(error),
            };
        } finally {
            sending = false;
        }
    }

    // Refresh the Request list when asked, without a full reload.
    function refresh() {
        router.reload({ only: ['requests'] });
    }
</script>

<Menu />

<main class="mx-auto flex min-h-[60vh] max-w-3xl flex-col gap-8 px-6 py-12 text-[#1b1b18]">
    <header>
        <h1 class="font-serif text-4xl">Console</h1>
        <p class="mt-2 text-sm text-[#706f6c]">
            Run any Request by hand. The Owner's Session carries it, the
            same route the Interface answers.
        </p>
    </header>

    <section class="rounded-lg border border-[#1b1b18]/10 p-6">
        <div class="flex items-center justify-between gap-4">
            <h2 class="text-sm font-medium">Registered Requests</h2>
            <button
                data-qgate="home/console-refresh"
                type="button"
                onclick={refresh}
                class="text-sm text-[#706f6c] underline underline-offset-4"
            >
                Refresh
            </button>
        </div>

        <input
            data-qgate="home/console-filter"
            bind:value={filter}
            placeholder="Filter by name or path"
            class="mt-3 w-full rounded-lg border border-[#1b1b18]/20 px-3 py-2 text-sm"
        />

        {#if requests.length === 0}
            <p class="mt-3 text-sm text-[#706f6c]">None registered yet.</p>
        {:else}
            <ul data-qgate="home/console-list" class="mt-3 flex flex-col gap-1 text-sm">
                {#each visible as request (`${request.capability}.${request.name}`)}
                    <li>
                        <button
                            data-qgate={`home/console-request-${request.capability}-${request.name}`}
                            type="button"
                            onclick={() => pick(`${request.capability}.${request.name}`)}
                            class={`w-full rounded-lg px-3 py-2 text-left ${
                                selectedName === `${request.capability}.${request.name}`
                                    ? 'bg-[#1b1b18] text-white'
                                    : 'hover:bg-[#1b1b18]/5'
                            }`}
                        >
                            <span class="font-medium">{request.capability}.{request.name}</span>
                            <span class="ml-2 text-xs opacity-75">{request.method} {request.path}</span>
                        </button>
                    </li>
                {/each}
            </ul>
        {/if}
    </section>

    {#if selected}
        <section data-qgate="home/console-form" class="rounded-lg border border-[#1b1b18]/10 p-6">
            <h2 class="text-sm font-medium">{selected.capability}.{selected.name}</h2>
            {#if selected.description}
                <p class="mt-1 text-sm text-[#706f6c]">{selected.description}</p>
            {/if}
            <p class="mt-2 text-sm text-[#706f6c]">
                <code class="font-medium">{selected.method} {selected.path}</code>
            </p>

            <label class="mt-4 flex flex-col gap-1 text-sm">
                <span class="font-medium">Payload (JSON)</span>
                <textarea
                    data-qgate="home/console-payload"
                    bind:value={payload}
                    rows="6"
                    spellcheck="false"
                    class="rounded-lg border border-[#1b1b18]/20 px-3 py-2 font-mono text-xs"
                ></textarea>
            </label>

            <button
                data-qgate="home/console-send"
                type="button"
                onclick={run}
                disabled={sending}
                class="mt-4 rounded-lg bg-[#1b1b18] px-4 py-2 font-medium text-white disabled:opacity-50"
            >
                {sending ? 'Sending.' : 'Send'}
            </button>
        </section>
    {/if}

    {#if outcome}
        <section data-qgate="home/console-result" class="rounded-lg border border-[#1b1b18]/10 p-6">
            <div class="flex items-center justify-between gap-4">
                <h2 class="text-sm font-medium">
                    Answer
                    <span
                        data-qgate="home/console-status"
                        class={`ml-2 rounded px-2 py-0.5 text-xs text-white ${
                            outcome.status >= 200 && outcome.status < 300 ? 'bg-[#1b1b18]' : 'bg-[#b91c1c]'
                        }`}
                    >
                        {outcome.status === 0 ? 'network' : outcome.status}
                    </span>
                </h2>
                <span data-qgate="home/console-latency" class="text-sm text-[#706f6c]">{outcome.ms} ms</span>
            </div>
            <pre
                data-qgate="home/console-body"
                class="mt-3 max-h-96 overflow-auto rounded-lg bg-[#1b1b18] p-4 font-mono text-xs text-white"
            >{outcome.body}</pre>
        </section>
    {/if}
</main>
