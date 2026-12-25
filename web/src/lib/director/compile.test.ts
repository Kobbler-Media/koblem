import { describe, expect, it } from 'vitest';
import type { DirectorClip } from '#lib/api/client.ts';
import { compileTimeline, type CompileInput } from './compile';

function clip(over: Partial<DirectorClip> = {}): DirectorClip {
  return { id: over.id ?? 'a', prompt: 'a shot', mode: 't2v', seconds: 4, keyframes: [], ...over };
}

const h3req = (over: Partial<CompileInput> = {}) =>
  compileTimeline({
    clips: [clip()],
    h3References: [],
    h3Generations: [],
    width: 1344,
    height: 768,
    audioKind: 'none',
    ...over
  });

describe('compileTimeline — the generation contract', () => {
  const gen = (over: Partial<CompileInput> = {}, i = 0) => h3req(over).generations[i];

  /**
   * 🔴 The reframe, pinned. One clip is one generation is one render — and a render holding two
   * moments says so in its own prompt, as two `[Shot N]` lines inside a single block, which the
   * model renders itself with `<scenetrans>` carrying the audio across the cut. The cut time is
   * written in that text and nowhere else; the compiler ships the block verbatim rather than
   * re-deriving anything from `clip.seconds`.
   */
  it('sends one generation per shot, with the cuts stated inside its own prompt', () => {
    const block =
      'integrated_multimodal_description:\n[Shot 1] a harbour at dawn\n\n' +
      '[Shot 2] At 00:04.000, the camera cuts to the captain turning.';
    const req = h3req({
      clips: [clip({ id: 'a', prompt: 'a harbour at dawn', seconds: 8 })],
      h3Generations: [{ id: 'g1', clip_ids: ['a'], prompt: block }]
    });
    expect(req.generations).toHaveLength(1);
    expect(req.generations[0].prompt).toBe(block);
    // Advisory, and now trivially so: a generation packs one shot, and the authority on where its
    // cuts fall is the `[Shot N] At MM:SS.mmm` text above.
    expect(req.generations[0].shots).toEqual([{ index: 0, at_seconds: null }]);
  });

  /**
   * 24 fps is a model fact, and a generation's frames snap UP onto `17n+5`.
   *
   * 4 s = 96 frames, which is off the grid and rounds up to 107. That is the GRID doing it, not a
   * floor: 2 s stays 2 s (48 → 56), where it used to be pushed to 107 in silence.
   */
  it('states 24 fps and snaps the generation onto 17n+5', () => {
    const req = h3req({ clips: [clip({ seconds: 4 })] });
    expect(req.fps).toBe(24);
    expect(req.generations[0].frames).toBe(107);
    expect(req.width).toBe(1344);

    const short = h3req({ clips: [clip({ seconds: 2 })] });
    expect(short.generations[0].frames).toBe(56);
  });

  /** `fl2va` and `ref2va` are different weight sets, so the packer isolates a pinned shot — and
   *  the pinned generation carries keyframes instead of references, with its alignment line. */
  it('splits a frame-pinned shot into its own fl2va generation', () => {
    const req = h3req({
      clips: [clip({ id: 'a' }), clip({ id: 'b', mode: 'i2v', image_b64: 'still' })],
      h3References: [{ id: 'r', kind: 'image', image: 'p' }]
    });
    expect(req.generations.map((g) => g.task)).toEqual(['ref2va', 'fl2va']);
    expect(req.generations[1].first_frame).toBe('still');
    expect('references' in req.generations[1]).toBe(false);
    expect(req.generations[1].prompt.startsWith('For the target video, at 0.00 seconds')).toBe(
      true
    );
  });

  /**
   * Order assigns each reference's ordinal AND advances a shared rotary clock, so nothing may sort
   * or group the array. Scoping narrows it per generation instead — which is the granularity the
   * conditioner has, since it builds one presentation per call.
   */
  it('narrows references per generation without reordering them', () => {
    const req = h3req({
      clips: [clip({ id: 'a' }), clip({ id: 'b' })],
      h3References: [
        { id: 'a1', kind: 'audio', audio: 'wav' },
        { id: 'i1', kind: 'image', image: 'img', segments: [1] },
        { id: 'i2', kind: 'image', image: 'img2' }
      ]
    });
    expect(req.generations[0].references?.map((r) => r.kind)).toEqual(['audio', 'image']);
    expect(req.generations[1].references?.map((r) => r.kind)).toEqual(['audio', 'image', 'image']);
    // The editor-only fields are not the model's business — and `label` in particular would imply
    // a reference can be addressed by name when only its ordinal can. `segments` is gone too: the
    // scope is now expressed by WHICH generation carries the reference.
    const first = req.generations[0].references![0] as unknown as Record<string, unknown>;
    for (const gone of ['id', 'label', 'segments']) expect(gone in first).toBe(false);
  });

  /** A boundary is the only place a seam can appear, so only a boundary carries a continuation —
   *  and the first generation omits the field rather than claiming `mode: "none"`. */
  it('attaches a continuation to every generation but the first', () => {
    const req = h3req({
      clips: [clip({ id: 'a' }), clip({ id: 'b' })],
      h3Generations: [
        { id: 'g0', clip_ids: ['a'] },
        { id: 'g1', clip_ids: ['b'], continuation: { mode: 'frame', k: 3 } }
      ]
    });
    expect('continuation' in req.generations[0]).toBe(false);
    expect(req.generations[1].continuation).toEqual({
      mode: 'frame',
      k: 3,
      anchor: true,
      from: 'prev'
    });
  });

  /** The authored six sections are per GENERATION and reach the model through the prompt only. */
  it('composes the stored sections into the block that is sent', () => {
    const g = gen({
      clips: [clip({ id: 'a', prompt: 'the captain at the rail' })],
      h3References: [{ id: 'r', kind: 'image', image: 'p', label: 'Ines' }],
      h3Generations: [
        {
          id: 'g0',
          clip_ids: ['a'],
          task_types: ['reference generation'],
          style_opening: 'The target video is in realistic photographic style.',
          subject_definitions: [{ label: '<Subject 1>', text: '<Subject 1> is the captain.' }],
          summary: 'The captain waits at the rail.',
          retention_analysis: [
            { label: '<Subject 1>', marker: 'fully_preserved', text: 'identity retained' }
          ],
          overall_soundscape: 'Gulls and water.',
          non_diegetic_music: 'N/A'
        }
      ]
    });
    expect(g.task).toBe('ref2va');
    expect(g.prompt).toContain('summary:\n[reference generation] The captain waits at the rail.');
    expect(g.prompt).toContain(
      'detailed_description:\nThe target video is in realistic photographic style.\n[Shot 1] the captain at the rail'
    );
    expect(g.prompt).toContain('non_diegetic_music:\nN/A');
  });

  /** Off by default: `generate_preview` decodes latents per emission and the cost is unmeasured,
   *  so it must not silently tax a production render. */
  it('asks for preview frames only when the project opted in', () => {
    expect('preview' in h3req()).toBe(false);
    expect(h3req({ h3Preview: true }).preview).toBe(true);
  });

  /**
   * 🔴 `with_audio` is what earns a reference clip's own soundtrack an `<Audio k>` ordinal — and it
   * takes that number BEFORE the clip's `<Video k>` (`pipeline.py:249-254`), which renumbers every
   * later audio label the prompt addresses. It is a CHOICE, not an inference: a reference video
   * does not create an `<Audio N>` just because the file has sound (`GUIDE-ref:112`). Both this and
   * `tail_frames` are video-only, and koblem refuses either on an image or audio reference by name.
   */
  it('forwards with_audio and tail_frames, and only on a video reference', () => {
    const refs = gen({
      clips: [clip({ id: 'a' })],
      h3References: [
        { id: 'v', kind: 'video', video: 'mp4', with_audio: true, tail_frames: 73 },
        // Nonsense on an image, and silently harmful if it were honoured — every later `<Audio n>`
        // would shift by one and the prompt would be describing a different asset.
        { id: 'i', kind: 'image', image: 'png', with_audio: true, tail_frames: 56 }
      ]
    }).references!;
    expect(refs[0]).toMatchObject({ kind: 'video', with_audio: true, tail_frames: 73 });
    const image = refs[1] as unknown as Record<string, unknown>;
    expect('with_audio' in image).toBe(false);
    expect('tail_frames' in image).toBe(false);
  });

  /**
   * The turbo LoRA is worth −39% wall at 8 steps for zero extra VRAM, so the field has to survive
   * compilation — but the multipliers are matched POSITIONALLY, and a shorter list is legal and
   * pads with 1.0. Absent lists emit no key at all: on this engine a key nobody set is the
   * difference between "the default" and "somebody chose the default".
   */
  it('forwards the generation LoRAs and their multipliers, and omits both when unset', () => {
    const g = gen({
      clips: [clip({ id: 'a' })],
      h3Generations: [
        {
          id: 'g0',
          clip_ids: ['a'],
          steps: 8,
          loras: ['h3-turbo-4step-ema-pruned.safetensors'],
          lora_multipliers: [0.9]
        }
      ]
    });
    expect(g.loras).toEqual(['h3-turbo-4step-ema-pruned.safetensors']);
    expect(g.lora_multipliers).toEqual([0.9]);
    // The LoRA does not lower the step count itself — that is the caller's, and it is where the
    // whole win lives.
    expect(g.steps).toBe(8);
    const bare = gen({ clips: [clip({ id: 'a' })] }) as unknown as Record<string, unknown>;
    for (const gone of ['loras', 'lora_multipliers', 'steps']) expect(gone in bare).toBe(false);
  });

  /**
   * The stored block IS the request's prompt. Sent VERBATIM — no section set, no ordinals, no
   * cut-time arithmetic, no length check — because the panels already edited these exact bytes.
   *
   * 🔴 The blank case is the one worth pinning, and it is not tidiness: an empty or all-whitespace
   * `prompt` falls back to the composed block rather than shipping nothing, because **koblem drops
   * an empty-prompt generation from the chain**. Honouring a cleared box would make this generation
   * VANISH from the render instead of failing, which is the least debuggable outcome available.
   * The composer says the same thing on screen.
   */
  it('sends the stored prompt verbatim, and falls back to the composed block when it is blank', () => {
    const authored = {
      id: 'g0',
      clip_ids: ['a'],
      overall_soundscape: 'Gulls and water.',
      non_diegetic_music: 'N/A'
    };
    const hand = gen({
      clips: [clip({ id: 'a', prompt: 'the captain at the rail' })],
      h3Generations: [{ ...authored, prompt: 'integrated_multimodal_description: mine' }]
    });
    expect(hand.prompt).toBe('integrated_multimodal_description: mine');
    // …and nothing the panels hold leaks into it.
    expect(hand.prompt).not.toContain('Gulls and water');

    for (const blank of ['', '   \n  ']) {
      const composed = gen({
        clips: [clip({ id: 'a', prompt: 'the captain at the rail' })],
        h3Generations: [{ ...authored, prompt: blank }]
      });
      expect(composed.prompt).toContain('the captain at the rail');
      expect(composed.prompt).toContain('overall_soundscape: Gulls and water.');
    }
  });

  /** A generation nobody has opened has no `prompt` at all, and must compile to what it always did. */
  it('composes from the stored fields when the generation has no prompt yet', () => {
    const fresh = gen({
      clips: [clip({ id: 'a', prompt: 'the captain at the rail' })],
      h3Generations: [
        {
          id: 'g0',
          clip_ids: ['a'],
          overall_soundscape: 'Gulls and water.',
          non_diegetic_music: 'N/A'
        }
      ]
    });
    expect(fresh.prompt).toContain('[Shot 1] the captain at the rail');
    expect(fresh.prompt).toContain('overall_soundscape: Gulls and water.');
  });

  /**
   * ## Project defaults for LoRAs and steps
   *
   * 🔴 There is no project level ON THE WIRE — `contract.py: Generation` carries `loras`,
   * `lora_multipliers` and `steps`, and the request around them carries none of the three. So "the
   * whole project renders at 8 steps with the turbo LoRA" exists only as an expansion the compiler
   * performs, and these tests are the only thing that pins it. A regression here is silent in the
   * worst way: the render succeeds, at 20 steps, costing double.
   */
  describe('project LoRA/step defaults', () => {
    const TURBO = 'h3-turbo-4step-ema-pruned.safetensors';

    it('writes the project default into a generation that names none of its own', () => {
      const g = gen({ h3Loras: [TURBO], h3Steps: 8 });
      expect(g.loras).toEqual([TURBO]);
      expect(g.steps).toBe(8);
    });

    /** The whole point of it being a DEFAULT: what an author typed on the card outranks it. */
    it("does not overwrite a generation's own LoRAs or steps", () => {
      const g = gen({
        h3Loras: [TURBO],
        h3Steps: 8,
        h3Generations: [{ id: 'g0', clip_ids: ['a'], loras: ['other.safetensors'], steps: 20 }]
      });
      expect(g.loras).toEqual(['other.safetensors']);
      expect(g.steps).toBe(20);
    });

    /**
     * 🔴 The two halves are independent. A project that sets only the step count must not have an
     * empty `loras` key appear, and vice versa — an empty list is not the same as an absent one to
     * the shim's coherence check.
     */
    it('applies each half independently', () => {
      const stepsOnly = gen({ h3Steps: 8 });
      expect(stepsOnly.steps).toBe(8);
      expect(stepsOnly.loras).toBeUndefined();
      const lorasOnly = gen({ h3Loras: [TURBO] });
      expect(lorasOnly.loras).toEqual([TURBO]);
      expect(lorasOnly.steps).toBeUndefined();
    });

    /**
     * 🔴 Multipliers follow whichever LIST won. Inheriting the project's multipliers onto a
     * generation's own adapters would apply them positionally to different files — the same rank of
     * silent corruption as a mismatched-length list, and it renders rather than failing.
     */
    it('never lands the project multipliers on a generation’s own LoRAs', () => {
      const g = gen({
        h3Loras: [TURBO],
        h3LoraMultipliers: [0.6],
        h3Generations: [{ id: 'g0', clip_ids: ['a'], loras: ['other.safetensors'] }]
      });
      expect(g.loras).toEqual(['other.safetensors']);
      expect(g.lora_multipliers).toBeUndefined();
    });

    it('carries the project multipliers with the project LoRAs, truncated to them', () => {
      const g = gen({ h3Loras: [TURBO], h3LoraMultipliers: [0.6, 0.4] });
      expect(g.loras).toEqual([TURBO]);
      expect(g.lora_multipliers).toEqual([0.6]);
    });

    /** A project that never opened the picker compiles to the request it always did. */
    it('emits neither field when the project sets neither', () => {
      const g = gen();
      expect(g.loras).toBeUndefined();
      expect(g.lora_multipliers).toBeUndefined();
      expect(g.steps).toBeUndefined();
    });
  });

  /**
   * ## There is no per-generation canvas
   *
   * 🔴 There was, and it was a footgun rather than a feature. One shot at 1280×720 beside another
   * at 1920×1080 is a cut that cannot be concatenated — and because the noise is drawn at the
   * latent SHAPE, an override also silently changed what a PINNED SEED produced, which is the one
   * thing pinning a seed is for.
   *
   * The field still exists on the document, so old projects carry values. These pin that they are
   * dead data: the request-level `width`/`height` govern every generation.
   */
  describe('per-generation canvas', () => {
    it('is never emitted', () => {
      expect(gen().width).toBeUndefined();
      expect(gen().height).toBeUndefined();
    });

    it('ignores a value left on an older document', () => {
      const g = gen({
        h3Generations: [{ id: 'g0', clip_ids: ['a'], width: 1536, height: 672 }]
      });
      expect(g.width).toBeUndefined();
      expect(g.height).toBeUndefined();
    });
  });

  /**
   * ## `continuation.from`
   *
   * 🔴 The compiler used to append `from: 'prev'` to the spread unconditionally, which clobbered an
   * explicit latent-bank key on its way to a backend that goes to some trouble to honour one
   * (`h3_single_generation_chain` forwards a non-`prev` key verbatim). "Continue from take 2" was
   * therefore unreachable by construction. These pin both halves: the default still lands, and an
   * explicit key survives.
   */
  describe('continuation.from', () => {
    /**
     * 🔴 Two 4 s shots pack into ONE generation and there is then no continuation to test at all —
     * a vacuously-passing test here would be worse than none, because the field it is guarding is
     * emitted only on a boundary. 14 s each forces two generations.
     */
    const two = () => [clip({ id: 'a', seconds: 14 }), clip({ id: 'b', seconds: 14 })];
    const chained = () => h3req({ clips: two() }).generations;

    it('defaults to prev when the document names no bank', () => {
      const gens = chained();
      expect(gens.length).toBeGreaterThan(1);
      expect(gens[1].continuation?.from).toBe('prev');
    });

    it('carries an explicit bank key through instead of overwriting it', () => {
      const request = h3req({
        clips: two(),
        h3Generations: [
          { id: 'g1', clip_ids: ['b'], continuation: { mode: 'latents', from: 'bank:xyz' } }
        ]
      });
      const withKey = request.generations.find((g) => g.continuation?.from === 'bank:xyz');
      expect(withKey).toBeDefined();
    });

    /** Whitespace is not a key. A blank string must read as "unset", not as a bank named "". */
    it('treats a blank key as unset', () => {
      const request = h3req({
        clips: two(),
        h3Generations: [
          { id: 'g1', clip_ids: ['b'], continuation: { mode: 'latents', from: '   ' } }
        ]
      });
      const joined = request.generations.filter((g) => g.continuation);
      expect(joined.length).toBeGreaterThan(0);
      for (const g of joined) expect(g.continuation!.from).toBe('prev');
    });
  });
});
