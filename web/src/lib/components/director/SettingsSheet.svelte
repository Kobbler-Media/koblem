<script lang="ts">
  import {
    H3,
    H3_FPS,
    UNAVAILABLE,
    capitalise,
    checkCanvas,
    reachableMaxFrames
  } from '#lib/director/engine.ts';
  import { H3_MAX_SECONDS } from '#lib/director/h3-generations.ts';
  import H3RenderKnobs from './H3RenderKnobs.svelte';
  import type { H3Props } from '#lib/api/client.ts';

  // The project's render settings. Every field writes straight back into the editor's own state
  // through `bind:` — these values ARE the saved document.
  let {
    shotSeconds = $bindable(),
    critiqueEnabled = $bindable(),
    critiqueAutoRetake = $bindable(),
    critiqueThreshold = $bindable(),
    critiqueMaxRetakes = $bindable(),
    width = $bindable(),
    height = $bindable(),
    proxySteps = $bindable(),
    h3Preview = $bindable(),
    h3Loras = $bindable(),
    h3LoraMultipliers = $bindable(),
    h3Steps = $bindable(),
    h3Props,
    onchange,
    onclose
  }: {
    shotSeconds: number;
    critiqueEnabled: boolean;
    critiqueAutoRetake: boolean;
    critiqueThreshold: number;
    critiqueMaxRetakes: number;
    width: number;
    height: number;
    proxySteps: number;
    /**
     * Ask the engine for in-flight preview frames while it denoises.
     *
     * 🔴 **Default OFF, and the default is the decision.** `generate_preview` decodes latents
     * through the RGB-factor path on every emission, and that cost is UNMEASURED against steps that
     * already run 43–50 s at production shape. An unmeasured per-emission cost must not be levied
     * silently on a production render, so it is opt-in per project rather than on by default with
     * an escape hatch.
     */
    h3Preview: boolean;
    /**
     * The LoRAs and step count every {@link EngineVocab.renderUnit} inherits.
     *
     * 🔴 Bare engine filenames. H3's only identifier for an adapter is its filename inside the
     * shim's `minimax_h3/` LoRA directory — no path, no id, no metadata.
     *
     * 🔴 A DEFAULT. `compile.ts` writes these into any generation that named none of its own; a
     * generation that did keeps what it has. Nothing here is on the wire as a project field — the
     * H3 request has no project level at all.
     */
    h3Loras: string[];
    h3LoraMultipliers: number[];
    h3Steps: number | undefined;
    /** `GET /api/v1/minimax-h3/props`. `null` until fetched, or when H3 is unconfigured. */
    h3Props: H3Props | null;
    onchange: () => void;
    onclose: () => void;
  } = $props();

  /** What the engine calls its units — see `EngineVocab`. Display only. */
  const v = H3.vocab;
  /**
   * The two canvas rules, kept apart because they are different in kind and the old single note
   * conflated them under *"The render will be refused."*
   *
   * - `.error` — off the ×32 grid. **Model law**, and it really is refused. Reported rather than
   *   snapped: 720 and 1080 are the numbers people type and BOTH are illegal on H3, so the
   *   message has to explain and offer the neighbours.
   * - `.warning` — over the area 1344×768 was measured at. **Advisory.** `diffusers` calls that
   *   figure a *"soft area cap"* and no config in the weights tree carries a max resolution; it
   *   was a 400 until 2026-08-07, and the price was that true 16:9 at 768p (1376×768, 2.4% over)
   *   could not be rendered at all.
   */
  const canvasCheck = $derived(checkCanvas(width, height));

  // ── H3 project LoRAs ────────────────────────────────────────────────────────────────────────
  //
  // 🔴 The rules, the turbo shortcut and the four-rule name validator all live in `H3RenderKnobs`
  // now, and this sheet renders that component at `scope="project"`. They used to be written out
  // here AND in `H3PromptComposer`, ~110 lines apiece, and the two copies of `loraProblem` had
  // already drifted: this one never mentioned the nested-subdirectory case, so the project sheet
  // said "not on the engine" about a file that was visibly on the engine.
  //
  // Only the listing is still read here, for the summary line and to pass down.
  const h3LoraListing = $derived(h3Props?.loras ?? null);

  /** The preset currently matched, or `custom`. Latched so an explicit Custom choice sticks. */
  let h3SizeCustom = $state(false);
  const h3SizeSel = $derived(
    h3SizeCustom
      ? 'custom'
      : (H3.canvasPresets.find((p) => p.w === width && p.h === height)?.label ?? 'custom')
  );
  const engineUnavailable = $derived.by(() => {
    if (h3Props && !h3Props.configured) {
      return 'The MiniMax-H3 service URL is not set — add it under Settings → GPU services before rendering this project.';
    }

    return null;
  });

  /**
   * Two different ceilings, and both are worth showing.
   *
   * The spec cap never changes; what THIS box will currently run is a function of VRAM, the loaded
   * checkpoint and whatever reachability work has landed, and the shim answers it at
   * `/h3/v1/capabilities`. Showing only the spec cap invites a 15s render on a box that tops out
   * lower; showing only the reachable one hides that the timeline is being constrained by this
   * machine rather than by the model.
   */
  const reachable = $derived(reachableMaxFrames(h3Props));
  const frameCeilingNote = $derived.by(() => {
    const spec = `${H3.maxFrames} frames (${(H3.maxFrames / H3_FPS).toFixed(2)}s)`;
    if (reachable === null) {
      return `A ${v.renderUnit} renders up to ${spec}. This box has not reported what it can currently reach — ask the engine (Settings → GPU services) if a long ${v.renderUnit} fails.`;
    }
    if (reachable >= H3.maxFrames) {
      return `A ${v.renderUnit} renders up to ${spec}, and this box currently reaches all of it.`;
    }
    return `The model allows ${spec}, but this box currently reaches only ${reachable} frames (${(reachable / H3_FPS).toFixed(2)}s) — longer ${v.renderUnitPlural} will be refused here.`;
  });
