<script lang="ts">
  import { onMount } from 'svelte';
  import type { SummonPrompt } from '#lib/types.ts';
  import { listSummonPrompts, resetSummonPrompt, saveSummonPrompt } from '#lib/api/client.ts';

  let prompts: SummonPrompt[] = $state([]);
  let drafts: Record<string, string> = $state({});
  let loading = $state(true);
  let busy = $state('');
  let confirmReset = $state('');
  let error = $state('');
  let message = $state('');

  onMount(async () => {
    try {
      prompts = await listSummonPrompts();
      drafts = Object.fromEntries(prompts.map((p) => [p.slot, p.body]));
    } catch (e) {
      error = e instanceof Error ? e.message : 'Failed to load summon prompts';
    }
    loading = false;
  });

  // Only the prompt that was acted on takes the server's text: the others may
  // hold edits that have not been saved yet.
  async function apply(prompt: SummonPrompt, change: () => Promise<void>, done: string) {
    busy = prompt.slot;
    error = '';
    message = '';
    try {
      await change();
      prompts = await listSummonPrompts();
      const fresh = prompts.find((p) => p.slot === prompt.slot);
      if (fresh) drafts[prompt.slot] = fresh.body;
      message = done;
    } catch (e) {
      error = e instanceof Error ? e.message : 'Failed to save';
    }
    busy = '';
    confirmReset = '';
  }
</script>

<div class="card">
  <p class="desc">
    What Paperworld's summons say to the LLM, the image model and the sound model. Saved changes
    apply to the next summon.
  </p>
  {#if error}
    <div class="error" role="alert">{error}</div>
  {/if}
  {#if message}
    <div class="message" role="status">{message}</div>
  {/if}
  {#if loading}
    <div class="muted">Loading…</div>
  {/if}
  {#each prompts as p (p.slot)}
    {@const dirty = drafts[p.slot] !== p.body}
    <section>
      <div class="head">
        <h3>{p.label}</h3>
        <span class="badge" class:custom={p.is_overridden}>
          {p.is_overridden ? 'customised' : 'default'}
        </span>
      </div>
      <p class="desc">{p.description}</p>
      <textarea
        aria-label={p.label}
        rows={['character_sheet', 'picture'].includes(p.slot) ? 24 : 6}
        spellcheck="false"
        bind:value={drafts[p.slot]}></textarea>
      <div class="actions">
        {#if confirmReset === p.slot}
          <span class="muted">Discard your version?</span>
          <button type="button" onclick={() => (confirmReset = '')}>Keep it</button>
          <button
            type="button"
            disabled={busy !== ''}
            onclick={() =>
              apply(p, () => resetSummonPrompt(p.slot), `${p.label} is back to the default.`)}
          >
            Reset
          </button>
        {:else}
          {#if p.is_overridden}
            <button type="button" onclick={() => (confirmReset = p.slot)}>Reset to default</button>
          {/if}
          {#if dirty}
            <button type="button" onclick={() => (drafts[p.slot] = p.body)}>Undo edits</button>
          {/if}
          <button
            type="button"
            class="primary"
            disabled={!dirty || busy !== '' || !drafts[p.slot]?.trim()}
            onclick={() =>
              apply(p, () => saveSummonPrompt(p.slot, drafts[p.slot]), `${p.label} saved.`)}
          >
            {busy === p.slot ? 'Saving…' : 'Save'}
          </button>
        {/if}
      </div>
    </section>
  {/each}
</div>

<style>
  .card {
    background: var(--card);
    border: 1px solid var(--ring);
    border-radius: 16px;
    padding: 24px;
    margin-bottom: 16px;
  }
  section {
    margin-top: 20px;
  }
  .head {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  h3 {
    margin: 0;
    font-size: 16px;
  }
  .desc {
    margin: 4px 0 12px;
    font-size: 13px;
    color: var(--muted);
  }
  .muted {
    font-size: 13px;
    color: var(--muted);
  }
  .badge {
    font-size: 10px;
    text-transform: uppercase;
    letter-spacing: 0.5px;
    padding: 2px 6px;
    border-radius: 6px;
    background: rgba(255, 255, 255, 0.06);
    color: var(--muted);
  }
  .badge.custom {
    background: var(--accent-dim);
    color: var(--accent);
  }
  textarea {
    width: 100%;
    box-sizing: border-box;
    padding: 16px;
    border: 1px solid var(--ring);
    border-radius: 12px;
    background: rgba(0, 0, 0, 0.2);
    color: var(--ink);
    font-family: 'JetBrains Mono', 'Fira Code', monospace;
    font-size: 12px;
    line-height: 1.6;
    resize: vertical;
  }
  :global([data-theme='light']) textarea {
    background: rgba(0, 0, 0, 0.04);
  }
  .actions {
    display: flex;
    justify-content: flex-end;
    align-items: center;
    gap: 8px;
    margin-top: 8px;
    flex-wrap: wrap;
  }
  button {
    padding: 8px 12px;
    border: 1px solid transparent;
    border-radius: 10px;
    background: transparent;
    color: var(--muted);
    font-size: 13px;
    cursor: pointer;
  }
  button:hover {
    color: var(--ink);
  }
  button.primary {
    border-color: var(--accent);
    background: var(--accent-dim);
    color: var(--accent);
    font-weight: 600;
  }
  button:disabled {
    opacity: 0.4;
    cursor: not-allowed;
  }
  .error {
    color: var(--danger);
    font-size: 13px;
  }
  .message {
    color: var(--success);
    font-size: 13px;
  }
</style>
