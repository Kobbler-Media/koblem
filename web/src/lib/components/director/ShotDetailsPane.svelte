<script lang="ts">
  import { H3, UNAVAILABLE } from '#lib/director/engine.ts';
  import {
    H3_CHECKPOINT_FLIP_SECONDS,
    H3_DOCUMENTED_MIN_SECONDS,
    H3_MAX_SECONDS,
    h3FrameMode,
    h3HasFrameImage
  } from '#lib/director/h3-generations.ts';
  import { assetSrc } from '#lib/director/assets.svelte.ts';
  import FileDropzone from '#lib/components/FileDropzone.svelte';
  import TakesPanel from './TakesPanel.svelte';
  import type {
    DirectorClip,
    DirectorClipMode,
    DirectorTake,
    ImageProps
  } from '#lib/api/client.ts';

  // Everything about the inspected shot that is not its prompt: how it renders, what it renders
  // from, and which take of it ends up in the cut. The fields write straight onto the clip object,
  // which is the editor's own reactive state — the callbacks are for the things that need the
  // editor's wider context (an upload that must reach the asset store, a render dispatch).
  let {
    projectHasSong = false,
    clip,
    active,
    modes,
    imgProps,
    snapBusy,
    retakeNote = '',
    retakeSeedInput = $bindable(),
    takesTier = $bindable(),
    takes,
    takeUrls,
    takesBusy,
    criticNote,
    onchange,
    onmode,
    onsceneimage,
    onclipref,
    onremoveclipref,
    onendframe,
    onsnapshot,
    onsnapshottoscene,
    onsnapshottoreference,
    onduplicate,
    ondelete,
    onloadtakes,
    onpicktake,
    onreview
  }: {
    /**
     * Does the project carry a song?
     *
     * It changes what the frame control RECOMMENDS rather than what it does: an exact
     * pin renders on `fl2va`, which takes no audio reference at all, so pinning a frame on a music
     * video silently drops that shot's slice of the track. See the frame-path picker below.
     */
    projectHasSong?: boolean;
    clip: DirectorClip;
    /** Whether this tab is the one on screen. Both panes stay mounted; CSS shows one. */
    active: boolean;
    modes: { value: DirectorClipMode; label: string; hint: string }[];
    imgProps: ImageProps | null;
    snapBusy: boolean;
    /** What a retake does to the units AFTER the one it re-renders. See `RETAKE_NOTE`. */
    retakeNote?: string;
    retakeSeedInput: number;
    takesTier: 'final' | 'proxy';
    takes: DirectorTake[];
    takeUrls: string[];
    takesBusy: boolean;
    criticNote: string;
    onchange: () => void;
    onmode: (m: DirectorClipMode) => void;
    onsceneimage: (files: FileList | null) => void;
    onclipref: (files: FileList | null) => void;
    onremoveclipref: (i: number) => void;
    /** H3 only: attach this shot's closing (`fl2va`) anchor. */
    onendframe: (files: FileList | null) => void;
    onsnapshot: () => void;
    onsnapshottoscene: () => void;
    onsnapshottoreference: () => void;
    onduplicate: () => void;
    ondelete: () => void;
    onloadtakes: () => void;
    onpicktake: (variant: number) => void;
    onreview: (autoRetake: boolean) => void;
  } = $props();
  /**
   * 🔴 `renderUnit`, never `subUnit`: one `DirectorClip` is one shot AND one render — a beat is a
   * `[Shot N] At MM:SS.mmm` line inside this shot's prompt, not a clip of its own.
   */
  const unit = H3.vocab.renderUnit;

  const frameModeShown = $derived(h3HasFrameImage(clip));
</script>

