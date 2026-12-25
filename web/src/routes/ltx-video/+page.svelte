<script lang="ts">
  import { onMount } from 'svelte';
  import GenerationHistory from '#lib/components/GenerationHistory.svelte';
  import UpscalePanel from '#lib/components/video/UpscalePanel.svelte';

  // Director hands a take over by deep-linking `?project=…&take=…`, so the panel can be mounted
  // already pointing at it.
  let take = $state<{ project: string; tier: string; shot: string; variant: string } | null>(null);

  onMount(() => {
    const q = new URLSearchParams(window.location.search);
    take = {
      project: q.get('project') ?? '',
      tier: q.get('tier') ?? '',
      shot: q.get('shot') ?? '',
      variant: q.get('variant') ?? ''
    };
  });
</script>

<div class="page-container">
  <div class="section-header">
    <h2>Video</h2>
  </div>

  {#if take}
    <UpscalePanel {...take} />
  {/if}

  <GenerationHistory service="ltx25" title="Earlier LTX renders" />
</div>
