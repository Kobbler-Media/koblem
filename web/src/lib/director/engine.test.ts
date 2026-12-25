import { describe, expect, it } from 'vitest';
import {
  H3,
  H3_DEFAULT_CANVAS,
  UNAVAILABLE,
  checkCanvas,
  reframeForH3,
  snapFrames
} from './engine';

describe('reframeForH3', () => {
  it('moves an LTX canvas onto H3s measured shape', () => {
    // 1920×1088 is legal ×32 and 2.02× the area every H3 number was measured at.
    expect(reframeForH3(1920, 1088)).toEqual(H3_DEFAULT_CANVAS);
    // Off-grid counts too, and on its own: 720 is not a multiple of 32.
    expect(reframeForH3(1280, 720)).toEqual(H3_DEFAULT_CANVAS);
  });

  it('leaves a canvas H3 is happy with alone', () => {
    expect(reframeForH3(H3_DEFAULT_CANVAS.w, H3_DEFAULT_CANVAS.h)).toBeNull();
    expect(reframeForH3(1152, 640)).toBeNull();
  });
});

describe('checkCanvas', () => {
  it('refuses an off-grid canvas and offers the nearest legal one', () => {
    const out = checkCanvas(1280, 720);
    expect(out.error).toContain('720 is not');
    expect(out.suggest).toEqual({ w: 1280, h: 736 });
  });

  it('only warns past the measured area', () => {
    const out = checkCanvas(1920, 1088);
    expect(out.error).toBeNull();
    expect(out.warning).toContain('advisory');
  });

  it('offers no preset it would refuse', () => {
    for (const p of H3.canvasPresets) expect(checkCanvas(p.w, p.h).error).toBeNull();
  });
});

describe('snapFrames', () => {
  it.each([
    [120, 124],
    [96, 107],
    [0, 22],
    [360, 362],
    [1000, 362]
  ])('snaps %s up to %s', (frames, want) => {
    expect(snapFrames(frames)).toBe(want);
  });
});

describe('UNAVAILABLE', () => {
  it('says something for every absence', () => {
    for (const note of Object.values(UNAVAILABLE)) expect(note.length).toBeGreaterThan(20);
  });
});
