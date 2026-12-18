<script lang="ts">
    import { Form, Link, usePage } from '@inertiajs/svelte';
    import { Schema } from 'effect';
    import { SharedProps } from '@/lib/schema';

    // A page may forward its props, or not: the shared props every page
    // carries arrive either way, because Inertia hands them to the page
    // component as part of `props`.
    let { props, children }: { props?: unknown; children?: import('svelte').Snippet } = $props();

    const shared = $derived(
        Schema.decodeUnknownSync(SharedProps)(props ?? usePage().props),
    );

    const links = $derived([
        { href: '/', label: 'Home' },
        { href: '/console', label: 'Console' },
        { href: '/settings', label: 'Settings' },
        { href: '/log', label: 'Log' },
        ...(shared.capabilities ?? []).map((capability) => ({
            href: capability.href,
            label: capability.title,
        })),
    ]);
</script>

<nav
    data-qgate="home/menu"
    class="mx-auto flex max-w-3xl flex-wrap items-center justify-between gap-6 px-6 pt-8 text-sm text-[#1b1b18]"
>
    <span class="font-serif text-lg">Qgateway</span>
    <div class="flex gap-4">
        {#each links as link (link.href)}
            <Link href={link.href}>{link.label}</Link>
        {/each}
    </div>
    <div class="flex items-center gap-4">
        {#if shared.username}
            <span data-qgate="home/menu-username" class="text-[#706f6c]">{shared.username}</span>
            <Form action="/logout" method="post">
                {#snippet children({ processing })}
                    <button
                        data-qgate="home/menu-logout"
                        type="submit"
                        disabled={processing}
                        class="text-[#b91c1c] disabled:opacity-50"
                    >
                        Log out
                    </button>
                {/snippet}
            </Form>
        {/if}
    </div>
</nav>

{@render children?.()}
