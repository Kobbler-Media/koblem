/**
 * What MiniMax-H3 — the engine every Director project renders on — can do, and what its units are
 * called on screen.
 *
 * Five facts shape the editor:
 *
 * - guidance-distilled ⇒ no negative prompt, no CFG
 * - one DiT ⇒ no model variants, no upscale chain
 * - joint audio ⇒ it denoises its own soundtrack with the picture; a supplied song reaches it as a
 *   per-generation `<Audio N>` reference
 * - a shot renders on its own ⇒ no resume and no retake splice
 * - 🔴 **the RENDER UNIT is a `generation`**, up to ~15 s containing 1–N clips, where a cut between
 *   two of them is `[Shot N] At MM:SS.mmm` written INSIDE one prompt and rendered by the model
 *   itself. Inside a generation continuity is free; across a boundary there is a seam and only an
 *   approximate continuation. So the generation — not the clip — is what renders, is delivered, and
 *   is re-rendered by a retake. `h3-generations.ts` owns the packing arithmetic.
 *
 * ⚠️ **Which is why the UI calls a generation a SHOT.** The TYPES are untouched: `DirectorClip` is
 * still a clip, `DirectorH3Generation` is still a generation, and the block still writes `[Shot N]`
 * because that is the model's own trained vocabulary. Read {@link EngineVocab} before renaming
 * anything on the strength of a label you saw on screen.
 */

import type { H3Props } from '#lib/api/client.ts';

/** H3's fixed frame rate. Not a default — the model is only defined at it. */
export const H3_FPS = 24;

/**
 * The canvas a new project starts on, and the one a project carrying a canvas H3 has no business
 * rendering is moved to: MiniMax's own 768p output size, and the area every timing and VRAM number
 * was measured at.
 */
export const H3_DEFAULT_CANVAS = { w: 1344, h: 768 };

/**
 * What the engine's units are CALLED on screen. Display only — nothing here is on the wire.
 *
 * ⚠️ Every string is lowercase. Sentence-leading and heading uses go through {@link capitalise} so
 * there is one spelling of each word rather than two that can drift apart.
 */
export interface EngineVocab {
  /** What ONE RENDER is called: the thing that renders, is delivered, and is retaken. */
  renderUnit: string;
  renderUnitPlural: string;
  /**
   * What the things INSIDE one render are called.
   *
   * 🔴 `'beat'`, not `'cut'`: an author who believes every `[Shot N]` is a cut writes cut-shaped
   * prose for moments they wanted continuous, and gets a chopped-up render.
   */
  subUnit: string;
  subUnitPlural: string;
  /**
   * What a sub-unit that ALSO changes the camera is called.
   *
   * 🔴 **A FLAVOUR, not a second type.** The only difference is whether the body opens with one of
   * {@link H3_TRANSITION_VERBS}; the block models it as `cutVerb` present or absent, and nothing
   * downstream of the packer may branch on it. **Every cut is a beat; not every beat is a cut.**
   */
  subUnitCut: string;
  subUnitCutPlural: string;
}

/** `'cut'` → `'Cut'`. One spelling of each word, capitalised where a sentence or heading needs it. */
export const capitalise = (s: string): string => s.charAt(0).toUpperCase() + s.slice(1);

const vocab: EngineVocab = {
  renderUnit: 'shot',
  renderUnitPlural: 'shots',
  subUnit: 'beat',
  subUnitPlural: 'beats',
  subUnitCut: 'cut',
  subUnitCutPlural: 'cuts'
};

