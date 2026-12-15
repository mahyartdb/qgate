<script lang="ts">
    import { Form } from '@inertiajs/svelte';
    import { Schema } from 'effect';
    import { IdentityProps } from '@/lib/schema';

    let { props }: { props: unknown } = $props();

    const page = $derived(Schema.decodeUnknownSync(IdentityProps)(props));
    const latest = $derived(page.latest ?? null);
</script>

<main class="mx-auto flex min-h-[60vh] max-w-3xl flex-col justify-center gap-8 px-6 text-[#1b1b18]">
    <header>
        <h1 class="font-serif text-4xl">Identity</h1>
        <p class="mt-2 text-sm text-[#706f6c]">
            A name, a username and a password for one signup, made on
            Request. Identity keeps nothing: what you see here is all
            there is, so store it yourself.
        </p>
    </header>

    {#if latest}
        <section class="rounded-lg border border-[#1b1b18]/10 p-6">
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

    <Form action="/api/identity/generate" method="post" resetOnSuccess={false}>
        {#snippet children({ processing })}
            <button
                type="submit"
                disabled={processing}
                class="rounded-lg bg-[#1b1b18] px-4 py-2 font-medium text-white disabled:opacity-50"
            >
                {processing ? 'Generating.' : 'Generate one'}
            </button>
        {/snippet}
    </Form>
</main>
