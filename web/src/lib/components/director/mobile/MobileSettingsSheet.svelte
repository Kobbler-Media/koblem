<script lang="ts">
  import { SIZE_TIERS } from '#lib/director/resolution.ts';
  import { H3, H3_FPS, checkCanvas } from '#lib/director/engine.ts';

  // The three settings that change what a phone actually SEES — canvas, frame rate, and what a
  // preview means on this engine — with the hint under each one live. Everything else (LoRAs, steps,
  // the critic) stays in the desktop sheet, which is one row away
  // rather than transcribed narrower and half-complete.
  let {
    sizeSel,
    outW,
    outH,
    previewW,
    previewH,
    onsize,
    onopenfull
  }: {
    sizeSel: string;
    outW: number;
    outH: number;
    previewW: number;
    previewH: number;
    onsize: (key: string) => void;
    onopenfull: () => void;
  } = $props();

  const canvas = $derived(checkCanvas(outW, outH));
</script>

<div class="sheetbody">
  <div class="grp">
    <p class="eye">Engine</p>
    <div class="framestate">
      <span class="fs-ico" aria-hidden="true">⌁</span>
      <span class="fs-tx"><b>{H3.label}</b><span>{outW}×{outH} · {H3_FPS} fps</span></span>
    </div>
    <p class="hint">{H3.blurb}</p>
  </div>

  <div class="grp">
    <p class="eye">Canvas</p>
    <label class="field">
      <span>Size</span>
      <select class="inp" value={sizeSel} onchange={(e) => onsize(e.currentTarget.value)}>
        {#each SIZE_TIERS as t (t.key)}
          <option value={t.key}>{t.w} × {t.h}</option>
        {/each}
        <!-- 🔴 Offered only to DESCRIBE a size the project already has. Choosing it latches the
             custom mode whose W/H inputs live in the desktop sheet, so as a choice it would dirty
             the project, change nothing, and leave the select stuck reading Custom. -->
        {#if sizeSel === 'custom'}<option value="custom">Custom…</option>{/if}
      </select>
    </label>
    {#if sizeSel === 'custom'}
      <p class="hint">
        A custom canvas is entered under all render settings, below — this list holds the tiers the
        engine snaps to.
      </p>
    {/if}
    <!-- The list is bare numbers; the aspect and the reason live down here, where a line can wrap. -->
    <p class={['hint', { bad: !!canvas.error, warn: !canvas.error && !!canvas.warning }]}>
      {canvas.error ??
        canvas.warning ??
        `${SIZE_TIERS.find((t) => t.key === sizeSel)?.label ?? 'Custom'} — ${outW}×${outH}, ${(outW / outH).toFixed(2)}:1.`}
    </p>
    <label class="field">
      <span>Frame rate</span>
      <input class="inp" type="number" value={H3_FPS} disabled />
    </label>
    <p class="hint">
      {H3.label} is defined only at {H3_FPS} fps — its frame grid, temporal VAE and audio latent rate
      are all fixed to it.
    </p>
  </div>

  <div class="grp">
    <p class="eye">Preview render</p>

    <p class="hint">
      A preview holds the full {previewW}×{previewH} canvas and cuts the steps. A smaller canvas is a
      different latent shape, so it draws a different composition and a different music bed — the preview
      is the final one under-converged, not a small version of it.
    </p>
  </div>

  <button class="btn full" type="button" onclick={onopenfull}>All render settings…</button>
  <p class="hint">LoRAs, steps and the dailies critic.</p>
</div>
