/**
 * Reading a saved project back into editor values, including one saved for LTX.
 *
 * This is where the version migrations live: v1 docs stored width/height as the engine BASE pass
 * while v2+ store the OUTPUT, so a v1 project read verbatim would open at half its size, silently
 * and only on old projects.
 *
 * Nothing here touches editor state: it returns plain values for the caller to assign, in its own
 * order.
 */

import type {
  DirectorCharacter,
  DirectorClip,
  DirectorH3Generation,
  DirectorH3Reference,
  DirectorTimeline,
  LyricWord,
  StoryContext
} from '#lib/api/client.ts';
import { reframeForH3 } from './engine';
import { normaliseCharacters, pruneClipCharacters } from './characters';
import type { ChatMsg } from './chat';
import type { AudioKind } from './compile';
import { snap32 } from './resolution';

export const emptyStory = (): StoryContext => ({
  backstory: '',
  tone: '',
  rules: '',
  references: []
});

export interface AdoptedTimeline {
  /**
   * The document was saved for H3. False for one saved for LTX (`"ltx"`, `"ltx25"`, or no engine at
   * all) — its shots open as they are, but nothing in it was packed or framed for this engine yet.
   */
  savedOnH3: boolean;
  /**
   * H3 omni references, project-level and IN ORDER. Kept SEPARATE from `characters` rather than
   * derived from it: an LTX character sheet is a rotary-tagged latent identity and an H3 reference
   * is text-encoder conditioning the prompt can address by ordinal, so translating one into the
   * other would look like it worked and would not.
   */
  h3References: DirectorH3Reference[];
  /**
   * H3 generations — the AUTHORED sections of each render unit.
   *
   * 🔴 Read as CONTENT, never as a packing. The packing is re-derived from the clips on every
   * render of the editor (`h3-generations.ts`), and these entries are re-attached to whichever
   * derived generation kept most of their shots. A saved packing would go stale the moment a shot
   * was trimmed, and a stale generation boundary is invisible until it renders as a seam.
   */
  h3Generations: DirectorH3Generation[];
  fps: number;
  shotSeconds: number;
  width: number;
  height: number;
  proxySteps: number;
  /**
   * H3 only: ask the engine for in-flight preview frames.
   *
   * 🔴 Defaults FALSE, and the default is the point. `generate_preview` decodes latents through the
   * RGB-factor path on every emission and that cost is UNMEASURED against a render whose steps are
   * already 43–50 s — so it is opt-in per project and must never silently tax a production render.
   * Absent in every doc saved before the toggle existed, which reads as off, which is what they had.
   */
  h3Preview: boolean;
  /**
   * H3 only: the LoRAs every generation renders with unless it names its own.
   *
   * 🔴 Bare filenames — H3's wire identifier for an adapter IS its filename in the engine's
   * `minimax_h3/` directory and there is no path, id or hash.
   *
   * 🔴 Persisted in the `editor` bag rather than in the compiled request, because there is no
   * top-level `loras` on `H3GenerateRequest` to round-trip through — the wire carries them PER
   * GENERATION (`contract.py: Generation.loras`). The project value is a DEFAULT that `compile.ts`
   * writes into each generation that has not overridden it.
   */
  h3Loras: string[];
  /** Positional multipliers for {@link AdoptedTimeline.h3Loras}, padded with 1.0. */
  h3LoraMultipliers: number[];
  /**
   * H3 only: the step count every generation renders at unless it names its own.
   *
   * The field the turbo LoRA exists to move — `h3-turbo-4step-ema-pruned.safetensors` buys nothing
   * on its own, because the adapter does not lower `steps` and costs ~5%/step to carry. 8 with the
   * LoRA against 20 without is −39% wall for the same VRAM, so the two knobs are set together and
   * belong at the same level.
   */
  h3Steps: number | undefined;
  audioKind: AudioKind;
  /**
   * H3 only: what happens to the model's OWN generated audio once a song is supplied.
   *
   * Persisted because it changes what is DELIVERED, not merely how the editor looks — a project
   * reopened at the default would silently ship a different mix than the one its author chose.
   */
  h3SoundtrackMode: 'replace' | 'keep' | 'mix';
  /**
   * H3 only: **can the characters hear the supplied song?**
   *
   * 🔴 This exists because the prompt writer could not otherwise know, and its default answer was
   * always wrong for a music video. `GUIDE-ref:296` sends a reused soundtrack to
   * `non_diegetic_music`, which is *defined* as music the characters cannot hear — so every drafted
   * block declared the song audience-only, which contradicts asking the same character to sing it.
   *
   * Persisted rather than derived: a project can legitimately supply an audience-only score, and
   * nothing else in the timeline distinguishes that from a performance.
   */
  h3SoundtrackDiegetic: boolean;
  clips: DirectorClip[];
  characters: DirectorCharacter[];
  lyrics: LyricWord[];
  critique: { enabled: boolean; autoRetake: boolean; maxRetakes: number; threshold: number };
  pxPerSec: number;
  story: StoryContext;
  /** Absent on an auto-direct plan, which echoes no brief — the user's typed one must survive. */
  autoBrief?: string;
  summary: string | null;
  summaryStale: boolean;
  chatMessages: ChatMsg[];
}

