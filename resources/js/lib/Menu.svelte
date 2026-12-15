<script lang="ts">
    import { Link } from '@inertiajs/svelte';
    import { Schema } from 'effect';
    import { SharedProps } from '@/lib/schema';

    let { props, children }: { props: unknown; children?: import('svelte').Snippet } = $props();

    const shared = $derived(Schema.decodeUnknownSync(SharedProps)(props));

    const links = [
        { href: '/', label: 'Home' },
        { href: '/settings', label: 'Settings' },
        { href: '/log', label: 'Log' },
        ...shared.capabilities.map((capability) => ({
            href: capability.href,
            label: capability.title,
        })),
    ];
</script>

<nav class="mx-auto flex max-w-3xl items-center justify-between gap-6 px-6 pt-8 text-sm text-[#1b1b18]">
    <span class="font-serif text-lg">Qgateway</span>
    <div class="flex gap-4">
        {#each links as link (link.href)}
            <Link href={link.href}>{link.label}</Link>
        {/each}
    </div>
    <span class="text-[#706f6c]">{shared.username ?? ''}</span>
</nav>

{@render children?.()}

