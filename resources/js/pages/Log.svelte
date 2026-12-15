<script lang="ts">
    import { Schema } from 'effect';
    import { LogProps } from '@/lib/schema';

    let { props }: { props: unknown } = $props();

    const page = $derived(Schema.decodeUnknownSync(LogProps)(props));
    const actions = $derived(page.actions ?? []);
</script>

<main class="mx-auto flex min-h-screen max-w-3xl flex-col justify-center gap-8 px-6 text-[#1b1b18]">
    <header>
        <h1 class="font-serif text-4xl">Log</h1>
        <p class="mt-2 text-sm text-[#706f6c]">
            What was done on this Qgateway, newest first. A row says what
            was done, never what was in it.
        </p>
    </header>

    <section class="rounded-lg border border-[#1b1b18]/10 p-6">
        {#if actions.length === 0}
            <p class="text-sm text-[#706f6c]">Nothing logged yet.</p>
        {:else}
            <ul class="flex flex-col gap-2 text-sm">
                {#each actions as action (action.at + action.action)}
                    <li class="flex justify-between gap-4">
                        <code class="font-medium">{action.action}</code>
                        <span class="text-[#706f6c]">{action.surface}</span>
                        <span class="text-[#706f6c]">{action.at}</span>
                    </li>
                {/each}
            </ul>
        {/if}
    </section>
</main>
