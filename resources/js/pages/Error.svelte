<script lang="ts">
    import { Schema } from 'effect';
    import { ErrorProps } from '@/lib/schema';

    let { props }: { props: unknown } = $props();

    const error = $derived(Schema.decodeUnknownSync(ErrorProps)(props).error);
</script>

<div class="flex min-h-screen items-center justify-center bg-white px-6 text-[#1b1b18]">
    <main class="flex items-center gap-4 text-[#706f6c]">
        <span class="border-r border-[#1b1b18]/10 pr-4 text-lg font-medium text-[#1b1b18]">
            {error.status}
        </span>
        <p class="text-sm">{error.message}</p>
    </main>
</div>
