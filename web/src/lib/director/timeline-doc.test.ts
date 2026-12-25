import { describe, expect, it } from 'vitest';
import type { DirectorTimeline } from '#lib/api/client.ts';
import { readTimelineDoc } from './timeline-doc';

const doc = (over: Partial<DirectorTimeline> = {}): DirectorTimeline =>
  ({ version: 2, clips: [], ...over }) as DirectorTimeline;

describe('readTimelineDoc — canvas', () => {
  /** A v1 doc stored the BASE pass, so read verbatim it opens at half the size it was saved at. */
  it('scales a v1 canvas up by its saved upscaler ratio', () => {
    const out = readTimelineDoc(
      doc({
        version: 1,
        engine: 'h3',
        width: 640,
        height: 384,
        request: { segments: [], upscaler_ratio: 'x2' },
        editor: { resPreset: 'custom' }
      } as never)
    );
    expect(out).toMatchObject({ width: 1280, height: 768 });
  });

  it('keeps saved dims over a stale preset name', () => {
    const out = readTimelineDoc(
      doc({ engine: 'h3', width: 1344, height: 768, editor: { resPreset: '1080p' } })
    );
    expect(out).toMatchObject({ width: 1344, height: 768 });
  });

  it('leaves an H3 canvas alone, however large', () => {
    const out = readTimelineDoc(doc({ engine: 'h3', width: 1920, height: 1088 }));
    expect(out).toMatchObject({ width: 1920, height: 1088 });
  });
});

describe('readTimelineDoc — a project saved for LTX', () => {
  it.each(['ltx', 'ltx25', undefined])('opens one saved as %s with its shots', (engine) => {
    const out = readTimelineDoc(
      doc({
        engine,
        width: 1920,
        height: 1088,
        clips: [{ id: 'a', prompt: 'p', mode: 'v2v_edit', seconds: 4, keyframes: [] }]
      } as never)
    );
    expect(out.savedOnH3).toBe(false);
    expect(out).toMatchObject({ width: 1344, height: 768 });
    expect(out.clips).toMatchObject([{ id: 'a', prompt: 'p', mode: 't2v', seconds: 4 }]);
    expect(out.h3References).toEqual([]);
  });
});

describe('readTimelineDoc — H3 content', () => {
  /** Order is part of the request — it assigns each reference's ordinal — so it is read verbatim. */
  it('reads an h3 project and keeps its references in document order', () => {
    const out = readTimelineDoc(
      doc({
        engine: 'h3',
        h3_references: [
          { id: 'b', kind: 'image', image: 'two' },
          { id: 'a', kind: 'audio', audio: 'one' }
        ]
      })
    );
    expect(out.savedOnH3).toBe(true);
    expect(out.h3References.map((r) => r.id)).toEqual(['b', 'a']);
  });

  /**
   * Generations carry the AUTHORED sections and nothing else — the packing is re-derived from the
   * clips on every render of the editor. Absent (every project saved before they existed) reads as
   * an empty list, which the packer turns into a default packing with empty sections.
   */
  it('reads the authored generation sections, and absent as none', () => {
    expect(readTimelineDoc(doc({ engine: 'h3' })).h3Generations).toEqual([]);
    const out = readTimelineDoc(
      doc({
        engine: 'h3',
        h3_generations: [{ id: 'g0', clip_ids: ['a'], overall_soundscape: 'Rain on the awning.' }]
      })
    );
    expect(out.h3Generations[0].overall_soundscape).toBe('Rain on the awning.');
  });
});

describe('readTimelineDoc — defaults for fields added later', () => {
  it('defaults the dailies review off, so an existing project renders as it always did', () => {
    expect(readTimelineDoc(doc()).critique).toEqual({
      enabled: false,
      autoRetake: false,
      maxRetakes: 2,
      threshold: 0.6
    });
  });

  it('derives the shot length from the frame count when the editor blob has none', () => {
    expect(readTimelineDoc(doc({ fps: 24, segment_frames: 193 })).shotSeconds).toBe(8);
    expect(readTimelineDoc(doc()).shotSeconds).toBe(4);
  });
});

describe('readTimelineDoc — editor blob', () => {
  /** An auto-direct plan echoes no brief, so the user's typed one has to survive adopting the plan
   *  it produced. */
  it('omits the brief entirely when the doc has none', () => {
    expect('autoBrief' in readTimelineDoc(doc())).toBe(false);
    expect(readTimelineDoc(doc({ editor: { autoBrief: 'a chase' } })).autoBrief).toBe('a chase');
  });

  it('fills in every story field a partial blob is missing', () => {
    const out = readTimelineDoc(doc({ editor: { story: { backstory: 'b' } } }));
    expect(out.story).toEqual({ backstory: 'b', tone: '', rules: '', references: [] });
  });

  it('ignores a chat log that is not a list', () => {
    expect(readTimelineDoc(doc({ editor: { chatMessages: 'nope' } })).chatMessages).toEqual([]);
  });

  it('only trusts a summary that is a string', () => {
    expect(readTimelineDoc(doc({ editor: { summary: 7 } })).summary).toBeNull();
    expect(readTimelineDoc(doc({ editor: { summary: 'a synopsis' } })).summary).toBe('a synopsis');
  });
});

describe('readTimelineDoc — cast', () => {
  /** A doc whose roster lost a character must not leave shots pointing at it. */
  it('prunes shots that name a character the roster no longer has', () => {
    const out = readTimelineDoc(
      doc({
        characters: [
          {
            id: 'keep',
            name: 'Mia',
            source_id: 1,
            sheet_b64: null,
            identity: '',
            introduced_by: null
          }
        ],
        clips: [
          {
            id: 'a',
            prompt: 'p',
            mode: 't2v',
            seconds: 4,
            keyframes: [],
            character_ids: ['keep', 'gone']
          }
        ]
      })
    );
    expect(out.clips[0].character_ids).toEqual(['keep']);
  });

  it('fills in missing keyframe arrays', () => {
    const out = readTimelineDoc(
      doc({ clips: [{ id: 'a', prompt: 'p', mode: 't2v', seconds: 4 }] as never })
    );
    expect(out.clips[0].keyframes).toEqual([]);
  });
});
