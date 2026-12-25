<script lang="ts">
  import type {
    DirectorClip,
    DirectorH3Generation,
    H3ContinuationMode,
    H3LoraListing
  } from '#lib/api/client.ts';
  import { H3, H3_FPS } from '#lib/director/engine.ts';
  import { H3_CHECKPOINT_FLIP_SECONDS } from '#lib/director/h3-generations.ts';

  /**
   * How this render unit is CONFIGURED — length, what it opens on, how it joins the one before,
   * and the knobs. Everything the model reads lives on the other three views.
   */
  let {
    clip,
    doc = null,
    maxFrames = null,
    frames,
    renderSeconds = null,
    partUnit = 'beat',
    unit,
    songNote = null,
    reachableNote = null,
    opensOnImage = false,
    frameMode = 'pin',
    frameStill = '',
    refsInScope = 0,
    joinMode = null,
    joinDepth = 7,
    joinNote = null,
    loraCatalogue = null,
    projectLoras = [],
    projectSteps = undefined,
    projectWidth = 0,
    projectHeight = 0,
    onseconds,
    onframeimage,
    onframemode,
    onremoveframe,
    onjoin,
    onjoindepth,
    onupdate
  }: {
    clip: DirectorClip;
    /** The generation's non-block state. `null` while nothing is packed. */
    doc?: DirectorH3Generation | null;
    /** The frame ceiling in force for THIS project — see `MobilePrompt`'s own prop doc. */
    maxFrames?: number | null;
    /** What the RENDER UNIT will actually render, after the engine's frame grid. */
    frames: number;
    /**
     * The render unit's own delivered length, when this clip is only PART of it — `null` when the
     * clip is the whole render unit.
     *
     * 🔴 Without it the row read "4.20s" over "362 frames", which are two different things: the
     * stepper moves this clip's authored seconds, while `frames` belongs to the generation that
     * packs it. Naming both is the only way the numbers can be read.
     */
    renderSeconds?: number | null;
    /** What this clip is called INSIDE a multi-part render unit — `beat` on H3. */
    partUnit?: string;
    unit: string;
    /** Whether the song slice still lines up at this length, in one sentence. */
    songNote?: string | null;
    reachableNote?: string | null;
    opensOnImage?: boolean;
    frameMode?: 'pin' | 'keyframe';
    frameStill?: string;
    refsInScope?: number;
    joinMode?: H3ContinuationMode | null;
    joinDepth?: number;
    joinNote?: string | null;
    /** What the engine has on disk, by bare name. */
    loraCatalogue?: H3LoraListing | null;
    projectLoras?: string[];
    projectSteps?: number | undefined;
    projectWidth?: number;
    projectHeight?: number;
    onseconds: (next: number) => void;
    onframeimage: () => void;
    onframemode: (mode: 'pin' | 'keyframe') => void;
    onremoveframe: () => void;
    onjoin: (mode: H3ContinuationMode) => void;
    onjoindepth: (k: number) => void;
    onupdate: (patch: Partial<DirectorH3Generation>) => void;
  } = $props();

  const listId = $props.id();

  /** The stepper walks the engine's own `17n+5` grid, so a tap cannot land off it. */
  const step = H3.framePeriod / H3_FPS;
  const shorter = $derived(Math.max(step, clip.seconds - step));
  const longer = $derived(clip.seconds + step);
  // `frames` bounds the whole RENDER UNIT, which is what the engine's floor and ceiling are about;
  // the second clause is this clip's own, so `−` cannot round back UP to one step.
  const atFloor = $derived(frames <= H3.minFrames || clip.seconds <= step);
  // The project's own ceiling, not the spec cap: a song lowers it to 345 frames (`h3MaxFrames`).
  const ceiling = $derived(maxFrames ?? H3.maxFrames);
  const atCeiling = $derived(frames >= ceiling);

  /**
   * What the shot OPENS on, derived and stated. The engine picks its checkpoint from the inputs, so
   * there is nothing here to choose between — only the one action that changes what the inputs are.
   */
  const frameState = $derived.by(() => {
    if (!opensOnImage)
      return {
        glyph: '◔',
        title: 'Starts from the prompt',
        sub:
          refsInScope > 0
            ? `${refsInScope} reference${refsInScope === 1 ? '' : 's'} in scope — the prompt can name them`
            : 'No opening image and no references'
      };
    if (frameMode === 'pin')
      return {
        glyph: '◧',
        title: 'Opens on an exact frame',
        sub: `The attached image is frame 0${refsInScope > 0 ? ` — that takes ${refsInScope} reference${refsInScope === 1 ? '' : 's'} out of scope` : ''}`
      };
    return {
      glyph: '◨',
      title: 'Opens on its references',
      sub: `The attached image is one of them, so the ${refsInScope} in scope all survive`
    };
  });

  const lora = $derived(doc?.loras?.[0] ?? '');
  const loraMul = $derived(doc?.lora_multipliers?.[0] ?? 1);