/** What a named preset meant before the canvas was stored as plain numbers. */
const NAMED_PRESETS: Record<string, { w: number; h: number }> = {
  '720p': { w: 1280, h: 704 },
  '1080p': { w: 1920, h: 1088 },
  '1080p-hi': { w: 1920, h: 1056 }
};

/** v1 stored the BASE pass; this is what each saved upscaler ratio multiplied it by. */
const V1_UPSCALE: Record<string, number> = { none: 1, 'x1.5': 1.5, x2: 2 };

/** The canvas a document was saved at, as OUTPUT dimensions whatever its version. */
function savedCanvas(t: DirectorTimeline): { w: number; h: number } {
  const version = t.version ?? 1;
  const preset = NAMED_PRESETS[(t.editor?.resPreset as string) ?? '1080p'];
  // v2+ stores the output dims, so they win over a preset NAME left behind on the document.
  if (preset && (version < 2 || !(t.width && t.height))) return preset;
  const ratio = (t.request as { upscaler_ratio?: string } | undefined)?.upscaler_ratio ?? 'x2';
  const mig = version < 2 ? (V1_UPSCALE[ratio] ?? 1) : 1;
  return {
    w: snap32((t.width ?? NAMED_PRESETS['1080p'].w) * mig),
    h: snap32((t.height ?? NAMED_PRESETS['1080p'].h) * mig)
  };
}

