<script lang="ts">
    import { Form } from '@inertiajs/svelte';
    import { Schema } from 'effect';
    import { SettingsProps } from '@/lib/schema';

    let { props }: { props: unknown } = $props();

    const page = $derived(Schema.decodeUnknownSync(SettingsProps)(props));
    const settings = $derived(page.settings ?? []);
</script>

<main class="mx-auto flex min-h-screen max-w-3xl flex-col justify-center gap-8 px-6 text-[#1b1b18]">
    <header>
        <h1 class="font-serif text-4xl">Settings</h1>
        <p class="mt-2 text-sm text-[#706f6c]">
            Every editable Setting lives here and applies as soon as it is
            saved. Boot settings — the address and the port — are not
            editable; they come from the file <code>init</code> wrote.
        </p>
    </header>

    <section class="rounded-lg border border-[#1b1b18]/10 p-6">
        <h2 class="text-sm font-medium">Saved settings</h2>
        {#if settings.length === 0}
            <p class="mt-2 text-sm text-[#706f6c]">None yet.</p>
        {:else}
            <ul class="mt-3 flex flex-col gap-2 text-sm">
                {#each settings as setting (setting.key)}
                    <li class="flex justify-between gap-4">
                        <code class="font-medium">{setting.key}</code>
                        <span class="text-[#706f6c]">{setting.value}</span>
                    </li>
                {/each}
            </ul>
        {/if}
    </section>

    <Form action="/api/settings" method="post" resetOnSuccess={false}>
        {#snippet children({ errors, processing })}
            <div class="flex flex-col gap-4">
                <label class="flex flex-col gap-1 text-sm">
                    <span class="font-medium">Key</span>
                    <input
                        name="key"
                        required
                        class="rounded-lg border border-[#1b1b18]/20 px-3 py-2"
                    />
                </label>

                <label class="flex flex-col gap-1 text-sm">
                    <span class="font-medium">Value</span>
                    <input
                        name="value"
                        required
                        class="rounded-lg border border-[#1b1b18]/20 px-3 py-2"
                    />
                </label>

                {#if errors.key}
                    <p class="text-sm text-[#b91c1c]" role="alert">{errors.key}</p>
                {/if}

                <button
                    type="submit"
                    disabled={processing}
                    class="rounded-lg bg-[#1b1b18] px-4 py-2 font-medium text-white disabled:opacity-50"
                >
                    {processing ? 'Saving.' : 'Save setting'}
                </button>
            </div>
        {/snippet}
    </Form>
</main>
