import { describe, expect, it } from 'vitest';
import { SIZE_TIERS, snap32 } from './resolution';

describe('snap32', () => {
  it.each([
    [1920, 1920],
    [1080, 1088],
    [0, 32],
    [-40, 32],
    [17, 32]
  ])('snaps %s to %s', (input, want) => {
    expect(snap32(input)).toBe(want);
  });

  it('never returns a non-multiple for junk input', () => {
    expect(snap32(NaN)).toBe(32);
  });
});

describe('SIZE_TIERS', () => {
  it('offers only sizes already on the grid', () => {
    for (const t of SIZE_TIERS) expect([snap32(t.w), snap32(t.h)]).toEqual([t.w, t.h]);
  });
});
