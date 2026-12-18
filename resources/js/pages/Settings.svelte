<script lang="ts">
    import { router } from '@inertiajs/svelte';
    import { onMount } from 'svelte';
    import { Schema } from 'effect';
    import { apiFetch, readError } from '@/lib/api';
    import { ClientKey, SettingsProps } from '@/lib/schema';
    import Menu from '@/lib/Menu.svelte';

    let { props }: { props: unknown } = $props();

    const page = $derived(Schema.decodeUnknownSync(SettingsProps)(props));
    const settings = $derived(page.settings ?? []);
    const requireKey = $derived(
        page.require_key ?? settings.find((setting) => setting.key === 'home.require_key')?.value === 'true',
    );
    const retentionDays = $derived.by(() => {
        if (page.retention_days !== undefined && page.retention_days !== null) {
            return page.retention_days;
        }
        const raw = settings.find((setting) => setting.key === 'home.retention_days')?.value;
        const parsed = raw ? Number.parseInt(raw, 10) : Number.NaN;
        return Number.isFinite(parsed) ? parsed : null;
    });

    let fetchedClientKeys = $state<ClientKey[]>([]);
    const clientKeys = $derived(page.client_keys ?? fetchedClientKeys);

    let retentionInput = $state('');
    let lastSyncedRetention: number | null = null;
    $effect(() => {
        if (retentionDays !== lastSyncedRetention) {
            lastSyncedRetention = retentionDays;
            retentionInput = retentionDays !== null ? String(retentionDays) : '';
        }
    });

    // Generic setting form state
    let settingKey = $state('');
    let settingValue = $state('');
    let savingSetting = $state(false);

    // Client key create state
    let newClientKeyName = $state('');
    let creatingClientKey = $state(false);
    let plaintextClientKey = $state('');

    // Password change form state
    let currentPassword = $state('');
    let newPassword = $state('');
    let newPasswordConfirmation = $state('');
    let changingPassword = $state(false);

    let errorMessage = $state('');
    let statusMessage = $state('');

    onMount(async () => {
        try {
            const answer = await apiFetch('/api/client-keys', 'GET');
            if (answer.ok) {
                fetchedClientKeys = Schema.decodeUnknownSync(Schema.Array(ClientKey))(await answer.json());
            }
        } catch {
            // Keep whatever props provided if client-keys endpoint is unavailable.
        }
    });

    async function saveSetting(key: string, value: string): Promise<boolean> {
        errorMessage = '';
        statusMessage = '';
        try {
            const answer = await apiFetch('/api/settings', 'POST', { key, value });
            if (!answer.ok) {
                errorMessage = await readError(answer);
                return false;
            }
            statusMessage = `Saved ${key}.`;
            router.reload();
            return true;
        } catch (error) {
            errorMessage = error instanceof Error ? error.message : String(error);
            return false;
        }
    }

    async function toggleRequireKey(event: Event) {
        const checked = (event.currentTarget as HTMLInputElement).checked;
        await saveSetting('home.require_key', checked ? 'true' : 'false');
    }

    async function saveRetention(event: SubmitEvent) {
        event.preventDefault();
        if (savingSetting) {
            return;
        }
        savingSetting = true;
        try {
            await saveSetting('home.retention_days', retentionInput.trim());
        } finally {
            savingSetting = false;
        }
    }

    async function submitSetting(event: SubmitEvent) {
        event.preventDefault();
        if (savingSetting) {
            return;
        }
        savingSetting = true;
        try {
            const ok = await saveSetting(settingKey.trim(), settingValue);
            if (ok) {
                settingKey = '';
                settingValue = '';
            }
        } finally {
            savingSetting = false;
        }
    }

    async function createClientKey(event: SubmitEvent) {
        event.preventDefault();
        if (creatingClientKey) {
            return;
        }
        errorMessage = '';
        statusMessage = '';
        creatingClientKey = true;
        try {
            const answer = await apiFetch('/api/client-keys', 'POST', { name: newClientKeyName.trim() });
            if (!answer.ok) {
                errorMessage = await readError(answer);
                return;
            }
            const body = Schema.decodeUnknownSync(
                Schema.Struct({
                    key: Schema.String,
                    data: Schema.optional(ClientKey),
                }),
            )(await answer.json());
            plaintextClientKey = body.key;
            if (body.data) {
                const created = body.data;
                fetchedClientKeys = [created, ...fetchedClientKeys.filter((item) => item.id !== created.id)];
            }
            newClientKeyName = '';
            statusMessage = 'Client Key created.';
            router.reload();
        } catch (error) {
            errorMessage = error instanceof Error ? error.message : String(error);
        } finally {
            creatingClientKey = false;
        }
    }

    async function deleteClientKey(key: { id: number; name: string }) {
        errorMessage = '';
        statusMessage = '';
        try {
            const answer = await apiFetch(`/api/client-keys/${key.id}`, 'DELETE');
            if (!answer.ok) {
                errorMessage = await readError(answer);
                return;
            }
            fetchedClientKeys = fetchedClientKeys.filter((item) => item.id !== key.id);
            statusMessage = `Deleted Client Key ${key.name}.`;
            router.reload();
        } catch (error) {
            errorMessage = error instanceof Error ? error.message : String(error);
        }
    }

    async function changePassword(event: SubmitEvent) {
        event.preventDefault();
        if (changingPassword) {
            return;
        }
        errorMessage = '';
        statusMessage = '';
        changingPassword = true;
        try {
            const answer = await apiFetch('/settings/password', 'POST', {
                current_password: currentPassword,
                new_password: newPassword,
                new_password_confirmation: newPasswordConfirmation,
            });
            if (!answer.ok) {
                errorMessage = await readError(answer);
                return;
            }
            currentPassword = '';
            newPassword = '';
            newPasswordConfirmation = '';
            statusMessage = 'Password updated.';
            router.reload();
        } catch (error) {
            errorMessage = error instanceof Error ? error.message : String(error);
        } finally {
            changingPassword = false;
        }
    }
