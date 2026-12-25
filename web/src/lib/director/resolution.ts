/** Canvas sizes the Director offers, and the grid they sit on. */

const PATCH = 32;

/** The nearest multiple of 32, never below 32. */
export const snap32 = (x: number) => Math.max(PATCH, Math.round((Number(x) || 0) / PATCH) * PATCH);

export interface SizeTier {
  key: string;
  label: string;
  w: number;
  h: number;
}

export const SIZE_TIERS: SizeTier[] = [
  { key: '720p', w: 1280, h: 736, label: '720p' },
  { key: '1080p', w: 1920, h: 1088, label: '1080p' },
  { key: '1440p', w: 2560, h: 1440, label: '1440p (large)' }
];