export function readTimelineDoc(t: DirectorTimeline): AdoptedTimeline {
  const fps = t.fps ?? 24;
  const savedOnH3 = t.engine === 'h3';
  const saved = savedCanvas(t);
  const canvas = (savedOnH3 ? null : reframeForH3(saved.w, saved.h)) ?? saved;

  const clips = (t.clips ?? []).map((c) => ({
    ...c,
    // An LTX project can hold video-to-video shots, which H3 has no counterpart for.
    mode: c.mode === 'i2v' ? ('i2v' as const) : ('t2v' as const),
    keyframes: c.keyframes ?? []
  }));
  // Cast first, then prune: a doc whose roster lost a character must not leave shots pointing at
  // it. `normaliseCharacters` also repairs a duplicated `source_id`, the one corruption that would
  // quietly re-label a face.
  const characters = normaliseCharacters(t.characters);
  for (const c of clips) pruneClipCharacters(c, characters);

  const savedStory = t.editor?.story as StoryContext | undefined;

  return {
    savedOnH3,
    // Order is PART OF THE REQUEST (it assigns each reference's `<Picture i>` ordinal), so this is
    // adopted verbatim — never sorted, grouped by kind, or de-duplicated.
    h3References: (t.h3_references ?? []).map((r) => ({ ...r })),
    // Absent on every project saved before generations existed — and on every H3 project whose
    // sections nobody has written yet. Both read as "derive a default packing and leave the
    // sections empty", which is what the packer does with an empty `stored` list.
    //
    // ⚠️ No migration runs here. A generation still carrying the retired `prompt_override` keeps
    // none of it — see the note in `h3-document.ts`. It has no `prompt` key, so it seeds a fresh
    // block from its stored sections on first open, like any other.
    h3Generations: (t.h3_generations ?? []).map((g) => ({ ...g })),
    fps,
    shotSeconds: (t.editor?.shotSeconds as number) ?? Math.round((t.segment_frames ?? 97) / fps),
    width: canvas.w,
    height: canvas.h,
    proxySteps: (t.editor?.proxySteps as number) ?? 8,
    // `=== true` rather than a cast: an absent key, a null and a stray string all have to read as
    // OFF here, because on this flag "unknown" costs GPU time on every step of an 830 s generation.
    h3Preview: t.editor?.h3Preview === true,
    // Filtered to strings rather than cast: a hand-edited doc must not be able to put a number or a
    // null into a `loras[]` the shim validates by NAME — koblem refuses the whole request and the
    // author has no way to see which entry did it.
    h3Loras: Array.isArray(t.editor?.h3Loras)
      ? (t.editor.h3Loras as unknown[]).filter((x): x is string => typeof x === 'string' && !!x)
      : [],
    h3LoraMultipliers: Array.isArray(t.editor?.h3LoraMultipliers)
      ? (t.editor.h3LoraMultipliers as unknown[]).filter(
          (x): x is number => typeof x === 'number' && Number.isFinite(x)
        )
      : [],
    // `> 0` rather than merely present: 0 steps is not a render, and an absent value means "leave
    // it to the engine's own default", which is a different and legitimate state.
    h3Steps:
      typeof t.editor?.h3Steps === 'number' && t.editor.h3Steps > 0
        ? Math.trunc(t.editor.h3Steps)
        : undefined,
    audioKind: t.audio_kind ?? 'none',
    // `replace` for any document written before the field existed, matching the live default: those
    // projects predate H3 taking a soundtrack at all, so there is no other answer they could mean.
    h3SoundtrackMode: t.h3_soundtrack_mode ?? 'replace',
    // Default TRUE, and deliberately not false. Every project this field exists for is one where a
    // song was supplied to a character who performs to it; a document written before the toggle
    // existed was drafted under the guide's audience-only default, which is the defect. Defaulting
    // false would preserve that defect on exactly the projects that have it.
    h3SoundtrackDiegetic: t.h3_soundtrack_diegetic ?? true,
    clips,
    characters,
    lyrics: t.lyrics ?? [],
    critique: {
      enabled: t.critique?.enabled ?? false,
      autoRetake: t.critique?.auto_retake ?? false,
      maxRetakes: t.critique?.max_retakes ?? 2,
      threshold: t.critique?.threshold ?? 0.6
    },
    pxPerSec: (t.editor?.pxPerSec as number) ?? 80,
    story: savedStory
      ? {
          backstory: savedStory.backstory ?? '',
          tone: savedStory.tone ?? '',
          rules: savedStory.rules ?? '',
          references: savedStory.references ?? []
        }
      : emptyStory(),
    ...(typeof t.editor?.autoBrief === 'string' ? { autoBrief: t.editor.autoBrief } : {}),
    summary: typeof t.editor?.summary === 'string' ? t.editor.summary : null,
    summaryStale: t.editor?.summaryStale === true,
    chatMessages: Array.isArray(t.editor?.chatMessages) ? (t.editor.chatMessages as ChatMsg[]) : []
  };
}