export const H3 = {
  label: 'MiniMax-H3',
  blurb:
    'Video and its synchronised soundtrack from one pass. A shot is up to ~15s and holds several beats — timed moments the model renders itself, so continuity through one is free. A beat that changes the camera is a cut. Supply a song and performers sing to it. Runtime LoRAs are named by filename; the turbo one at 8 steps is -39% wall. No CFG.',
  vocab,
  // Frames land on 17n+5.
  framePeriod: 17,
  frameBase: 5,
  // 🔴 22 = 0.917 s, the video VAE's own DECODABLE floor: a 2-latent block decodes 0 chunks and
  // the decoder raises, so 5 frames really is refused and 22 (= 5 + 17) is the first that is not.
  // It was 107 until 2026-08-07 — that is the grid-snap of MiniMax's documented 4-second DURATION
  // guideline, and enforcing it silently lengthened every shorter beat. See
  // `H3_DOCUMENTED_MIN_FRAMES`.
  // 362 = 15.083 s, on-grid and equal to WanGP's own `window_default`.
  // Both bound a GENERATION, not a clip: a 2.5 s clip is legal as one cut inside a longer one.
  minFrames: 22,
  maxFrames: 362,
  dimMultiple: 32,
  // ADVISORY (1344 * 768) — the area every VRAM and timing number was measured at, NOT a limit.
  advisoryMaxPixels: 1032192,
  // MiniMax's own documented aspect list, every one on the ×32 grid.
  // 🔴 1344×768 is **7:4 (1.75)**, not 16:9 (1.7778) — it is what an area cap does to a true 16:9
  // canvas at a 768 short edge. Both are offered, labelled honestly.
  canvasPresets: [
    { w: 1344, h: 768, label: '1344×768 · 7:4 · MiniMax 768p (default)' },
    { w: 1376, h: 768, label: '1376×768 · true 16:9 · 768p' },
    { w: 768, h: 1344, label: '768×1344 · 9:16 portrait · same cost' },
    { w: 1024, h: 768, label: '1024×768 · 4:3' },
    { w: 768, h: 768, label: '768×768 · 1:1' },
    { w: 1536, h: 672, label: '1536×672 · 21:9' },
    { w: 1152, h: 640, label: '1152×640 · 16:9 · cheap rung (~0.5× attention)' }
  ]
};

/** The history bucket every Director render is filed under. */
export const H3_HISTORY_SERVICE = 'minimax-h3';

export const DEFAULT_VOCAB: EngineVocab = H3.vocab;

/** What a retake does to the shots after the one it re-renders. */
export const RETAKE_NOTE =
  're-renders this shot alone — the shots after it are left as they were rather than re-pinned to its new final frame, so the join can drift until the next hard cut.';

/**
 * What WanGP will accept as an `<Audio N>` reference, verbatim from
 * `models/minimax_h3/minimax_h3_handler.py::validate_generative_settings`.
 *
 * Mirrored here (rather than only shim-side) because the editor has to STOP the author before a
 * render: a song slice that violates one of these comes back as a 400 after the queue wait, and
 * the author has no way to see why from the timeline.
 */
export const H3_AUDIO_REF = {
  /** `:353` — `if audio_count > 2`. Two slots: `audio_guide` and `audio_guide2`. */
  maxRefs: 2,
  /** `:348` — `if not 2 <= duration <= 15`. Per FILE, checked with librosa. */
  minSeconds: 2.0,
  maxSeconds: 15.0,
  /**
   * `:355` — `sum(audio_durations) > 15`.
   *
   * 🔴 A budget SEPARATE from the reference-video one at `:322`. 15 s of audio AND 15 s of video is
   * legal. The shim's `app/config.py:184` comment ("each reference video/audio 2-15 s with a 15 s
   * total") reads as one shared pool and is wrong — do not re-derive this from it.
   */
  totalSeconds: 15.0
} as const;