</script>

<div class="overlay" role="presentation" onclick={(e) => e.target === e.currentTarget && onclose()}>
  <div class="sheet">
    <div class="sheet-h">
      <h3>Settings</h3>
      <button class="btn icon-only ghost" onclick={onclose}>✕</button>
    </div>
    <div class="sheet-body">
      <div class="group-label">Engine</div>
      <div class="field">
        <span>{H3.label}</span>
        <p class="hint" style="margin-top:4px">{H3.blurb}</p>
      </div>
      {#if engineUnavailable}
        <p class="hint err" style="margin:4px 0 0">{engineUnavailable}</p>
      {/if}

      <div class="group-label">Timing</div>
      <div class="rowgrid">
        <label class="field">
          <span>{capitalise(v.subUnit)} length (s)</span><input
            class="inp"
            type="number"
            min="1"
            max={H3_MAX_SECONDS}
            step="0.5"
            bind:value={shotSeconds}
            oninput={onchange}
          />
        </label>

        <label class="field">
          <span>FPS</span><input class="inp" type="number" value="24" disabled />
          <p class="hint" style="margin-top:4px">{UNAVAILABLE.variableFps}</p>
        </label>
      </div>

      <p class="hint" style="margin:4px 0 0">
        A <b>{v.renderUnit}</b> here is up to {H3_MAX_SECONDS.toFixed(2)}s and its prompt can name
        several <b>{v.subUnitPlural}</b> — timed moments the model renders the transitions between
        itself, so a cut inside one {v.renderUnit} is free while a cut between two is a seam. It is also
        the delivery unit and the retake unit.
      </p>
      {#if frameCeilingNote}
        <p class="hint" style="margin:4px 0 0">{frameCeilingNote}</p>
      {/if}

      <!-- 🔴 These two knobs are ONE decision and are drawn together for that reason. The turbo LoRA
           does not lower `steps` and is not free — it costs ~5%/step to carry — so loading it and
           leaving the count at 20 buys nothing at all. 8 steps WITH it against 20 without is −39%
           wall at the same 6528 MiB peak (measured 2026-08-07); that is the whole feature, and a UI
           that let you set one without seeing the other is how you collect the tax and not the win. -->
      <details class="field" open={h3Loras.length > 0 || h3Steps !== undefined}>
        <summary>
          {capitalise(v.renderUnitPlural)} render with ({h3Loras.length
            ? `${h3Loras.length} LoRA${h3Loras.length === 1 ? '' : 's'}`
            : 'no LoRAs'}, {h3Steps !== undefined
            ? `${h3Steps} steps`
            : "the engine's own step count"})
        </summary>
        <p class="hint" style="margin:4px 0 8px">
          The default for every {v.renderUnit} in this project. A {v.renderUnit} that names its own LoRAs
          on its {v.renderUnit} details tab keeps them — this fills in the ones that have not.
        </p>
        <!-- 🔴 The SAME component the per-shot override uses, at `scope="project"`. It was ~110
               lines here and ~110 in `H3PromptComposer`, with the four-rule `loraProblem` validator
               written out twice — and the two wordings had already drifted on the nested-directory
               case. `scope` is what decides whether an empty field means "the engine's default" or
               "inherit"; no canvas is passed, because the project's canvas belongs with the other
               size settings below rather than duplicated here. -->
        <H3RenderKnobs
          scope="project"
          vocab={v}
          loras={h3Loras}
          multipliers={h3LoraMultipliers}
          steps={h3Steps}
          catalogue={h3LoraListing}
          onloras={(names, mults) => {
            h3Loras = names;
            h3LoraMultipliers = mults;
            onchange();
          }}
          onsteps={(n) => {
            h3Steps = n;
            onchange();
          }}
        />
      </details>

      <div class="group-label">Dailies review</div>
      <label class="field">
        <span>
          <input type="checkbox" bind:checked={critiqueEnabled} {onchange} />
          Review the footage after a full render
        </span>
        <p class="hint" style="margin-top:4px">
          The vision model watches the rendered frames — not the prompt — and scores each shot
          against what it was asked for, per beat where a shot has them. Verdicts show up on each
          shot's takes.
        </p>
      </label>
      {#if critiqueEnabled}
        <label class="field">
          <span>
            <input type="checkbox" bind:checked={critiqueAutoRetake} {onchange} />
            Re-roll shots that fail
          </span>
          <p class="hint" style="margin-top:4px">
            Each re-roll is a NEW take, so nothing is overwritten and every option is still there in
            the morning. Each shot ends up on its best-scoring take; you can pick a different one
            any time.
          </p>
        </label>
        <div class="rowgrid">
          <label class="field">
            <span>Fail below</span><input
              class="inp"
              type="number"
              min="0"
              max="1"
              step="0.05"
              bind:value={critiqueThreshold}
              oninput={onchange}
            />
          </label>
          <label class="field">
            <span>Extra takes / {v.renderUnit}</span><input
              class="inp"
              type="number"
              min="1"
              max="5"
              bind:value={critiqueMaxRetakes}
              oninput={onchange}
              disabled={!critiqueAutoRetake}
            />
          </label>
        </div>
      {/if}

      <div class="group-label">Output &amp; quality</div>
      <!-- MiniMax's documented aspects, all on the ×32 grid. ⚠️ 1344×768 is 7:4 (1.75), NOT 16:9
           (1.7778): it is what an area cap does to a true 16:9 canvas at a 768 short edge. Both are
           offered and both are labelled honestly. -->
      <label class="field">
        <span>Output size</span>
        <select
          class="inp"
          value={h3SizeSel}
          onchange={(e) => {
            const v = e.currentTarget.value;
            if (v === 'custom') {
              h3SizeCustom = true;
            } else {
              const p = H3.canvasPresets.find((x) => x.label === v);
              if (p) {
                h3SizeCustom = false;
                width = p.w;
                height = p.h;
              }
            }
            onchange();
          }}
        >
          {#each H3.canvasPresets as p (p.label)}<option value={p.label}>{p.label}</option>{/each}
          <option value="custom">Custom size…</option>
        </select>
        <p class="hint" style="margin-top:4px">
          Every size here is legal and inside the budget 1344×768 was measured at, except 1376×768
          which is 2.4% over — that is advisory, not a limit.
        </p>
      </label>
      {#if h3SizeSel === 'custom'}
        <!-- 🔴 Nothing snaps: an off-grid canvas is REPORTED below, with the offending side named and
             the legal neighbours offered, because 720 and 1080 are the numbers people type and both
             are illegal here. -->
        <div class="rowgrid">
          <label class="field">
            <span>Width (×{H3.dimMultiple})</span><input
              class="inp"
              type="number"
              min={H3.dimMultiple}
              step={H3.dimMultiple}
              bind:value={width}
              oninput={onchange}
            />
          </label>
          <label class="field">
            <span>Height (×{H3.dimMultiple})</span><input
              class="inp"
              type="number"
              min={H3.dimMultiple}
              step={H3.dimMultiple}
              bind:value={height}
              oninput={onchange}
            />
          </label>
        </div>
      {/if}
      <!-- Two rules, and they are NOT the same kind of thing — saying "the render will be refused"
           for both is what made the area figure look like a law. The ×32 grid IS a law and is
           refused; the area figure is guidance about VRAM and renders. -->
      {#if canvasCheck.error}
        <p class="hint err" style="margin:4px 0 0">
          {canvasCheck.error}
          {#if canvasCheck.suggest}
            {const fix = $derived(canvasCheck.suggest)}
            <button
              type="button"
              class="btn sm ghost"
              style="margin-left:6px"
              onclick={() => {
                width = fix.w;
                height = fix.h;
                onchange();
              }}
            >
              Use {fix.w}×{fix.h}
            </button>
          {/if}
        </p>
      {:else if canvasCheck.warning}
        <p class="hint" style="color:var(--warning);margin:4px 0 0">⚠ {canvasCheck.warning}</p>
      {/if}
      <div class="res-readout">
        Output <span class="out">{width}×{height}</span>
        — one pass, {(width * height).toLocaleString()} pixels.
      </div>

      <div class="group-label">Preview render</div>

      <!-- 🔴 No size control here, and its absence is the design rather than a hidden knob. The
             initial noise is `randn(latent_shape, manual_seed(seed))`, so a smaller canvas is a
             different SHAPE and therefore a different DRAW — at the same seed you get fresh
             composition, a fresh camera path and (because the audio noise comes off the same
             generator right after) a different music bed. A cheap preview that predicts nothing
             about the render it precedes is worth less than no preview, so the only lever offered
             is the one that keeps the noise byte-identical: STEPS. -->
      <p class="hint" style="margin-top:-2px">
        The "Preview this shot" stream renders the <b>same canvas at the same seed</b> as the Output render
        above, with fewer steps. So the framing, the subject placement and the audio bed are the ones
        you will get — under-converged, not smaller. Roughly twice as fast, and it uses the same VRAM,
        which is the real ceiling.
      </p>

      <label class="field">
        <span>Preview steps</span><input
          class="inp"
          type="number"
          min="1"
          max="30"
          step="1"
          bind:value={proxySteps}
          oninput={onchange}
        />
      </label>
      <p class="hint" style="margin-top:-2px">
        More steps = closer to the committed render, fewer = sooner. Renders at {width}×{height} · {proxySteps}
        steps.
      </p>

      <!-- A different thing from the "Preview render" tier above, which is a whole second render.
             This is the engine emitting a frame DURING the render you are already waiting on. -->
      <div class="group-label">Live preview frames</div>
      <label class="inline-row" style="gap:8px;margin:0 0 4px">
        <input
          type="checkbox"
          bind:checked={h3Preview}
          {onchange}
          style="accent-color:var(--accent)"
        />
        <span>Emit a preview frame while rendering</span>
      </label>
      <!-- 🔴 Why this is OFF by default. `generate_preview` decodes latents through the
             RGB-factor path on EVERY emission, and that cost has never been measured against
             steps that already take 43-50 s at production shape. An unmeasured per-emission cost
             does not get levied silently on an ~830 s-per-generation production render — so it is
             asked for, per project, by someone who has decided the picture is worth the time. -->
      <p class="hint" style="margin-top:-2px">
        Shows the picture as it converges, in the stage, instead of a spinner for the ~14 minutes a {v.renderUnit}
        takes. <b>Off by default on purpose:</b> each emission decodes latents through the RGB-factor
        path and that cost has not been measured — so it is not levied on a final render unless you ask
        for it. Turning it off mid-render does nothing; it is fixed at dispatch.
      </p>

      <p class="hint">{UNAVAILABLE.negativePrompt}</p>
    </div>
  </div>
</div>