</script>

<div class="rowline">
  <span class="lbl">Length</span>
  <div class="dur-step">
    <button
      type="button"
      aria-label="Shorter"
      disabled={atFloor}
      onclick={() => onseconds(shorter)}
    >
      −
    </button>
    <span class="val">{clip.seconds.toFixed(2)}s</span>
    <button
      type="button"
      aria-label="Longer"
      disabled={atCeiling}
      onclick={() => onseconds(longer)}
    >
      +
    </button>
  </div>
</div>
<p class="hint" style="margin:-4px 0 11px">
  {#if renderSeconds !== null}
    This {partUnit} is {clip.seconds.toFixed(2)}s of a {renderSeconds.toFixed(2)}s {unit} —
  {/if}{frames} frames at {H3_FPS} fps, snapped up onto {H3.framePeriod}n+{H3.frameBase}.{songNote
    ? ` ${songNote}`
    : ''}
</p>
{#if reachableNote}
  <div class="alert">
    <span class="gl" aria-hidden="true">◈</span><span class="ab">{reachableNote}</span>
  </div>
{/if}

<div class="grp">
  <p class="eye">Opening frame</p>
  <div class="framestate">
    <span class="fs-ico" aria-hidden="true">
      {#if frameStill}<img src={frameStill} alt="" />{:else}{frameState.glyph}{/if}
    </span>
    <span class="fs-tx"><b>{frameState.title}</b><span>{frameState.sub}</span></span>
  </div>
  {#if !opensOnImage}
    <button class="btn full" type="button" onclick={onframeimage}>Open on an image</button>
    <p class="hint">
      An image makes the first frame exact. Without one the {unit} is drawn entirely from the prompt and
      whatever references are in scope.
    </p>
  {:else if frameMode === 'pin'}
    <button class="btn full" type="button" onclick={() => onframemode('keyframe')}>
      Keep the references instead
    </button>
    <p class="hint">
      A pinned frame takes {refsInScope}
      {refsInScope === 1 ? 'reference' : 'references'} out of scope — a {unit} holds one or the other,
      not both — and flips the checkpoint, which costs about {H3_CHECKPOINT_FLIP_SECONDS}s of reload
      per switch.
    </p>
    <button class="btn full ghost" type="button" onclick={onremoveframe}>
      Remove the opening image
    </button>
  {:else}
    <button class="btn full" type="button" onclick={() => onframemode('pin')}>
      Pin an exact opening frame
    </button>
    <p class="hint">
      Declared as a reference, the image holds the references and the song slice but only
      approximates frame 0. Pinning it is exact and drops both.
    </p>
    <button class="btn full ghost" type="button" onclick={onremoveframe}>
      Remove the opening image
    </button>
  {/if}
</div>

{#if joinMode !== null}
  <details class="fold">
    <summary>Join to the previous {unit} <span class="chev" aria-hidden="true">›</span></summary>
    <div class="fbody">
      <div class="field">
        <span>Join</span>
        <select
          class="inp"
          value={joinMode}
          onchange={(e) => onjoin(e.currentTarget.value as H3ContinuationMode)}
        >
          <option value="latents">Continue</option>
          <option value="frame">Last frame</option>
          <option value="none">Hard cut</option>
        </select>
      </div>
      <p class="hint">
        {#if joinMode === 'latents'}
          Continues out of the previous {unit}'s last latents. Continuity inside a {unit} is free; across
          this join it is approximate.
        {:else if joinMode === 'frame'}
          Opens on the previous {unit}'s final frame as a picture. Weaker than latents, but it
          survives a re-render of either side.
        {:else}
          Nothing carries over. This {unit} is drawn from its own prompt alone.
        {/if}
      </p>
      {#if joinNote}<p class="hint">{joinNote}</p>{/if}
      {#if joinMode === 'latents'}
        <div class="field">
          <span>Pin depth</span>
          <input
            class="inp"
            inputmode="numeric"
            value={joinDepth}
            onchange={(e) => {
              const v = Number(e.currentTarget.value);
              if (Number.isFinite(v)) onjoindepth(Math.max(1, Math.trunc(v)));
            }}
          />
        </div>
      {/if}
    </div>
  </details>
{/if}

{#if doc}
  <details class="fold">
    <summary>
      LoRAs · steps · canvas
      <span class="chev" aria-hidden="true">›</span>
    </summary>
    <div class="fbody">
      <div class="field">
        <span>Adapter</span>
        <input
          class="inp"
          list={listId}
          value={lora}
          placeholder={projectLoras[0] ?? 'none'}
          onchange={(e) => {
            const v = e.currentTarget.value.trim();
            onupdate({ loras: v ? [v] : [], lora_multipliers: v ? [loraMul] : [] });
          }}
        />
        <datalist id={listId}>
          {#each loraCatalogue?.loras ?? [] as entry (entry.name)}
            <option value={entry.name}></option>
          {/each}
        </datalist>
      </div>
      {#if loraCatalogue && (loraCatalogue.loras?.length ?? 0) === 0}
        <p class="hint warn">
          The engine's LoRA directory is empty, which on this box means the volume is not mounted —
          every named adapter is refused however well spelled.
        </p>
      {/if}
      {#if lora}
        <div class="field">
          <span>Strength</span>
          <input
            class="inp"
            inputmode="decimal"
            value={loraMul}
            onchange={(e) => {
              const v = Number(e.currentTarget.value);
              if (Number.isFinite(v)) onupdate({ lora_multipliers: [v] });
            }}
          />
        </div>
      {/if}

      <div class="field">
        <span>Steps</span>
        <input
          class="inp"
          inputmode="numeric"
          value={doc.steps ?? ''}
          placeholder={projectSteps ? String(projectSteps) : 'project default'}
          onchange={(e) => {
            const v = Number(e.currentTarget.value);
            onupdate({ steps: Number.isFinite(v) && v > 0 ? Math.trunc(v) : undefined });
          }}
        />
      </div>

      <div class="field">
        <span>Canvas for this {unit}</span>
        <select
          class="inp"
          value={doc.width && doc.height ? `${doc.width}x${doc.height}` : ''}
          onchange={(e) => {
            const [w, h] = e.currentTarget.value.split('x').map(Number);
            onupdate(w && h ? { width: w, height: h } : { width: undefined, height: undefined });
          }}
        >
          <option value="">Project default</option>
          {#each H3.canvasPresets as p (p.label)}
            <option value="{p.w}x{p.h}">{p.w} × {p.h}</option>
          {/each}
        </select>
      </div>
      <p class="hint">
        An override, not a required choice. Left on the project default this {unit} renders at
        {projectWidth} × {projectHeight}.
      </p>
    </div>
  </details>
{/if}

{#if doc}
  <details class="fold">
    <summary>Seed <span class="chev" aria-hidden="true">›</span></summary>
    <div class="fbody">
      <input
        class="inp"
        inputmode="numeric"
        value={doc.seed ?? ''}
        placeholder="engine-random"
        onchange={(e) => {
          const v = Number(e.currentTarget.value);
          onupdate({ seed: Number.isFinite(v) && v >= 0 ? Math.trunc(v) : undefined });
        }}
      />
      <p class="hint">
        The same seed with the same prompt draws the same {unit}. Empty means a fresh roll every
        render.
      </p>
    </div>
  </details>
{/if}