/**
 * The generation ceiling for a project that carries a soundtrack: **345 frames = 14.3750 s**.
 *
 * 🔴 **Lower than `maxFrames` (362) on purpose, and the grid is what forces the choice.**
 *
 * Typing "15 s" snaps UP to 362 frames = 15.0833 s, because the grid is `17n+5` and 360 is not on
 * it. But an audio reference caps at 15.0 s exactly (`H3_AUDIO_REF.maxSeconds`), so a maximum-length
 * generation cannot carry a slice as long as its own picture — it is over by 2 frames. The grid has
 * nothing between: the next rung down is 345f, and 345 → 362 is the whole ladder near the top.
 *
 * Two ways out, and this is the one that was chosen:
 *
 * - **Cap at 345 (this).** The slice equals the generation exactly, so "how long is this
 *   generation" and "how long is its audio" are one number and cannot drift apart. Costs 0.71 s of
 *   length per generation — roughly one extra seam across a three-minute song.
 * - Keep 362 and trim the slice to 15.0. Cheaper in seams, but it permanently separates the two
 *   clocks, and any code that advances the song by `sliceSeconds` instead of by the generation's
 *   real length compounds 0.083 s per generation — a second of drift by the end of a song.
 *
 * The second failure is silent and grows along the cut, which is the kind this codebase keeps
 * getting bitten by. The cap makes it unrepresentable.
 *
 * ⚠️ Applies ONLY when a soundtrack is attached. A project with no song keeps the full 362.
 */
export const H3_MAX_FRAMES_WITH_AUDIO = 345;

/**
 * The frame ceiling in force for this project, which depends on whether it carries a song.
 *
 * The one definition — the packer, the timeline's boundary labels and the slice planner all read
 * it, so a generation can never be packed longer than its audio is allowed to be.
 */
export function h3MaxFrames(hasSoundtrack: boolean): number {
  return hasSoundtrack ? H3_MAX_FRAMES_WITH_AUDIO : H3.maxFrames;
}

/**
 * How long a slice for a generation of this length should be, or `null` when it cannot have one.
 *
 * With {@link H3_MAX_FRAMES_WITH_AUDIO} in force the `min` never actually binds — the generation is
 * already inside the cap. It stays as a backstop for a saved document packed before the cap existed
 * (or one hand-edited past it), where the alternative is a 400 from `librosa` after the queue wait.
 *
 * `null` under the 2 s floor: there is no legal slice, and the generation renders on the model's own
 * generated bed. A legitimate outcome, but one the author has to be told about — see
 * `h3-soundtrack.ts`.
 */
export function audioSliceSeconds(generationSeconds: number): number | null {
  if (generationSeconds < H3_AUDIO_REF.minSeconds) return null;
  return Math.min(generationSeconds, H3_AUDIO_REF.maxSeconds);
}

/** What is wrong with a canvas, if anything. See {@link checkCanvas}. */
export interface CanvasCheck {
  /** Off the engine's dimension grid. **Model law** — the render is refused, not corrected. */
  error: string | null;
  /** Legal, but outside the area the engine's numbers were measured at. Renders anyway. */
  warning: string | null;
  /** The nearest legal pair, offered as a one-click fix. `null` when the size is already legal. */
  suggest: { w: number; h: number } | null;
}

/**
 * The one place the canvas rules are applied, so the editor, the compiler and koblem cannot
 * disagree about which of them is a refusal.
 *
 * 🔴 Two rules, deliberately different in kind:
 *
 * - **Multiple of `dimMultiple` is model law** and is REPORTED, never silently snapped. Snapping
 *   is what `compile.ts` used to do — a user who typed 1280×720 got 1280×704 with nothing said,
 *   which is the same defect as the frame floor quietly lengthening a shot. Telling them *"720 is
 *   not a multiple of 32; the legal neighbours are 704 and 736"* is the whole point: 720 and 1080
 *   are the numbers people know, and both are illegal on H3.
 * - **The area figure is guidance about VRAM.** `diffusers` calls H3's exact number a *"soft area
 *   cap"*, ComfyUI does not enforce it, and no config in the weights tree carries a max
 *   resolution — so it warns about fit rather than claiming the size is illegal.
 */
