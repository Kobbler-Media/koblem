<script lang="ts">
  import type { DirectorTake } from '#lib/api/client.ts';

  // Every retake — yours or the critic's — is kept as its own take, so this is where the choice
  // actually gets made. Picking one re-derives the stitched cut from the selections.
  let {
    takesTier = $bindable(),
    takes,
    takeUrls,
    takesBusy,
    criticNote,
    onload,
    onpick,
    onreview
  }: {
    takesTier: 'final' | 'proxy';
    takes: DirectorTake[];
    takeUrls: string[];
    takesBusy: boolean;
    criticNote: string;
    onload: () => void;
    onpick: (variant: number) => void;
    onreview: (autoRetake: boolean) => void;
  } = $props();
</script>

<!-- Takes. Every retake (yours or the critic's) is kept, so this is where the choice
     actually gets made. Picking one re-derives the stitched cut from the selections. -->
<div class="detail-block">
  <div class="lbl-row">
    <span>Takes</span>
    <span class="tl-meta">
      <select class="inp sm" bind:value={takesTier} onchange={onload}>
        <option value="final">final</option>
        <option value="proxy">proxy</option>
      </select>
    </span>
  </div>
  <div class="inline-row">
    <button class="btn sm" onclick={onload} disabled={takesBusy}>
      {takesBusy ? 'Loading…' : 'Show takes'}
    </button>
    <button
      class="btn sm"
      title="Gemma watches the rendered frames and judges them against each shot's prompt"
      onclick={() => onreview(false)}
    >
      Dailies review
    </button>
    <button
      class="btn sm"
      title="Judge, and re-roll failed shots as NEW takes (spends GPU time; nothing is overwritten)"
      onclick={() => onreview(true)}
    >
      Review + re-roll
    </button>
  </div>
  {#if criticNote}
    <p class="hint" style="margin-top:6px">{criticNote}</p>
  {/if}
  {#each takes as take, ti (take.variant)}
    <div class={['take-row', { chosen: take.selected }]}>
      {#if takeUrls[ti]}
        <video
          class="take-vid"
          src={takeUrls[ti]}
          muted
          loop
          playsinline
          onmouseenter={(e) => e.currentTarget.play()}
          onmouseleave={(e) => e.currentTarget.pause()}
        ></video>
      {:else}
        <div class="take-vid"></div>
      {/if}
      <div class="take-body">
        <span class="take-head">
          <!-- Numbered by POSITION, not by `variant`: a variant is a stable id (it is
               in the take's URL) and a full run that replaces the tier continues the
               count, so the raw number drifts away from what is on screen. -->
          take {ti + 1}{take.selected ? ' · in the cut' : ''}
          {#if take.seed != null && take.seed >= 0}
            <span class="tl-meta">seed {take.seed}</span>
          {/if}
        </span>
        {#if take.critic}
          <span class={['take-verdict', { fail: take.critic.verdict === 'fail' }]}>
            {take.critic.verdict} · {take.critic.score.toFixed(2)}
          </span>
          {#if take.critic.note}
            <span class="hint">{take.critic.note}</span>
          {/if}
          {#if take.critic.beats?.length}
            <span class="hint">
              beats: {take.critic.beats
                .map((b) => `${b.happened ? '✓' : '✕'} ${b.text}`)
                .join(' · ')}
            </span>
          {/if}
        {:else}
          <span class="hint">not judged</span>
        {/if}
      </div>
      <div class="take-actions">
        {#if !take.selected}
          <button class="btn sm" disabled={takesBusy} onclick={() => onpick(take.variant)}>
            Use
          </button>
        {/if}
      </div>
    </div>
  {/each}
  {#if takes.length === 0 && !takesBusy}
    <p class="hint">
      No takes loaded. Every retake of this shot is kept as a separate take — nothing overwrites
      anything.
    </p>
  {/if}
</div>
