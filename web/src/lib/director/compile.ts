/**
 * The timeline → `H3GenerateRequest` compiler.
 *
 * Every rule in here is an "only when it differs" rule, and the reason is always the same: a project
 * that never touched a control must compile to the byte-identical request it always did, or an
 * untouched render stops reproducing. That contract is invisible in the markup and impossible to
 * eyeball in a 7,000-line component, so it lives here with tests.
 */

import type {
  DirectorClip,
  DirectorH3Generation,
  DirectorH3Reference,
  H3GenerateRequest,
  H3RequestGeneration,
  H3RequestReference
} from '#lib/api/client.ts';
import { packGenerations, pinsAFrame } from './h3-generations';
import { composeH3Prompt } from './h3-prompt';
import { h3SeedInput } from './h3-document';

export type AudioKind = 'none' | 'voice' | 'bgm' | 'mixed';

/** Everything the compiled request reads. One bag, so a new knob cannot be forgotten at a caller. */
export interface CompileInput {
  clips: DirectorClip[];
  /**
   * Omni references, project-level and IN ORDER — position assigns each one's `<Picture i>`
   * ordinal, so this array is copied through verbatim.
   */
  h3References: DirectorH3Reference[];
  /**
   * The AUTHORED sections of each render unit. The packing itself is re-derived here from the
   * clips, so this array only supplies content; see `h3-generations.ts`.
   */
  h3Generations: DirectorH3Generation[];
  /** Ask the engine for in-flight preview frames. Off by default — the cost is unmeasured. */
  h3Preview?: boolean;
  /**
   * The project's LoRAs (bare engine filenames) and their positional multipliers, and the project's
   * step count.
   *
   * 🔴 DEFAULTS, not overrides. Each is written into a generation only when that generation names
   * none of its own: the project value must never overwrite something an author typed on the card.
   */
  h3Loras?: string[];
  h3LoraMultipliers?: number[];
  h3Steps?: number | undefined;
  width: number;
  height: number;
  audioKind: AudioKind;
  /**
   * The project song, `asset:<hash>` or base64. It becomes the per-generation `<Audio N>` slices
   * AND the delivery mux.
   */
  audioB64?: string | null;
  /**
   * What happens to H3's OWN generated audio once a song is supplied. Defaults to `replace`.
   *
   * There is always something to displace — H3 denoises a synchronised track in the same pass as
   * the picture — so this is a real choice rather than a formality. `keep` still CONDITIONS the
   * render (performers sing to the song) and ships the model's audio; `mix` lays the song over a
   * ducked version of it.
   */
  h3SoundtrackMode?: 'replace' | 'keep' | 'mix';
}

/**
 * One reference on the wire: the bytes, and the author's role verbatim.
 *
 * Two things this deliberately does NOT do:
 *
 * 1. 🔴 **It does not narrow the role.** koblem maps the eleven authoring roles down to the
 *    engine's own vocabulary, because it is the side that owns both the prompt and the engine call.
 *    Narrowing here made `audio_reuse` unreachable from the editor entirely and collapsed the
 *    distinctions the `[task type + task type]` prefix is derived from.
 * 2. 🔴 **It does not send `frames`.** A video reference is a CONTAINER — `_add_video_reference`
 *    opens the file and does its own 2 fps sampling and block timestamping — and the shim's request
 *    model is `extra="forbid"`, so a `frames` array is a 400, not a slow path. Legacy documents
 *    carrying one are left carrying it; the compiler simply never emits it, and koblem refuses a
 *    frames-only reference with a message that names the change.
 *
 * `with_audio` and `tail_frames` are emitted for `kind: 'video'` and for nothing else. Both are
 * refused by name on another kind, and the image case is the one that would be silent if it were
 * not: honouring `with_audio` on a picture allocates an `<Audio n>` for an asset that has none and
 * shifts every later audio ordinal by one, so the prompt's `<Audio 2>` would land on `<Audio 1>`'s
 * asset with the render still returning 200.
 */
function wireReference(r: DirectorH3Reference): H3RequestReference {
  const video = r.kind === 'video';
  return {
    kind: r.kind,
    ...(r.role ? { role: r.role } : {}),
    ...(r.image ? { image: r.image } : {}),
    ...(r.video ? { video: r.video } : {}),
    ...(r.audio ? { audio: r.audio } : {}),
    // `true` only: `with_audio: false` is the default the shim already applies, and stating it
    // would change the bytes of every reference that never opted in.
    ...(video && r.with_audio ? { with_audio: true } : {}),
    ...(video && r.tail_frames !== undefined ? { tail_frames: r.tail_frames } : {})
  };
}