export function checkCanvas(width: number, height: number): CanvasCheck {
  const m = H3.dimMultiple;
  const w = Math.max(0, Math.round(width));
  const h = Math.max(0, Math.round(height));
  const badW = w % m !== 0;
  const badH = h % m !== 0;

  if (badW || badH) {
    // Round to the NEAREST legal pair rather than down: 720 → 704 loses less than 720 → 736 gains,
    // but 1080 → 1088 is the size everyone actually means, and nearest gets both right.
    const near = (n: number) => Math.max(m, Math.round(n / m) * m);
    const which = badW && badH ? `neither ${w} nor ${h} is` : badW ? `${w} is not` : `${h} is not`;
    return {
      error:
        `${w}×${h} is not a legal ${H3.label} canvas — ${which} a multiple of ${m}. ` +
        `The VAE downsamples 16× and the model patchifies 2× on top of it, so both sides have to ` +
        `divide by ${m} exactly. Try ${near(w)}×${near(h)}.`,
      warning: null,
      suggest: { w: near(w), h: near(h) }
    };
  }

  if (w * h > H3.advisoryMaxPixels) {
    return {
      error: null,
      warning:
        `${w}×${h} is ${(w * h).toLocaleString()} pixels, over the ` +
        `${H3.advisoryMaxPixels.toLocaleString()} that 1344×768 was measured at. This is ` +
        `advisory, not a limit — the model has no maximum resolution — but a much larger canvas ` +
        `may not fit the 16 GB card, and every speed and memory figure we have is for 1344×768.`,
      suggest: null
    };
  }

  return { error: null, warning: null, suggest: null };
}

/**
 * The canvas an old LTX project is moved to as it opens, or `null` to keep the one it has.
 *
 * Off-grid and over-budget both count, because both are what an LTX canvas looks like from H3: ×32
 * is model law, and the area figure is the shape every VRAM number was measured at.
 */
export function reframeForH3(width: number, height: number): { w: number; h: number } | null {
  const offGrid = width % H3.dimMultiple !== 0 || height % H3.dimMultiple !== 0;
  return offGrid || width * height > H3.advisoryMaxPixels ? H3_DEFAULT_CANVAS : null;
}

/**
 * The ceiling this BOX can currently reach, as opposed to the one the spec allows.
 *
 * Two different numbers and both are worth showing. 362 is the contract's cap and never changes;
 * what a given container will actually run is a function of VRAM, the loaded checkpoint and
 * whatever reachability work has landed, and the shim answers it at `/h3/v1/capabilities`. Showing
 * only the spec cap invites a render that fails at 15 s on a box that tops out at 12; showing only
 * the reachable one hides that the timeline is being constrained by this machine rather than by
 * the model.
 *
 * `null` when the engine is down or has not been asked — the caller then has only the spec cap,
 * which is the honest thing to display.
 *
 * 🔴 **It lives at `capabilities.frames.reachable_max`.** The shim's document nests its frame facts
 * under `frames` (`main.py`'s `/h3/v1/capabilities`), and koblem forwards that document VERBATIM as
 * `capabilities` — koblem's own flat `max_frames` sits one level up, on the props body, and is the
 * SPEC cap that never moves. Reading a top-level `capabilities.max_frames` therefore found nothing
 * on every real engine and this returned `null` unconditionally, which reads as "the box did not
 * say" and is exactly the silence this function exists to break. The flat key is still accepted as
 * a fallback so a shim that ever flattens the document keeps working.
 */
export function reachableMaxFrames(props: H3Props | null | undefined): number | null {
  const caps = props?.capabilities as Record<string, unknown> | null | undefined;
  if (!caps) return null;
  const frames = caps.frames as Record<string, unknown> | undefined;
  const raw = frames?.reachable_max ?? caps.reachable_max ?? caps.max_frames;
  return typeof raw === 'number' && Number.isFinite(raw) && raw > 0 ? Math.floor(raw) : null;
}

/**
 * The same ceiling in seconds. Read from the engine's own `duration_seconds.reachable_max` when it
 * is there rather than divided out of the frame count: the two are the same number on today's shim,
 * but the engine is the authority on its own arithmetic and a divide here would silently become a
 * second definition of it.
 */
export function reachableMaxSeconds(props: H3Props | null | undefined): number | null {
  const caps = props?.capabilities as Record<string, unknown> | null | undefined;
  const raw = (caps?.duration_seconds as Record<string, unknown> | undefined)?.reachable_max;
  if (typeof raw === 'number' && Number.isFinite(raw) && raw > 0) return raw;
  const frames = reachableMaxFrames(props);
  return frames === null ? null : frames / H3_FPS;
}

