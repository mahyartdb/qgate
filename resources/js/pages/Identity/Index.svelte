<script lang="ts">
    import { Schema } from 'effect';
    import { GeneratedIdentity, IdentityProps } from '@/lib/schema';
    import Menu from '@/lib/Menu.svelte';

    let { props }: { props: unknown } = $props();

    const page = $derived(Schema.decodeUnknownSync(IdentityProps)(props));
    // `latest` is the flash the page render left; a fetch answer puts the
    // fresh identity here so it survives until the next one.
    const latest = $derived(current ?? page.result ?? page.latest ?? null);

    let generating = $state(false);
    let current = $state<GeneratedIdentity | null>(null);

    // A write needs `application/json` and the CSRF token from the
    // `XSRF-TOKEN` cookie. Identity keeps nothing server-side, so the
    // answer is held here in the page, never re-fetched.
    async function generate() {
        if (generating) {
            return;
        }
        generating = true;
        try {
            const match = document.cookie.match(/(?:^|;\s*)XSRF-TOKEN=([^;]*)/);
            const answer = await fetch('/api/identity/generate', {
                method: 'POST',
                credentials: 'same-origin',
                headers: {
                    'Content-Type': 'application/json',
                    'X-XSRF-TOKEN': match ? decodeURIComponent(match[1]) : '',
                },
                body: '{}',
            });
            if (answer.ok) {
                const body = Schema.decodeUnknownSync(
                    Schema.Struct({
                        first_name: Schema.String,
                        last_name: Schema.String,
                        username: Schema.String,
                        password: Schema.String,
                    }),
                )(await answer.json());
                page.result = GeneratedIdentity.make({
                    firstName: body.first_name,
                    lastName: body.last_name,
                    username: body.username,
                    password: body.password,
                });
                current = page.result;
            }
        } finally {
            generating = false;
        }
    }
</script>

<Menu />

<main class="mx-auto flex min-h-[60vh] max-w-3xl flex-col gap-8 px-6 py-12 text-[#1b1b18]">
    <header>
        <h1 class="font-serif text-4xl">Identity</h1>
        <p class="mt-2 text-sm text-[#706f6c]">
            A name, a username and a password for one signup, made on
            Request. Identity keeps nothing: what you see here is all
            there is, so store it yourself.
        </p>
    </header>

    {#if latest}
        <section data-qgate="identity/latest" class="rounded-lg border border-[#1b1b18]/10 p-6">
            <h2 class="text-sm font-medium">Latest</h2>
            <dl class="mt-3 flex flex-col gap-2 text-sm">
                <div class="flex justify-between gap-4">
                    <dt class="text-[#706f6c]">First name</dt>
                    <dd class="font-medium">{latest.firstName}</dd>
                </div>
                <div class="flex justify-between gap-4">
                    <dt class="text-[#706f6c]">Last name</dt>
                    <dd class="font-medium">{latest.lastName}</dd>
                </div>
                <div class="flex justify-between gap-4">
                    <dt class="text-[#706f6c]">Username</dt>
                    <dd><code class="font-medium">{latest.username}</code></dd>
                </div>
                <div class="flex justify-between gap-4">
                    <dt class="text-[#706f6c]">Password</dt>
                    <dd><code class="font-medium">{latest.password}</code></dd>
                </div>
            </dl>
        </section>
    {/if}

    <button
        data-qgate="identity/generate"
        type="button"
        onclick={generate}
        disabled={generating}
        class="rounded-lg bg-[#1b1b18] px-4 py-2 font-medium text-white disabled:opacity-50"
    >
        {generating ? 'Generating.' : 'Generate one'}
    </button>
</main>
