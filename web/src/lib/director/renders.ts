/**
 * Which persisted clips a Director client actually downloads, kept out of the component so the
 * rules that decide how many megabytes a phone pulls are testable on their own.
 *
 * Two rules live here:
 *  - the TIER governs downloads, not just what is displayed (see `tier.ts`: a `final` shot is
 *    1.4–19.5 MB and the proxy tier exists to not fetch it), and
 *  - a clip already held is never fetched again. A client that WATCHED a render holds the exact
 *    bytes the harvest then persisted, so the re-read that follows every render must cost rows, not
 *    the whole render set a second time.
 */

import type { RenderTier } from './tier';

/** The identity of one persisted clip: the render that produced it, plus which shot it is. */
export interface RenderRowLike {
  tier: string;
  shot_index: number;
  url: string;
  created_at: string;
  source_job_id?: string | null;
}

/** A clip this client has already downloaded, tagged with the identity it was fetched for. */
export interface HeldClip {
  index: number;
  url: string;
  /** [`clipKey`] of the row it was downloaded from, or [`jobClipKey`] of the render it streamed off. */
  key: string;
}

/**
 * Identity of a persisted clip: the producing render, the shot, and WHEN it was written.
 *
 * The timestamp is not redundant. A rebuilt cut is deliberately one take that replaces itself — same
 * producing id, same file name, new bytes — so without it, picking a different take twice would keep
 * showing the first rebuild.
 */
export function clipKey(row: RenderRowLike): string {
  return `row:${row.source_job_id || '?'}:${row.shot_index}:${row.created_at}`;
}

/** Identity of a clip streamed live off a render, before any row exists for it. */
export function jobClipKey(jobId: string, index: number): string {
  return `job:${jobId}:${index}`;
}

/**
 * Whether a held clip already IS this row's bytes.
 *
 * A live-streamed clip matches by render + shot rather than by exact key: it is the same file the
 * harvest then copies out, which is the whole reason a completed render does not have to download
 * everything it just streamed. It deliberately cannot match a rebuilt cut or an unattributable row,
 * neither of which names a render this client watched.
 */
function holds(key: string, row: RenderRowLike): boolean {
  if (key.startsWith('row:')) return key === clipKey(row);
  const cut = key.lastIndexOf(':');
  const jobId = key.slice('job:'.length, cut);
  return (
    !!row.source_job_id &&
    row.source_job_id === jobId &&
    key.slice(cut + 1) === String(row.shot_index)
  );
}

export interface HydrationPlan<T> {
  /** Rows to download. */
  fetch: T[];
  /** Held clips that are still current, in shot order. */
  keep: HeldClip[];
  /** Object URLs to revoke — held clips no longer backed by a row. */
  drop: string[];
}

/** Per-shot plan for one tier. Rows of other tiers are ignored: they are not this client's to pull. */
export function planHydration<T extends RenderRowLike>(
  rows: T[],
  tier: RenderTier,
  held: HeldClip[]
): HydrationPlan<T> {
  const mine = rows
    .filter((r) => r.tier === tier && r.shot_index >= 0)
    .sort((a, b) => a.shot_index - b.shot_index);
  const matched = mine.map((r) => ({ row: r, clip: held.find((h) => holds(h.key, r)) ?? null }));
  const kept = new Set(matched.map((m) => m.clip).filter((c): c is HeldClip => !!c));
  return {
    fetch: matched.filter((m) => !m.clip).map((m) => m.row),
    keep: matched.map((m) => m.clip).filter((c): c is HeldClip => !!c),
    drop: held.filter((h) => !kept.has(h)).map((h) => h.url)
  };
}

/** The same for the stitched cut of one tier (`shot_index === -1`). */
export function planCutHydration<T extends RenderRowLike>(
  rows: T[],
  tier: RenderTier,
  held: { url: string; key: string } | null
): { fetch: T | null; keep: boolean; drop: string | null } {
  const row = rows.find((r) => r.tier === tier && r.shot_index === -1) ?? null;
  if (row && held && holds(held.key, row)) return { fetch: null, keep: true, drop: null };
  return { fetch: row, keep: false, drop: held?.url ?? null };
}

/** One in-flight (or still-persisting) render, as `/active` reports it. */
export interface ActiveJobLike {
  project_id: string;
  /** True once the render is over and only its harvest into the durable rows is outstanding. */
  harvesting?: boolean;
}

/**
 * Whether a project's durable renders are safe to read.
 *
 * A render that is still RUNNING does not block them — its output is not in the table yet and
 * nothing is being rewritten. What blocks them is the harvest, which the server reports until it
 * lands. The client used to sleep a flat 2s after every completion and hope, which is both slower
 * than needed and not actually a guarantee: a full run's harvest replaces the tier's whole set, and
 * reading it mid-swap showed a half-populated project.
 */
export function harvestSettled(items: ActiveJobLike[], projectId: string): boolean {
  return !items.some((j) => j.project_id === projectId && j.harvesting);
}

/**
 * Does this render's `/media` hold only PART of the timeline — i.e. must it never be adopted as the
 * stitched cut?
 *
 * 🔴 Two unrelated situations, and neither source can answer for both:
 *
 *  - a retake or a continue, whose media is the rendered window. `predicted` covers this one, from
 *    DISPATCH — a poll earlier than any job body, which matters because by
 *    the time the flag lands the fragment would already have replaced a good four-minute cut.
 *  - a full render whose ffmpeg concatenation failed, whose media is segment 0 alone. A RUNTIME
 *    failure, so no capability can predict it: `reported` is the only account of it.
 *
 * Hence the OR, and hence `reported === false` never clears `predicted`. A
 * missing or false flag is "nothing to add", never "the dispatcher was wrong".
 */
export function mediaIsFragment(predicted: boolean, reported: boolean | null | undefined): boolean {
  return predicted || reported === true;
}