/**
 * Is this generation longer than what the box can currently render? The message, or `null`.
 *
 * 🔴 **A WARNING, and deliberately not a cap.** `reachable_max` is a RUNTIME property of a busy
 * box — it moves with VRAM, the loaded checkpoint and whatever reachability work is in flight — so
 * it must never be fed into the packer or into `H3_MAX_SECONDS`. A saved timeline that silently
 * re-packed itself because the GPU happened to be warm would change what renders without the author
 * touching anything, and change back an hour later. Authoring limits stay static; this says, next
 * to the generation it applies to, that the machine will refuse it today.
 *
 * Silent in three cases, all of which mean "no reduction has been reported":
 *  - the engine reports a ceiling at or above the spec cap;
 *  - the engine is down, or props were never fetched (`capabilities` is null);
 *  - the field is absent — an older shim does not send it, and inventing a limit from that would be
 *    worse than saying nothing.
 */
export function reachableCeilingNote(
  props: H3Props | null | undefined,
  frames: number
): string | null {
  const reachable = reachableMaxFrames(props);
  const spec = H3.maxFrames;
  if (reachable === null) return null;
  if (reachable >= spec) return null;
  if (frames <= reachable) return null;
  const secs = (n: number) => (n / H3_FPS).toFixed(2);
  return (
    `This shot renders ${frames} frames (${secs(frames)}s), but the engine currently ` +
    `reaches only ${reachable} (${secs(reachable)}s) on this box — it will be refused. The model's ` +
    `own ceiling is ${spec} frames (${secs(spec)}s); what has dropped is what this machine can run ` +
    `right now, so the timeline has not been changed.`
  );
}

/**
 * Round a GENERATION's length UP onto the engine's frame grid, clamped to what it will render.
 *
 * The DIRECTION matters: the engine snaps up, so 5.0 s (120 frames) renders as 124, not 120. A UI
 * that rounds the other way disagrees with the engine about every duration, and the error
 * accumulates along the cut until the audio no longer lines up with anything.
 *
 * 🔴 The clamp is part of the snap, matching koblibs' `h3_snap_frames`. Being under MiniMax's
 * documented 4 s is REPORTED (`belowDocumentedFloor` in `h3-generations.ts`), never corrected.
 *
 * ⚠️ It bounds a RENDER. Nothing may call this with one clip's length and treat the answer as that
 * clip's duration — a 2.5 s clip is legal as one cut inside a generation that clears the floor.
 */
export function snapFrames(frames: number): number {
  const { framePeriod, frameBase, minFrames, maxFrames } = H3;
  const snapped =
    frames <= frameBase
      ? frameBase
      : frameBase + Math.ceil((frames - frameBase) / framePeriod) * framePeriod;
  return Math.min(maxFrames, Math.max(minFrames, snapped));
}

/**
 * Why a control people look for is not here, as a sentence a user can act on.
 *
 * 🔴 **Every key must have a render site.** If you add one, render it in the same commit.
 */
export const UNAVAILABLE = {
  negativePrompt:
    'MiniMax-H3 is guidance-distilled — one forward per step, with no unconditional branch for a negative prompt to steer.',
  characterRefs:
    'MiniMax-H3 conditions on references through its text encoder rather than on tagged latents — so a reference is numbered and the prompt can name it.',
  v2v:
    'MiniMax-H3 edits video through a reference, not a mode. Add the clip in the References panel, ' +
    'set its role to “Edit this clip”, and scope it to this shot — the prompt then says what changes ' +
    'about it and the summary claims [video editing]. There is no per-shot source-video field here ' +
    'because the source is addressed by ordinal (<Video 1>) from inside the prompt.',
  variableFps:
    'MiniMax-H3’s frame grid, temporal VAE and audio latent rate are all defined at 24 fps.'
};