/**
 * The MiniMax-H3 request.
 *
 * Built additively from what H3 HAS, never by removing what it lacks. The fields it lacks are not
 * fields the engine 400s on: they do not exist, and anything unrecognised comes back in `ignored[]`
 * having changed nothing — which is worse, because the default renders and nobody finds out. So
 * the safe construction is the one that cannot name them, and {@link H3GenerateRequest} is a real
 * type precisely so a stray one is a compile error rather than a silent no-op.
 *
 * Four things are worth reading twice:
 *
 * 1. 🔴 **The unit is a GENERATION, not a shot.** Consecutive shots are packed into ≤15.083 s
 *    generations by `h3-generations.ts`, and the cuts between them are `[Shot N] At MM:SS.mmm`
 *    lines inside ONE prompt that the model renders itself. Rendering shots separately is the
 *    degradation you accept past the budget — chaining to obtain a cut is strictly worse, because
 *    it loses `<scenetrans>`, loses the prose identity carry, and adds a seam.
 * 2. **The prompt is the STORED ARTIFACT, not something composed here.** `DirectorH3Generation.prompt`
 *    is the block; it is sent verbatim. `composeH3Prompt` runs only as the fallback for a
 *    generation that has never been opened — see the `prompt` doc below for why an empty one takes
 *    that fallback rather than shipping.
 * 3. **`references` is copied through in ORDER.** Position assigns each one's `<Picture i>` /
 *    `<Video k>` / `<Audio j>` ordinal AND advances a shared rotary clock, so filtering, sorting
 *    or grouping this array silently renumbers what the prompt refers to. Scoping NARROWS the
 *    list — it never reorders it — and per-generation is the granularity the conditioner has.
 * 4. **A generation has EITHER frame pins or references, never both** — `fl2va` and `ref2va` are
 *    different weight sets. The packer already isolates a pinned shot into its own generation, so
 *    this function cannot construct the illegal combination.
 */
