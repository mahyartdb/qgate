<script lang="ts">
    import { Link, usePage } from '@inertiajs/svelte';
    import { Schema } from 'effect';
    import { SharedProps, WelcomeProps } from '@/lib/schema';
    import Menu from '@/lib/Menu.svelte';

    let { props }: { props: unknown } = $props();

    const page = $derived(Schema.decodeUnknownSync(WelcomeProps)(props));
    const shared = $derived(Schema.decodeUnknownSync(SharedProps)(usePage().props));

    const quickLinks = [
        { href: '/console', label: 'Console' },
        { href: '/settings', label: 'Settings' },
        { href: '/log', label: 'Log' },
    ];
</script>

<Menu />

<main class="mx-auto flex min-h-[60vh] max-w-3xl flex-col gap-8 px-6 py-12 text-[#1b1b18]">
    <header>
        <h1 class="font-serif text-4xl">Qgateway</h1>
        <p class="mt-2 text-sm text-[#706f6c]">
            One program on this machine that owns the shared blocks: the LLM
            address, the Mailbox, the Proxies and the Relays your programs
            would each otherwise carry themselves.
        </p>
    </header>

    <section data-qgate="home/version" class="rounded-lg border border-[#1b1b18]/10 p-6">
        <p class="text-sm text-[#706f6c]">Version</p>
        <p class="text-2xl font-medium">{page.qgateVersion}</p>
    </section>

    <section data-qgate="home/quick-links" class="rounded-lg border border-[#1b1b18]/10 p-6">
        <h2 class="text-sm font-medium">Quick links</h2>
        <div class="mt-3 flex flex-wrap gap-4 text-sm">
            {#each quickLinks as link (link.href)}
                <Link class="underline decoration-[#706f6c]/40 underline-offset-4" href={link.href}>
                    {link.label}
                </Link>
            {/each}
        </div>
    </section>

    <section data-qgate="home/capabilities" class="rounded-lg border border-[#1b1b18]/10 p-6">
        <h2 class="text-sm font-medium">Capabilities</h2>
        {#if (shared.capabilities ?? []).length === 0}
            <p class="mt-2 text-sm text-[#706f6c]">None registered yet.</p>
        {:else}
            <ul class="mt-3 flex flex-col gap-2 text-sm">
                {#each shared.capabilities ?? [] as capability (capability.href)}
                    <li class="flex justify-between gap-4">
                        <Link class="font-medium underline decoration-[#706f6c]/40 underline-offset-4" href={capability.href}>
                            {capability.title}
                        </Link>
                        <span class="text-[#706f6c]">{capability.href}</span>
                    </li>
                {/each}
            </ul>
        {/if}
    </section>
</main>
