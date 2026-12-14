<script lang="ts">
    import { Form } from '@inertiajs/svelte';
    import { Schema } from 'effect';
    import { LoginProps } from '@/lib/schema';

    let { props }: { props: unknown } = $props();

    const page = $derived(Schema.decodeUnknownSync(LoginProps)(props));
    const status = $derived(page.status ?? '');
</script>

<main class="mx-auto flex min-h-screen max-w-sm flex-col justify-center gap-8 px-6 text-[#1b1b18]">
    <header>
        <h1 class="font-serif text-4xl">Qgateway</h1>
        <p class="mt-2 text-sm text-[#706f6c]">
            Log in with the Username <code>admin</code> and the Setup password that
            <code>qgateway init</code> printed. Forgot it? Run
            <code>qgateway reset-password</code> on this machine.
        </p>
    </header>

    {#if status}
        <p class="text-sm text-[#1b1b18]" role="status">{status}</p>
    {/if}

    <Form action="/login" method="post" resetOnSuccess={false}>
        {#snippet children({ errors, processing })}
            <div class="flex flex-col gap-4">
                <label class="flex flex-col gap-1 text-sm">
                    <span class="font-medium">Username</span>
                    <input
                        name="username"
                        autocomplete="username"
                        required
                        class="rounded-lg border border-[#1b1b18]/20 px-3 py-2"
                    />
                </label>

                <label class="flex flex-col gap-1 text-sm">
                    <span class="font-medium">Password</span>
                    <input
                        type="password"
                        name="password"
                        autocomplete="current-password"
                        required
                        class="rounded-lg border border-[#1b1b18]/20 px-3 py-2"
                    />
                </label>

                {#if errors.username}
                    <p class="text-sm text-[#b91c1c]" role="alert">{errors.username}</p>
                {/if}

                <button
                    type="submit"
                    disabled={processing}
                    class="rounded-lg bg-[#1b1b18] px-4 py-2 font-medium text-white disabled:opacity-50"
                >
                    {processing ? 'Logging in…' : 'Log in'}
                </button>
            </div>
        {/snippet}
    </Form>
</main>
