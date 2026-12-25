import { describe, expect, it } from 'vitest';
import {
  clipKey,
  harvestSettled,
  jobClipKey,
  mediaIsFragment,
  planCutHydration,
  planHydration,
  type HeldClip,
  type RenderRowLike
} from './renders';

function row(
  tier: string,
  shot_index: number,
  source_job_id: string | null = 'job-1',
  created_at = '2026-07-31T10:00:00Z'
): RenderRowLike {
  return { tier, shot_index, source_job_id, created_at, url: `/renders/${tier}/${shot_index}` };
}

function held(index: number, key: string): HeldClip {
  return { index, url: `blob:${key}`, key };
}

/** A clip that was DOWNLOADED from a row (rather than streamed off a live render). */
function fetched(r: RenderRowLike): HeldClip {
  return { index: r.shot_index, url: `blob:${clipKey(r)}`, key: clipKey(r) };
}

describe('planHydration', () => {
  /** The whole point of the tier: a phone opening a project with an existing final render must not
   *  pull 12 shots at 1.4–19.5 MB each to display 512×288 previews. */
  it('downloads only the tier this client renders in', () => {
    const rows = [row('final', 0), row('final', 1), row('proxy', 0), row('proxy', 1)];

    const proxy = planHydration(rows, 'proxy', []);
    expect(proxy.fetch.map((r) => r.url)).toEqual(['/renders/proxy/0', '/renders/proxy/1']);

    const final = planHydration(rows, 'final', []);
    expect(final.fetch.map((r) => r.url)).toEqual(['/renders/final/0', '/renders/final/1']);
  });

  /** The post-render re-read: the tab that watched the render already holds those exact bytes, so
   *  it must cost rows and nothing else. */
  it('keeps the clips it streamed live off the render that produced them', () => {
    const rows = [row('proxy', 0), row('proxy', 1), row('proxy', 2, 'job-2')];
    const plan = planHydration(rows, 'proxy', [
      held(0, jobClipKey('job-1', 0)),
      held(1, jobClipKey('job-1', 1))
    ]);

    expect(plan.fetch.map((r) => r.shot_index)).toEqual([2]);
    expect(plan.keep.map((h) => h.index)).toEqual([0, 1]);
    expect(plan.drop).toEqual([]);
  });

  /** A re-roll is a NEW take of that shot: same index, different producing render, new bytes. */
  it('re-fetches a shot whose take changed, and revokes the old blob', () => {
    const plan = planHydration([row('proxy', 0, 'job-retake')], 'proxy', [
      held(0, jobClipKey('job-1', 0))
    ]);
    expect(plan.fetch.map((r) => r.shot_index)).toEqual([0]);
    expect(plan.keep).toEqual([]);
    expect(plan.drop).toEqual(['blob:job:job-1:0']);
  });

  /** A full run replaces the tier; shots the new run does not cover are gone, not stale. */
  it('drops held clips no row backs any more', () => {
    const plan = planHydration([row('proxy', 0)], 'proxy', [
      held(0, jobClipKey('job-1', 0)),
      held(1, jobClipKey('job-1', 1))
    ]);
    expect(plan.fetch).toEqual([]);
    expect(plan.drop).toEqual(['blob:job:job-1:1']);
  });

  /** Switching tier and back must not re-download what the first switch already pulled. */
  it('keeps clips it downloaded from unchanged rows', () => {
    const rows = [row('final', 0), row('final', 1)];
    const plan = planHydration(rows, 'final', rows.map(fetched));
    expect(plan.fetch).toEqual([]);
    expect(plan.keep.map((h) => h.index)).toEqual([0, 1]);
    expect(plan.drop).toEqual([]);
  });

  /** A row from before takes existed names no render, so a clip streamed off one cannot stand in
   *  for it — it is pulled rather than assumed. */
  it('never matches a live-streamed clip against an unattributable row', () => {
    const plan = planHydration([row('proxy', 0, null)], 'proxy', [held(0, jobClipKey('job-1', 0))]);
    expect(plan.fetch.map((r) => r.shot_index)).toEqual([0]);
    expect(plan.drop).toEqual(['blob:job:job-1:0']);
  });
});

describe('planCutHydration', () => {
  it('keeps the stitched cut it just streamed', () => {
    const rows = [row('proxy', -1), row('proxy', 0)];
    expect(
      planCutHydration(rows, 'proxy', { url: 'blob:cut', key: jobClipKey('job-1', -1) })
    ).toEqual({ fetch: null, keep: true, drop: null });
  });

  /** Picking a take rebuilds the cut IN PLACE: same producing id, same file name, new bytes. Only
   *  the write time tells them apart, so a key without it would pin the first rebuild forever. */
  it('re-fetches a cut rebuilt in place', () => {
    const first = row('proxy', -1, 'rebuild:proxy', '2026-07-31T10:00:00Z');
    const second = row('proxy', -1, 'rebuild:proxy', '2026-07-31T10:05:00Z');
    expect(planCutHydration([first], 'proxy', fetched(first)).keep).toBe(true);

    const again = planCutHydration([second], 'proxy', fetched(first));
    expect(again.keep).toBe(false);
    expect(again.fetch?.shot_index).toBe(-1);
    expect(again.drop).toBe(`blob:${clipKey(first)}`);
  });

  it('has nothing to play when the tier has no stitched cut', () => {
    expect(planCutHydration([row('final', -1)], 'proxy', null)).toEqual({
      fetch: null,
      keep: false,
      drop: null
    });
  });
});

describe('harvestSettled', () => {
  /** `/active` holds a finished render until its harvest lands — that signal is what replaces the
   *  client's blind 2s sleep. */
  it('waits while a render of this project is still persisting', () => {
    expect(harvestSettled([{ project_id: 'p1', harvesting: true }], 'p1')).toBe(false);
    expect(harvestSettled([{ project_id: 'p2', harvesting: true }], 'p1')).toBe(true);
    expect(harvestSettled([], 'p1')).toBe(true);
  });

  /** A render still RUNNING is not rewriting the durable rows, so opening the project must not sit
   *  and wait on it — that would stall every load made while another device renders. */
  it('does not wait on a render that is merely in flight', () => {
    expect(harvestSettled([{ project_id: 'p1', harvesting: false }], 'p1')).toBe(true);
    expect(harvestSettled([{ project_id: 'p1' }], 'p1')).toBe(true);
  });
});

describe('mediaIsFragment', () => {
  /** A resume/retake on an engine that does not splice the tail: known one dispatch before the
   *  first poll, which is the whole reason the prediction is kept. */
  it('takes the dispatcher word before any job body exists', () => {
    expect(mediaIsFragment(true, undefined)).toBe(true);
    expect(mediaIsFragment(true, null)).toBe(true);
  });

  /** THE GAP THIS EXISTS FOR: a FULL render whose concatenation failed. Nothing about the engine
   *  predicts it, so the dispatcher says "not a fragment" and only the job says otherwise. */
  it('adopts a partial reported by a render nobody predicted would be one', () => {
    expect(mediaIsFragment(false, true)).toBe(true);
  });

  /** A false/absent flag must read as "nothing to add", never as a correction.
   *  ⚠️ An H3 single-generation retake is NOT an example any more: koblem ORs the job's shot offset
   *  into the status body (`LtxJob::delivers_fragment`), so a client that only watched it is told. */
  it('never lets a silent engine unset the dispatcher', () => {
    expect(mediaIsFragment(true, false)).toBe(true);
  });

  it('leaves an ordinary full render alone', () => {
    expect(mediaIsFragment(false, false)).toBe(false);
    expect(mediaIsFragment(false, undefined)).toBe(false);
  });
});
