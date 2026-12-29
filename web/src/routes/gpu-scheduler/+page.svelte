<script lang="ts">
  // Multi-GPU scheduler config — edit each service's VRAM peak / home GPU /
  // candidate cards / who-can-evict-it (named, relational), toggle each GPU
  // on/off, and watch live occupancy (which service is on which card, free
  // budget). Live-editable so tuning the load-bearing peak table never needs a
  // recompile (handoff §8b).
  import { onMount, onDestroy } from 'svelte';
  import { MediaQuery } from 'svelte/reactivity';
  import {
    listGpuCards,
    toggleGpuCard,
    listGpuEngineConfigs,
    upsertGpuEngineConfig,
    getGpuOccupancy,
    type GpuCard,
    type GpuEngineConfig,
    type GpuCardOccupancy
  } from '#lib/api/client.ts';

  let cards = $state<GpuCard[]>([]);
  let engines = $state<GpuEngineConfig[]>([]);
  let occupancy = $state<GpuCardOccupancy[]>([]);
  let loading = $state(true);
  let error = $state('');
  let actionInFlight = $state(false);
  let savedService = $state('');

  const wide = new MediaQuery('min-width: 761px', true);

  // Editable working copies of each engine config, keyed by service.
  let drafts = $state<Record<string, GpuEngineConfig>>({});

  let pollTimer: ReturnType<typeof setInterval> | undefined;

  async function load() {
    error = '';
    try {
      const [c, e, o] = await Promise.all([
        listGpuCards(),
        listGpuEngineConfigs(),
        getGpuOccupancy()
      ]);
      cards = c.cards;
      engines = e.engines;
      occupancy = o.cards;
      // Seed drafts (deep-ish copy so editing doesn't mutate the source list).
      const next: Record<string, GpuEngineConfig> = {};
      for (const cfg of engines) {
        next[cfg.service] = {
          ...cfg,
          candidate_gpus: [...cfg.candidate_gpus],
          evictable_by: [...(cfg.evictable_by ?? [])]
        };
      }
      drafts = next;
    } catch (err) {
      error = err instanceof Error ? err.message : 'failed to load scheduler config';
    }
    loading = false;
  }

  async function refreshOccupancy() {
    try {
      const o = await getGpuOccupancy();
      occupancy = o.cards;
    } catch {
      // Non-fatal — occupancy is informational; keep the last good snapshot.
    }
  }

  onMount(() => {
    load();
    // Live occupancy refresh while the page is open.
    pollTimer = setInterval(refreshOccupancy, 3000);
  });
  onDestroy(() => {
    if (pollTimer) clearInterval(pollTimer);
  });

  async function handleToggleCard(uuid: string, currentlyEnabled: boolean) {
    actionInFlight = true;
    try {
      await toggleGpuCard(uuid, !currentlyEnabled);
      await load();
    } catch (err) {
      error = err instanceof Error ? err.message : `toggle failed for ${uuid}`;
    } finally {
      actionInFlight = false;
    }
  }

  function toggleCandidate(service: string, uuid: string) {
    const d = drafts[service];
    if (!d) return;
    const idx = d.candidate_gpus.indexOf(uuid);
    if (idx >= 0) {
      d.candidate_gpus = d.candidate_gpus.filter((u) => u !== uuid);
    } else {
      d.candidate_gpus = [...d.candidate_gpus, uuid];
    }
  }

  // Named, relational eviction: toggle whether `evictor` may evict `service`
  // (i.e. whether evictor ∈ service.evictable_by). A service never lists itself.
  function toggleEvictor(service: string, evictor: string) {
    const d = drafts[service];
    if (!d) return;
    if (d.evictable_by.includes(evictor)) {
      d.evictable_by = d.evictable_by.filter((s) => s !== evictor);
    } else {
      d.evictable_by = [...d.evictable_by, evictor];
    }
  }

  // The list of services that may appear as evictors (every service except the
  // one being edited). Derived from the loaded config so it stays in sync.
  const allServiceIds = $derived(engines.map((e) => e.service));

  async function saveEngine(service: string) {
    const d = drafts[service];
    if (!d) return;
    actionInFlight = true;
    savedService = '';
    try {
      await upsertGpuEngineConfig(service, {
        peak_mb: d.peak_mb,
        home_gpu: d.home_gpu,
        candidate_gpus: d.candidate_gpus,
        evictable_by: d.evictable_by,
        relocatable: d.relocatable,
        auto_evict: d.auto_evict,
        rules_json: d.rules_json ?? ''
      });
      savedService = service;
      await refreshOccupancy();
      setTimeout(() => {
        if (savedService === service) savedService = '';
      }, 2000);
    } catch (err) {
      error = err instanceof Error ? err.message : `save failed for ${service}`;
    } finally {
      actionInFlight = false;
    }
  }

  const SERVICE_LABELS: Record<string, string> = {
    llm: 'LLM',
    tts: 'TTS (BreezeTTS 2)',
    music: 'Music (ACE-Step)',
    sa3: 'Music (SA3)',
    vision: 'Embeddings (EmbeddingGemma-2)',
    text_embed: 'Text embeddings (jina v5 nano retrieval)',
    stt: 'STT (parakeet)',
    flux: 'Images (FLUX.2)',
    krea2: 'Images (Krea 2)',
    songgen: 'Music: SongGen (LeVo2)',
    ltx: 'Video (LTX, removed)',
    flito: 'Bg removal + 3D (flito)'
  };
  // The gate never unloads these for being idle, whatever auto_evict says: `is_standing` in
  // kob-gpu-gate, and pixal3d in the queue's planner.
  const ALWAYS_LOADED = ['llm', 'text_embed', 'pixal3d'];

  function serviceLabel(name: string): string {
    return SERVICE_LABELS[name] ?? name;
  }
  function cardLabel(uuid: string): string {
    return cards.find((c) => c.uuid === uuid)?.label ?? uuid.slice(0, 12);
  }
  function pct(used: number, total: number): number {
    return total > 0 ? Math.min(100, Math.round((used / total) * 100)) : 0;
  }