{#snippet frameSlot(label: string, img: string | null | undefined, remove: () => void)}
  <div class="framerow">
    <span
      class={['fthumb', { on: !!img }]}
      style={img ? `background-image:url('${assetSrc(img)}')` : ''}
    ></span>
    <span class="fname">{label}<small>{img ? 'attached' : 'none attached'}</small></span>
    {#if img}<button class="btn sm" onclick={remove}>Remove</button>{/if}
  </div>
{/snippet}

<div class={['pane', { on: active }]}>
  <div class="cards">
    <div class="card">
      <h3>Mode</h3>
      <p class="sub">What this {unit} renders from.</p>
      <div class="modelist">
        {#each modes as m (m.value)}
          <button class={['mode', { on: clip.mode === m.value }]} onclick={() => onmode(m.value)}>
            <b>{m.label}</b><small>{m.hint}</small>
          </button>
        {/each}
      </div>

      <!-- 🔴 A ROUTE, not a refusal. This printed "MiniMax-H3 has no video-to-video path", which
             was false: `video editing` is one of the engine's six task types and `edit_source` has
             been a selectable reference role the whole time. What is absent is the per-CLIP source
             field, because the source is addressed by ordinal from inside the prompt. -->
      <details class="why">
        <summary>Editing existing footage on {H3.label}</summary>
        <p>{UNAVAILABLE.v2v}</p>
      </details>
    </div>

    <div class="card">
      <h3>This {unit}</h3>
      <p class="sub">How long it runs, and what to do with it.</p>
      <label class="field">
        <span>Duration (s)</span><input
          class="inp narrow"
          type="number"
          min="0.5"
          max={H3_MAX_SECONDS}
          step="0.5"
          bind:value={clip.seconds}
          oninput={onchange}
        />
      </label>

      <p class="hint">
        Up to {H3_MAX_SECONDS.toFixed(2)}s. Under {H3_DOCUMENTED_MIN_SECONDS.toFixed(2)}s is outside
        the range MiniMax document and is flagged — nothing is lengthened, it renders at the length
        you wrote.
      </p>

      <div class="inline-row" style="margin-top:11px">
        <button class="btn sm" style="flex:1;justify-content:center" onclick={onduplicate}>
          Duplicate
        </button><button
          class="btn sm danger"
          style="flex:1;justify-content:center"
          onclick={ondelete}
        >
          Delete
        </button>
      </div>
    </div>

    <div class="card">
      <h3>Frames</h3>
      <p class="sub">
        The images this {unit} opens and closes on, and how they reach the model.
      </p>
      {#if clip.mode === 'i2v'}
        {@render frameSlot('Scene image', clip.image_b64, () => {
          clip.image_b64 = null;
          onchange();
        })}
        {#if !clip.image_b64}
          <FileDropzone
            accept="image/*"
            label="Drop a still, or storyboard this {unit} to generate one"
            onFiles={onsceneimage}
          />
        {/if}
      {/if}
      <!-- The fl2va closing anchor. -->

      {@render frameSlot('Last frame', clip.h3_end_image, () => {
        clip.h3_end_image = null;
        onchange();
      })}
      {#if !clip.h3_end_image}
        <FileDropzone accept="image/*" label="Add last frame" onFiles={onendframe} />
      {/if}

      <!-- 🔴 Two paths, not one setting with a quality slider. They land on DIFFERENT CHECKPOINTS
             and buy different things, and until 2026-08-08 only the expensive one existed — every
             attached frame forced `fl2va`, which threw away every reference AND the project song.
             The measured numbers are in the buttons because the trade is not guessable. See
             `h3-keyframes.ts`. -->
      {#if frameModeShown}
        {const mode = $derived(h3FrameMode(clip))}
        <div class="modelist spaced">
          <button
            class={['mode', { on: mode === 'keyframe' }]}
            onclick={() => {
              clip.h3_frame_mode = 'keyframe';
              onchange();
            }}
          >
            <b>Open on this image</b><small>
              Keeps every reference and the song. The image becomes a numbered &lt;Picture N&gt; and
              the prompt declares it as this {unit}'s frame — 0.776 frame-0 similarity, and free.
            </small>
          </button>
          <button
            class={['mode', { on: mode === 'pin' }]}
            onclick={() => {
              clip.h3_frame_mode = 'pin';
              onchange();
            }}
          >
            <b>Match this frame exactly</b><small>
              0.968 frame-0 similarity — but it renders on fl2va, which drops every reference{projectHasSong
                ? ' and this shot’s slice of the song'
                : ''}, isolates it in a render of its own, and costs a ~{H3_CHECKPOINT_FLIP_SECONDS}s
              checkpoint flip.
            </small>
          </button>
        </div>
        {#if mode === 'pin' && projectHasSong}
          <!-- 🔴 The one combination that is silently destructive. `fl2va` has no audio-reference
                 path at all (`pipeline.py:298`), so the slice is not weakened, it is absent — and
                 the render comes back looking fine, scored by something the model invented. -->
          <p class="hint err">
            ⚠ This project has a song, and an exact pin renders on <b>fl2va</b> — which takes no
            audio reference. This {unit} would be scored by whatever the model invents, not by your track.
            "Open on this image" keeps both.
          </p>
        {:else if mode === 'keyframe'}
          <details class="why">
            <summary>Why the prompt has to declare it</summary>
            <p>
              The declarations that make this work are written into this {unit}'s prompt — the
              <b>Prompt</b> tab says so and offers to write them if they are missing. Sent as a picture
              with no declarations, the same image measures 0.262.
            </p>
          </details>
        {/if}
      {/if}
    </div>

    <div class="card">
      <h3>Look references <span class="cnt">{(clip.references ?? []).length}</span></h3>
      <p class="sub">
        Handed to the LLM <b>as it drafts</b> — they steer the written prompt and are never rendered.
      </p>
      {#if (clip.references ?? []).length}
        <div class="thumbs">
          {#each clip.references ?? [] as ref, i (i)}
            <div
              class="refthumb"
              style="background-image:url('{assetSrc(ref.image_b64)}');background-size:cover"
            >
              <button class="x" onclick={() => onremoveclipref(i)}>×</button>
            </div>
          {/each}
        </div>
      {/if}
      <FileDropzone accept="image/*" label="Add look reference" onFiles={onclipref} />
    </div>

    <div class="card">
      <h3>Storyboard still</h3>
      <p class="sub">A quick FLUX preview of the {unit} — eyeball it before rendering video.</p>
      {#if clip.snapshot_b64}
        <div class="snaprow">
          <img src={assetSrc(clip.snapshot_b64)} alt="storyboard still" />
          <div class="snapacts">
            <button class="btn sm" onclick={onsnapshottoscene}>Use as scene image</button>
            <button class="btn sm" onclick={onsnapshottoreference}>Add as look reference</button>
            <button
              class="btn sm ghost"
              onclick={onsnapshot}
              disabled={snapBusy || (imgProps ? !imgProps.healthy : false)}
            >
              {snapBusy ? 'Drawing…' : 'Redraw'}
            </button>
          </div>
        </div>
      {:else}
        <button
          class="btn"
          style="width:100%;justify-content:center"
          onclick={onsnapshot}
          disabled={snapBusy || (imgProps ? !imgProps.healthy : false)}
        >
          {snapBusy ? 'Drawing…' : `🎨 Storyboard this ${unit}`}
        </button>
      {/if}
    </div>

    <div class="card">
      <h3>Takes and seed</h3>
      <p class="sub">
        Which roll of this {unit} lands in the cut, and what the next one is drawn from.
      </p>
      <label class="field">
        <span>Retake seed</span><input
          class="inp narrow"
          type="number"
          step="1"
          bind:value={retakeSeedInput}
        />
      </label>
      <p class="hint">-1 = fresh random roll · {retakeNote}</p>

      <p class="hint">Takes belong to the whole {unit} — a retake re-renders it end to end.</p>

      <div class="spaced">
        <TakesPanel
          bind:takesTier
          {takes}
          {takeUrls}
          {takesBusy}
          {criticNote}
          onload={onloadtakes}
          onpick={onpicktake}
          {onreview}
        />
      </div>
    </div>
  </div>
</div>

<style>
  .cards {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(300px, 1fr));
    gap: 16px;
    align-items: start;
  }
  .card {
    min-width: 0;
    border: 1px solid var(--ring);
    border-radius: 12px;
    background: var(--bg-2);
    padding: 14px 15px 16px;
  }
  .card > h3 {
    margin: 0 0 3px;
    font-size: 11.5px;
    font-weight: 650;
    letter-spacing: 0.12em;
    text-transform: uppercase;
    color: var(--accent);
  }
  .card > .sub {
    margin: 0 0 11px;
    font-size: 11px;
    line-height: 1.5;
    color: var(--muted);
  }
  .card > .sub b {
    color: var(--ink);
  }
  .card .hint {
    margin: 7px 0 0;
  }
  .cnt {
    margin-left: 6px;
    font-family: var(--mono);
    font-size: 10.5px;
    font-weight: 500;
    letter-spacing: 0;
    color: var(--faint);
  }
  /* A card is 300px at its narrowest, where the two-column `.modes` grid crushes each option's
     description into a two-word column. */
  .modelist {
    display: flex;
    flex-direction: column;
    gap: 6px;
    margin-bottom: 10px;
  }
  .spaced {
    margin-top: 11px;
  }
  /* Beats `.dw .inp`'s `width: 100%` on specificity — a lone integer wants no full-width box. */
  .card .narrow {
    max-width: 150px;
  }
  .framerow {
    display: flex;
    align-items: center;
    gap: 9px;
    padding: 7px 0;
    border-bottom: 1px dashed var(--ring);
  }
  .fthumb {
    width: 46px;
    height: 26px;
    flex: none;
    border-radius: 4px;
    background: var(--bg-3) center/cover no-repeat;
    box-shadow: inset 0 0 0 1px var(--ring);
  }
  .fthumb.on {
    box-shadow: inset 0 0 0 1px var(--accent);
  }
  .fname {
    flex: 1;
    min-width: 0;
    font-size: 11.5px;
  }
  .fname small {
    display: block;
    font-family: var(--mono);
    font-size: 10px;
    color: var(--faint);
  }
  .why {
    margin: 11px 0 0;
    border-left: 2px solid var(--ring);
    padding-left: 9px;
  }
  .why > summary {
    list-style: none;
    cursor: pointer;
    font-size: 10.5px;
    color: var(--faint);
  }
  .why > summary::-webkit-details-marker {
    display: none;
  }
  .why > summary::before {
    content: '+ ';
  }
  .why[open] > summary::before {
    content: '− ';
  }
  .why > summary:hover {
    color: var(--accent);
  }
  .why p {
    margin: 6px 0 0;
    font-size: 11px;
    line-height: 1.55;
    color: var(--muted);
  }
  .snaprow {
    display: flex;
    align-items: flex-start;
    gap: 10px;
  }
  .snaprow img {
    width: 112px;
    height: 63px;
    flex: none;
    object-fit: cover;
    border-radius: 8px;
    border: 1px solid var(--ring);
  }
  .snapacts {
    display: flex;
    flex-direction: column;
    gap: 6px;
    flex: 1;
    min-width: 0;
  }
  .snapacts .btn {
    justify-content: center;
  }
</style>