</script>

<Menu />

<main class="mx-auto flex min-h-[60vh] max-w-3xl flex-col gap-8 px-6 py-12 text-[#1b1b18]">
    <header>
        <h1 class="font-serif text-4xl">Settings</h1>
        <p class="mt-2 text-sm text-[#706f6c]">
            Every editable Setting lives here and applies as soon as it is
            saved. Boot settings — the address and the port — are not
            editable; they come from the file <code>init</code> wrote, and
            changing them means editing it and restarting the Host.
        </p>
    </header>

    {#if errorMessage}
        <p class="rounded-lg border border-[#b91c1c]/40 bg-[#b91c1c]/5 p-4 text-sm text-[#b91c1c]" role="alert">
            {errorMessage}
        </p>
    {/if}

    {#if statusMessage}
        <p class="text-sm text-[#1b1b18]" role="status">{statusMessage}</p>
    {/if}

    <section data-qgate="home/settings-restart-note" class="rounded-lg border border-[#1b1b18]/10 p-6">
        <h2 class="text-sm font-medium">Settings about the whole Host</h2>
        <p class="mt-2 text-sm text-[#706f6c]">
            <code>port</code> and <code>bind</code> are read when the Host
            starts. A change to them waits for the next restart; every other
            Setting here applies at once, in this same process.
        </p>
    </section>

    <section data-qgate="home/settings-host" class="rounded-lg border border-[#1b1b18]/10 p-6">
        <h2 class="text-sm font-medium">Host settings</h2>
        <div class="mt-3 flex flex-col gap-4 text-sm">
            <label class="flex items-center justify-between gap-4">
                <span>
                    <span class="font-medium">Require a Key locally</span>
                    <span class="block text-[#706f6c]">
                        Off, a program on this machine may send Requests without one. The Guard stops browsers either way.
                    </span>
                </span>
                <input
                    data-qgate="home/settings-require-key"
                    type="checkbox"
                    checked={requireKey}
                    onchange={toggleRequireKey}
                    class="size-4"
                />
            </label>

            <form onsubmit={saveRetention} class="flex items-end justify-between gap-4">
                <label for="home-settings-retention-days" class="flex flex-1 flex-col gap-1">
                    <span class="font-medium">Log retention (days)</span>
                    <span class="text-[#706f6c]">
                        Rows older than this leave the Log. Empty keeps everything.
                    </span>
                </label>
                <div class="flex items-center gap-2">
                    <input
                        id="home-settings-retention-days"
                        data-qgate="home/settings-retention-days"
                        type="number"
                        min="1"
                        bind:value={retentionInput}
                        class="w-24 rounded-lg border border-[#1b1b18]/20 px-3 py-2"
                    />
                    <button
                        data-qgate="home/settings-retention-save"
                        type="submit"
                        disabled={savingSetting}
                        class="rounded-lg border border-[#1b1b18]/20 px-3 py-2 font-medium disabled:opacity-50"
                    >
                        Save
                    </button>
                </div>
            </form>
        </div>
    </section>

    <section data-qgate="home/client-keys" class="rounded-lg border border-[#1b1b18]/10 p-6">
        <h2 class="text-sm font-medium">Client Keys</h2>
        <p class="mt-1 text-sm text-[#706f6c]">
            Programs send a Client Key in <code>X-Qgateway-Key</code> or <code>Authorization: Bearer qgc_…</code>.
        </p>

        {#if plaintextClientKey}
            <div
                data-qgate="home/client-keys-plaintext"
                class="mt-3 rounded-lg border border-[#b91c1c]/40 bg-[#b91c1c]/5 p-4 text-sm text-[#b91c1c]"
                role="status"
            >
                <p class="font-medium">Copy this Client Key now — it will not be shown again:</p>
                <p class="mt-1 font-mono break-all">{plaintextClientKey}</p>
            </div>
        {/if}

        {#if clientKeys.length === 0}
            <p class="mt-3 text-sm text-[#706f6c]">None yet.</p>
        {:else}
            <ul class="mt-3 flex flex-col gap-3 text-sm">
                {#each clientKeys as key (key.id)}
                    <li
                        data-qgate={`home/client-keys-${key.id}`}
                        class="flex items-center justify-between gap-4 rounded-lg border border-[#1b1b18]/10 p-3"
                    >
                        <div class="flex flex-col gap-0.5">
                            <span class="font-medium">{key.name}</span>
                            <code class="text-[#706f6c]">{key.prefix}…</code>
                        </div>
                        <button
                            data-qgate={`home/client-keys-${key.id}-delete`}
                            type="button"
                            onclick={() => deleteClientKey(key)}
                            class="text-[#b91c1c] underline underline-offset-4"
                        >
                            Delete
                        </button>
                    </li>
                {/each}
            </ul>
        {/if}

        <form onsubmit={createClientKey} class="mt-4 flex flex-wrap items-end gap-3">
            <label class="flex flex-1 flex-col gap-1 text-sm">
                <span class="font-medium">New Client Key name</span>
                <input
                    data-qgate="home/client-keys-name"
                    bind:value={newClientKeyName}
                    name="name"
                    required
                    placeholder="local-cli"
                    class="rounded-lg border border-[#1b1b18]/20 px-3 py-2"
                />
            </label>
            <button
                data-qgate="home/client-keys-submit"
                type="submit"
                disabled={creatingClientKey}
                class="rounded-lg bg-[#1b1b18] px-4 py-2 font-medium text-white disabled:opacity-50"
            >
                {creatingClientKey ? 'Creating.' : 'Create key'}
            </button>
        </form>
    </section>

    <form
        data-qgate="home/password-form"
        onsubmit={changePassword}
        class="flex flex-col gap-4 rounded-lg border border-[#1b1b18]/10 p-6"
    >
        <h2 class="text-sm font-medium">Change Password</h2>
        <p class="text-sm text-[#706f6c]">
            Re-wraps the vault data key under your new Password so every sealed Credential stays readable.
        </p>

        <label class="flex flex-col gap-1 text-sm">
            <span class="font-medium">Current password</span>
            <input
                data-qgate="home/password-current"
                bind:value={currentPassword}
                name="current_password"
                type="password"
                required
                autocomplete="current-password"
                class="rounded-lg border border-[#1b1b18]/20 px-3 py-2"
            />
        </label>

        <label class="flex flex-col gap-1 text-sm">
            <span class="font-medium">New password</span>
            <input
                data-qgate="home/password-new"
                bind:value={newPassword}
                name="new_password"
                type="password"
                required
                minlength="8"
                autocomplete="new-password"
                class="rounded-lg border border-[#1b1b18]/20 px-3 py-2"
            />
        </label>

        <label class="flex flex-col gap-1 text-sm">
            <span class="font-medium">Confirm new password</span>
            <input
                data-qgate="home/password-confirmation"
                bind:value={newPasswordConfirmation}
                name="new_password_confirmation"
                type="password"
                required
                minlength="8"
                autocomplete="new-password"
                class="rounded-lg border border-[#1b1b18]/20 px-3 py-2"
            />
        </label>

        <button
            data-qgate="home/password-submit"
            type="submit"
            disabled={changingPassword}
            class="rounded-lg bg-[#1b1b18] px-4 py-2 font-medium text-white disabled:opacity-50"
        >
            {changingPassword ? 'Updating.' : 'Update password'}
        </button>
    </form>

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

    <form onsubmit={submitSetting} class="flex flex-col gap-4 rounded-lg border border-[#1b1b18]/10 p-6">
        <h2 class="text-sm font-medium">Set a setting</h2>
        <label class="flex flex-col gap-1 text-sm">
            <span class="font-medium">Key</span>
            <input
                data-qgate="home/settings-key"
                bind:value={settingKey}
                name="key"
                required
                class="rounded-lg border border-[#1b1b18]/20 px-3 py-2"
            />
        </label>

        <label class="flex flex-col gap-1 text-sm">
            <span class="font-medium">Value</span>
            <input
                data-qgate="home/settings-value"
                bind:value={settingValue}
                name="value"
                required
                class="rounded-lg border border-[#1b1b18]/20 px-3 py-2"
            />
        </label>

        <button
            data-qgate="home/settings-save"
            type="submit"
            disabled={savingSetting}
            class="rounded-lg bg-[#1b1b18] px-4 py-2 font-medium text-white disabled:opacity-50"
        >
            {savingSetting ? 'Saving.' : 'Save setting'}
        </button>
    </form>
</main>