</script>

<div class="page">
  <header class="header">
    <div>
      <h1>GPU Scheduler</h1>
      <p class="muted">
        A service goes on a card when its peak fits the free budget. If it doesn't fit, it evicts
        services that list it under "Can be evicted by", or waits. Changes apply live.
      </p>
    </div>
  </header>

  {#if error}
    <div class="card error">{error}</div>
  {/if}

  {#if loading}
    <div class="card muted">Loading…</div>
  {:else}
    <!-- Live occupancy -->
    <div class="card">
      <h3>Live occupancy</h3>
      <div class="cards-grid">
        {#each occupancy as occ (occ.uuid)}
          {const kept = $derived(occ.residents.reduce((sum, r) => sum + (r.kept_mb ?? 0), 0))}
          <div class={['gpu-card', { disabled: !occ.enabled }]}>
            <div class="gpu-head">
              <span class="gpu-name">
                {cardLabel(occ.uuid)}
                {#if occ.fast}<span class="badge">fast</span>{/if}
                {#if !occ.enabled}<span class="badge off">disabled</span>{/if}
              </span>
              <button
                class="btn-sec sm"
                disabled={actionInFlight}
                onclick={() => handleToggleCard(occ.uuid, occ.enabled)}
              >
                {occ.enabled ? 'Disable' : 'Enable'}
              </button>
            </div>
            <div class="bar">
              <div class="bar-fill" style={`width:${pct(occ.used_mb, occ.total_mb)}%`}></div>
              <div class="bar-fill kept" style={`width:${pct(kept, occ.total_mb)}%`}></div>
            </div>
            <div class="gpu-meta">
              {occ.used_mb} / {occ.total_mb} MiB used · {occ.free_mb} MiB free
              {#if occ.measured_free_mb != null}
                · <span class={{ drift: occ.measured_free_mb + kept < occ.free_mb }}>
                  {occ.measured_free_mb} MiB measured free
                </span>
              {/if}
              {#if occ.reserved_mb}
                · {occ.reserved_mb} MiB held by Beefy
              {/if}
            </div>
            <ul class="residents">
              {#each occ.residents as r (r.service)}
                <li>
                  {serviceLabel(r.service)}
                  <span class="muted">
                    ({r.peak_mb} MiB{r.kept_mb ? ` + ${r.kept_mb} while there's room` : ''})
                  </span>
                </li>
              {:else}
                <li class="muted">idle</li>
              {/each}
            </ul>
          </div>
        {/each}
      </div>
    </div>

    <!-- Per-service config -->
    <div class="card">
      <h3>Service placement config</h3>
      <details class="help">
        <summary>What the settings mean</summary>
        <dl>
          <dt>Peak</dt>
          <dd>
            The most VRAM it has been measured using, reserved while it is loaded. What it keeps on
            top while there's room isn't part of it, and goes when another service needs the space.
          </dd>
          <dt>Home GPU</dt>
          <dd>The card it is placed on first.</dd>
          <dt>Candidates</dt>
          <dd>Every card it may be placed on.</dd>
          <dt>Can be evicted by</dt>
          <dd>Services that may push it off its card. With none selected, nothing can.</dd>
          <dt>Relocatable</dt>
          <dd>It may move to another card instead of being unloaded.</dd>
          <dt>Auto evict</dt>
          <dd>
            Unload it once it sits idle and nothing in the queue wants it. Off keeps it loaded until
            a service that may evict it needs the card.
          </dd>
        </dl>
      </details>
      <div class="engines">
        {#each engines as eng (eng.service)}
          {const d = $derived(drafts[eng.service])}
          {#if d}
            <div class="engine-row">
              <div class="engine-name">{serviceLabel(eng.service)}</div>
              <label class="fld peak">
                <span>Peak (MiB)</span>
                <input type="number" min="0" step="100" bind:value={d.peak_mb} />
              </label>
              <label class="fld home">
                <span>Home GPU</span>
                <select bind:value={d.home_gpu}>
                  <option value="">(none)</option>
                  {#each cards as c (c.uuid)}
                    <option value={c.uuid}>{c.label}</option>
                  {/each}
                </select>
              </label>
              <div class="fld candidates">
                <span>Candidates</span>
                <div class="chips">
                  {#each cards as c (c.uuid)}
                    <button
                      type="button"
                      class={['chip', { on: d.candidate_gpus.includes(c.uuid) }]}
                      aria-pressed={d.candidate_gpus.includes(c.uuid)}
                      onclick={() => toggleCandidate(eng.service, c.uuid)}
                    >
                      {c.label}
                    </button>
                  {/each}
                </div>
              </div>
              <details class="evictors" open={wide.current}>
                <summary>
                  Can be evicted by
                  <span class="count">
                    {d.evictable_by.length === 0 ? 'nothing' : d.evictable_by.length}
                  </span>
                </summary>
                <div class="chips">
                  {#each allServiceIds.filter((s) => s !== eng.service) as svc (svc)}
                    <button
                      type="button"
                      class={['chip', { on: d.evictable_by.includes(svc) }]}
                      aria-pressed={d.evictable_by.includes(svc)}
                      onclick={() => toggleEvictor(eng.service, svc)}
                    >
                      {serviceLabel(svc)}
                    </button>
                  {/each}
                </div>
              </details>
              <div class="flags">
                <label class="flag">
                  <input type="checkbox" bind:checked={d.relocatable} />
                  <span>Relocatable</span>
                </label>
                {#if ALWAYS_LOADED.includes(eng.service)}
                  <span class="muted small">Never unloaded when idle</span>
                {:else}
                  <label class="flag">
                    <input type="checkbox" bind:checked={d.auto_evict} />
                    <span>Auto evict</span>
                  </label>
                {/if}
              </div>
              <label class="fld rules">
                <span>Rules (JSON)</span>
                <input type="text" placeholder="(reserved)" bind:value={d.rules_json} />
              </label>
              <button
                class="btn-pri sm save"
                disabled={actionInFlight}
                onclick={() => saveEngine(eng.service)}
              >
                {savedService === eng.service ? 'Saved ✓' : 'Save'}
              </button>
            </div>
          {/if}
        {/each}
      </div>
    </div>
  {/if}
</div>

<style>
  .page {
    max-width: 980px;
    margin: 24px auto;
    padding: 0 16px;
    color: var(--ink);
  }
  .header {
    margin-bottom: 16px;
  }
  .header h1 {
    margin: 0;
    font-size: 22px;
  }
  .muted {
    color: var(--muted);
    font-size: 13px;
    margin: 6px 0 0;
    line-height: 1.5;
  }
  .small {
    font-size: 12px;
  }
  .card {
    background: var(--card);
    border: 1px solid var(--ring);
    border-radius: 16px;
    padding: 20px;
    margin-bottom: 16px;
  }
  .card h3 {
    margin: 0 0 12px;
    font-size: 15px;
  }
  .error {
    border-color: var(--danger);
    color: var(--danger);
  }
  .cards-grid {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(260px, 1fr));
    gap: 14px;
  }
  .gpu-card {
    border: 1px solid var(--ring);
    border-radius: 12px;
    padding: 14px;
  }
  .gpu-card.disabled {
    opacity: 0.6;
  }
  .gpu-head {
    display: flex;
    justify-content: space-between;
    align-items: center;
    gap: 8px;
    margin-bottom: 8px;
  }
  .gpu-name {
    font-weight: 600;
    font-size: 14px;
  }
  .badge {
    font-size: 10px;
    text-transform: uppercase;
    letter-spacing: 0.5px;
    background: var(--bg-2);
    border: 1px solid var(--ring);
    border-radius: 6px;
    padding: 1px 5px;
    margin-left: 6px;
    color: var(--accent);
  }
  .badge.off {
    color: var(--danger);
  }
  .bar {
    display: flex;
    height: 8px;
    border-radius: 6px;
    background: var(--bg-2);
    overflow: hidden;
    margin-bottom: 6px;
  }
  .bar-fill {
    height: 100%;
    background: var(--accent);
  }
  .bar-fill.kept {
    opacity: 0.35;
  }
  .gpu-meta {
    font-size: 12px;
    color: var(--muted);
    margin-bottom: 8px;
  }
  .gpu-meta .drift {
    color: var(--danger);
    font-weight: 600;
  }
  .residents {
    list-style: none;
    margin: 0;
    padding: 0;
    font-size: 13px;
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .engines {
    display: flex;
    flex-direction: column;
    gap: 10px;
  }
  .engine-row {
    display: grid;
    grid-template-columns: 110px minmax(150px, 1fr) minmax(200px, 1.4fr) minmax(130px, 1fr);
    grid-template-areas:
      'name name flags save'
      'peak home cands rules'
      'evict evict evict evict';
    align-items: end;
    gap: 12px;
    padding: 16px 0;
    border-bottom: 1px solid var(--ring);
  }
  .engine-name {
    grid-area: name;
  }
  .peak {
    grid-area: peak;
  }
  .home {
    grid-area: home;
  }
  .candidates {
    grid-area: cands;
  }
  .rules {
    grid-area: rules;
  }
  .evictors {
    grid-area: evict;
  }
  .save {
    grid-area: save;
    justify-self: end;
  }
  .flags {
    grid-area: flags;
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 4px 16px;
  }
  .flags .small {
    margin: 0;
  }
  .flag {
    display: flex;
    align-items: center;
    gap: 6px;
    font-size: 13px;
    color: var(--ink);
    cursor: pointer;
  }
  .engine-row:last-child {
    border-bottom: none;
  }
  .engine-name {
    font-size: 14px;
    font-weight: 500;
    align-self: center;
  }
  .fld {
    display: flex;
    flex-direction: column;
    gap: 4px;
    font-size: 11px;
    color: var(--muted);
  }
  .fld input[type='number'],
  .fld input[type='text'],
  .fld select {
    background: var(--bg-2);
    border: 1px solid var(--ring);
    color: var(--ink);
    border-radius: 6px;
    padding: 5px 8px;
    font-size: 13px;
    width: 100%;
    box-sizing: border-box;
  }
  .chips {
    display: flex;
    flex-wrap: wrap;
    gap: 4px;
  }
  summary {
    cursor: pointer;
    font-size: 12px;
    color: var(--muted);
  }
  .evictors .chips {
    margin-top: 6px;
  }
  .count {
    color: var(--ink);
    font-weight: 600;
  }
  .help dl {
    margin: 8px 0 0;
    font-size: 13px;
    line-height: 1.5;
  }
  .help dt {
    font-weight: 600;
  }
  .help dd {
    margin: 0 0 6px;
    color: var(--muted);
  }
  .chip {
    background: var(--bg-2);
    border: 1px solid var(--ring);
    color: var(--muted);
    border-radius: 6px;
    padding: 4px 8px;
    font-size: 12px;
    cursor: pointer;
  }
  .chip.on {
    color: var(--ink);
    border-color: var(--accent);
    background: color-mix(in srgb, var(--accent) 15%, transparent);
  }
  .btn-sec,
  .btn-pri {
    border-radius: 8px;
    font-size: 13px;
    cursor: pointer;
    white-space: nowrap;
    padding: 6px 14px;
  }
  .btn-sec {
    background: var(--bg-2);
    border: 1px solid var(--ring);
    color: var(--ink);
  }
  .btn-pri {
    background: var(--accent);
    border: 1px solid var(--accent);
    color: var(--bg);
  }
  .sm {
    padding: 4px 10px;
    font-size: 12px;
  }
  .btn-sec:disabled,
  .btn-pri:disabled {
    opacity: 0.5;
    cursor: not-allowed;
  }
  @media (max-width: 760px) {
    .page {
      margin: 12px auto;
      padding: 0 12px;
    }
    .card {
      padding: 14px;
    }
    .engine-row {
      grid-template-columns: minmax(0, 1fr) minmax(0, 1fr);
      grid-template-areas:
        'name name'
        'peak home'
        'cands cands'
        'flags flags'
        'evict evict'
        'rules rules'
        'save save';
      padding: 18px 0;
    }
    .engine-name {
      font-size: 16px;
      font-weight: 600;
    }
    .fld {
      font-size: 13px;
    }
    /* iOS zooms the page when a focused field is under 16px. */
    .fld input[type='number'],
    .fld input[type='text'],
    .fld select {
      font-size: 16px;
      min-height: 44px;
    }
    .chips {
      gap: 8px;
    }
    .chip {
      min-height: 40px;
      padding: 8px 12px;
      font-size: 14px;
    }
    .flag {
      min-height: 44px;
      gap: 10px;
      font-size: 15px;
    }
    .flag input {
      width: 20px;
      height: 20px;
    }
    summary {
      padding: 12px 0;
      font-size: 14px;
    }
    .evictors .chips {
      margin-top: 0;
    }
    .btn-sec,
    .btn-pri {
      min-height: 44px;
      font-size: 15px;
    }
    .save {
      justify-self: stretch;
    }
  }
</style>
