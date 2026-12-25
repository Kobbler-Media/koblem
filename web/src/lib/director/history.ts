/**
 * The editor's undo stack: what one step HOLDS, and what restoring it means.
 *
 * A snapshot holds the cloned clip OBJECTS, never a serialisation of them. Clips carry base64
 * assets — storyboard stills, i2v scene images, keyframe pins, per-shot audio — and those are immutable strings, so a structured clone shares each one by reference.
 * `JSON.stringify` instead materialises a fresh multi-megabyte copy of every asset in the project
 * — once per pause in typing (the 450ms commit debounce), with 80 of the results retained. That is
 * what made the editor drag on projects with only a handful of shots: the cost tracked the assets
 * attached to them, not the shot count, and the retained stack multiplied it by 80.
 */

import type { DirectorClip } from '#lib/api/client.ts';
import { clipCastSignature } from './characters';

/** The document state one undo step restores. */
export interface Snapshot {
  clips: DirectorClip[];
  sig: string;
}

/**
 * Cheap identity for de-duping consecutive snapshots. Covers every field the editor can change
 * and reduces each asset to its LENGTH — swapping an asset for a different one of exactly the
 * same size is indistinguishable here, which costs at most one redundant undo step and never
 * touches the payload bytes.
 */
export function histSig(clips: DirectorClip[]): string {
  const n = (v: string | null | undefined) => (v ? v.length : 0);
  return clips
    .map((c) =>
      [
        c.id,
        c.prompt,
        c.idea ?? '',
        c.gist ?? '',
        c.mode,
        c.seconds,
        c.new_scene ? 1 : 0,
        n(c.image_b64),
        n(c.snapshot_b64),
        c.references?.length ?? 0,
        // Enabling/disabling a character changes what renders, so it has to be an undo step. The
        // ids, not the count: swapping one character for another must not look identical — and
        // `*` for the implicit all-on default, so materialising it into an explicit list is still
        // a visible change rather than being coalesced away.
        clipCastSignature(c),
        c.keyframes.map((k) => `${k.seconds}:${k.label ?? ''}:${n(k.image_b64)}`).join(',')
      ].join('\u0001')
    )
    .join('\u0002');
}

export function snapshotOf(clips: DirectorClip[]): Snapshot {
  return { clips, sig: histSig(clips) };
}

/** How many steps are retained. Assets are shared by reference, so the cost is the containers. */
export const HISTORY_LIMIT = 80;

/** Push a step, folding a no-op edit into the one before it and trimming to {@link HISTORY_LIMIT}. */
export function pushSnapshot(
  stack: Snapshot[],
  index: number,
  snap: Snapshot,
  limit = HISTORY_LIMIT
): { stack: Snapshot[]; index: number } {
  if (index >= 0 && stack[index]?.sig === snap.sig) return { stack, index };
  const next = [...stack.slice(0, index + 1), snap].slice(-limit);
  return { stack: next, index: next.length - 1 };
}

/**
 * Read one step back out.
 *
 * Clones on the way out, so the stack entry stays pristine when the restored clips are then edited
 * (and re-applied by a redo). Fresh containers, but the base64 assets are carried across by
 * reference — a structuredClone here would undo the whole point of the snapshot shape above.
 */
export function restore(snap: Snapshot): DirectorClip[] {
  return snap.clips.map((c) => ({
    ...c,
    keyframes: c.keyframes.map((k) => ({ ...k })),
    ...(c.references ? { references: c.references.map((r) => ({ ...r })) } : {})
  }));
}
