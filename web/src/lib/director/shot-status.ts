/**
 * Per-shot render state: what the dot on a shot says.
 *
 * There is no per-clip job state in the wire model, so this reads it off what the tier has
 * delivered. The unit is the GENERATION, and what is held for one is the composed schema block for
 * every shot packed into it — so an entry means RENDERED and its absence means NOT rendered. "You
 * edited this since it rendered" is not decidable at shot granularity and is not claimed.
 */

import type { ShotRenderStatus } from './shot-list';

/** One tier's view of what has been rendered. */
export interface TierProgress {
  /** The prompts that tier's last render delivered, one per generation. */
  delivered: string[];
  /**
   * The generations already delivered by a render of this tier that is streaming into THIS editor,
   * or null when nothing of ours is in flight. A render belonging to another project must pass null:
   * its progress says nothing about our shots.
   */
  live: { index: number }[] | null;
}

/** @param generationIndex The generation the shot is packed into. */
export function shotStatusIn(
  clip: { prompt: string },
  tier: TierProgress,
  generationIndex: number
): ShotRenderStatus {
  if (!clip.prompt.trim()) return 'none';
  // Mid-render, a shot whose progressive partial already landed is done.
  if (tier.live) return tier.live.some((x) => x.index === generationIndex) ? 'ok' : 'busy';
  return tier.delivered[generationIndex] ? 'ok' : 'none';
}