export function compileTimeline(input: CompileInput): H3GenerateRequest {
  const { clips, h3References, h3Generations } = input;
  // The soundtrack reference is already IN `h3References` — the editor keeps it there whenever a
  // song is attached, so it is persisted, scopeable and numbered like any other. Augmenting the
  // list here instead would have given the compiler an ordinal the composer never saw, and a
  // `<Audio N>` the prompt cannot address conditions far more weakly and silently.
  const hasSong = !!input.audioB64 && input.audioKind !== 'none';
  const packed = packGenerations({
    clips,
    references: h3References,
    stored: h3Generations,
    // Tightens the generation ceiling from 362 to 345 frames so no generation is longer than the
    // 15.0s audio reference that has to score it. See `H3_MAX_FRAMES_WITH_AUDIO`.
    hasSoundtrack: hasSong
  });

  const generations: H3RequestGeneration[] = packed.map((gen) => {
    const doc = gen.doc;
    // 🔴 **The stored block, sent VERBATIM.** `doc.prompt` is the artifact — the panels in
    // `H3PromptComposer` are a lens over these exact bytes, and a field edit rewrote one section of
    // them rather than recomposing the whole thing. So there is nothing left to assemble here.
    //
    // ⚠️ The test is the CONTENT, not the presence of the key, and that rule is load-bearing rather
    // than defensive: **koblem drops an empty-prompt generation from the chain**, so shipping `""`
    // would make this generation silently VANISH from the render instead of failing. A stored `""`
    // is also far more likely to be a box somebody cleared than a request to render unconditioned.
    // Falling back to the composed block is the recoverable answer to both.
    //
    // The fallback is also what a generation nobody has opened compiles to: the composer seeds
    // `prompt` on first open, so an untouched project renders the same bytes it always did.
    //
    // 🔴 A stored block does NOT follow a re-pack. Trim a shot and its `[Shot N] At MM:SS.mmm`
    // times are stale, and they are what renders — the composer's own retime is the repair, and
    // re-deriving the block here would throw away everything the author wrote.
    //
    // The fallback is `h3SeedInput`, the SAME input the composer seeds a fresh block with, so a
    // generation nobody has opened compiles to exactly what opening it would have stored. Building
    // it here separately is what let the editor's preview and the compiled request drift on the
    // FL2VA alignment line.
    const prompt = doc.prompt?.trim() || composeH3Prompt(h3SeedInput(gen));

    // 🔴 **Project defaults, applied here and nowhere else.** The wire has no project level — every
    // LoRA and every step count is a per-generation field (`contract.py: Generation`) — so "the
    // whole project renders at 8 steps with the turbo LoRA" has to become that value on each
    // generation at compile time. Doing it here rather than by writing the value into every stored
    // generation keeps ONE copy of the setting: change the project number and every generation that
    // never overrode it follows, instead of drifting apart the moment one was edited.
    //
    // 🔴 The override test is the GENERATION'S OWN list being non-empty, so an empty list means
    // "inherit" and not "no LoRAs".
    const genLoras = doc.loras?.length ? doc.loras : (input.h3Loras ?? []);
    // The multipliers follow whichever list won, so a generation that overrides the LoRAs can never
    // inherit the project's multipliers and silently apply them positionally to different adapters.
    const genLoraMults = doc.loras?.length
      ? (doc.lora_multipliers ?? [])
      : (input.h3LoraMultipliers ?? []).slice(0, genLoras.length);
    const genSteps =
      doc.steps !== undefined && doc.steps > 0
        ? doc.steps
        : input.h3Steps !== undefined && input.h3Steps > 0
          ? input.h3Steps
          : undefined;

    const pinned = gen.shots.filter((s) => pinsAFrame(s.clip));
    const firstFrame = pinned[0]?.clip;
    const lastFrame = pinned[pinned.length - 1]?.clip;
    return {
      task: gen.task,
      frames: gen.frames,
      prompt,
      // ADVISORY. The authority on where the cuts are is the `[Shot N]` text inside `prompt` — this
      // is what makes a packing bug visible in the plan echo instead of merely looking like a bad
      // render.
      shots: gen.shots.map((s) => ({ index: s.shotIndex, at_seconds: s.cutAtSeconds })),
      ...(gen.references.length ? { references: gen.references.map(wireReference) } : {}),
      ...(firstFrame?.mode === 'i2v' && firstFrame.image_b64
        ? { first_frame: firstFrame.image_b64 }
        : {}),
      ...(lastFrame?.h3_end_image ? { last_frame: lastFrame.h3_end_image } : {}),
      // Absent on the first generation: the wire omits the field rather than sending
      // `mode: "none"`, which would claim a decision was made about a join that does not exist.
      //
      // The RESOLVED continuation is what is spread, not the stored one — `resolveContinuation`
      // fills the three numbers every consumer needs, and drops the WanGP leftovers an older
      // document may still hold rather than spreading them onto the wire.
      // 🔴 `from` DEFAULTS to `'prev'`, it is no longer forced to it. The spread used to end with
      // `from: 'prev'`, which silently overwrote an explicit latent-bank key on its way out — so a
      // field koblem resolves carefully (`h3_single_generation_chain`: an explicit key is
      // "forwarded verbatim … not ours to second-guess") could never carry one, and "continue from
      // take 2" was unreachable by construction rather than unimplemented.
      //
      // `'prev'` stays the default because it is what a linear cut means and what the shim resolves
      // at run time — it survives a retake that re-renders an earlier generation, which a baked key
      // would not.
      ...(gen.continuation
        ? { continuation: { ...gen.continuation, from: gen.continuation.from?.trim() || 'prev' } }
        : {}),
      // 🔴 **No per-generation canvas, deliberately.** The field exists on the document and the
      // editor used to offer it, which meant one shot could render 1280×720 and the next 1920×1080
      // — a cut that cannot be concatenated — and, because the noise is drawn at the latent SHAPE,
      // it silently changed what a PINNED SEED produced. The request-level `width`/`height` govern
      // every generation. Any value left on an old document is dead data and is not read.
      ...(doc.seed !== undefined && doc.seed >= 0 ? { seed: doc.seed } : {}),
      ...(genSteps !== undefined ? { steps: genSteps } : {}),
      // 🔴 The turbo LoRA is the point: `h3-turbo-4step-ema-pruned.safetensors` at 8 steps is
      // 465.4 s against the 20-step control's 762.8 s, for the same 6528 MiB. It does NOT set
      // `steps` — that is the field above, and the two have to move together or the win is not
      // collected. Emitted only when non-empty, so a project that never opened the picker compiles
      // to the byte-identical request it always did.
      ...(genLoras.length ? { loras: genLoras } : {}),
      // Positional against `loras` and padded with 1.0, so a SHORTER list is normal. Emitted
      // whenever it is non-empty rather than only alongside a non-empty `loras`: a multiplier list
      // with nothing to multiply is an authoring mistake, and koblem refuses it by name — dropping
      // it here would turn that into a render that quietly ignored what the author set.
      ...(genLoraMults.length ? { lora_multipliers: genLoraMults } : {})
    };
  });

  const request: H3GenerateRequest = {
    generations,
    // 🔴 SENT AS AUTHORED. This used to be `snap32(input.width)`, which quietly rewrote the
    // canvas: a user who typed 1280×720 (illegal on H3 — 720/32 = 22.5) got 1280×704 with nothing
    // said anywhere, which is the same defect as the frame floor silently lengthening a shot.
    //
    // The 32-grid is model law and koblem REFUSES an off-grid canvas by name, saying which side
    // is wrong and what the legal neighbours are; `checkCanvas` in `./engine` puts the same
    // message in the settings sheet while the number is still being typed. Correcting it here
    // would hide both.
    width: Math.round(input.width),
    height: Math.round(input.height),
    // Stated rather than omitted: it is the ONE legal value, so a request that somehow carried
    // another rate fails at submit rather than rendering against a timeline whose arithmetic
    // assumed 24.
    fps: 24,
    ...(input.h3Preview ? { preview: true } : {}),
    // The DELIVERY half. The slices above are what the engine hears; this is what koblem remuxes
    // over the finished cut, because `fully_copy` is a prompt marker and the engine's audio is
    // therefore a reconstruction of the song rather than the song.
    ...(hasSong
      ? {
          soundtrack: { audio: input.audioB64 as string, mode: input.h3SoundtrackMode ?? 'replace' }
        }
      : {})
  };

  // Canvas rules are enforced by koblem, which has the generation index; the settings sheet shows
  // the same verdict live via `checkCanvas`. Neither of them snaps: the ×32 grid is REPORTED and
  // the area budget is a VRAM warning, not a refusal.
  return request;
}
