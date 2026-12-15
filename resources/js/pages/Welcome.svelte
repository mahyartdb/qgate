<script lang="ts">
    import type { WelcomeProps } from '@/lib/schema';
    import Menu from '@/lib/Menu.svelte';

    let { props }: { props: WelcomeProps } = $props();
</script>

<Menu />

<main class="mx-auto flex min-h-[60vh] max-w-3xl flex-col justify-center gap-8 px-6 text-[#1b1b18]">
    <header>
        <h1 class="font-serif text-4xl">Qgateway</h1>
        <p class="mt-2 text-sm text-[#706f6c]">
            One program on this machine that owns the shared blocks. Nothing is built here yet.
        </p>
    </header>

    <section class="rounded-lg border border-[#1b1b18]/10 p-6">
        <p class="text-sm text-[#706f6c]">Version</p>
        <p class="text-2xl font-medium">{props.qgateVersion}</p>
    </section>
</main>

