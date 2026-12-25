import { describe, expect, it } from 'vitest';
import type { DirectorClip } from '#lib/api/client.ts';
import { pushSnapshot, restore, snapshotOf, type Snapshot } from './history';

function clip(id: string, over: Partial<DirectorClip> = {}): DirectorClip {
  return { id, prompt: id, mode: 't2v', seconds: 4, keyframes: [], ...over };
}

/** The stack as the editor drives it: push, then step back. */
function stackOf(...snaps: Snapshot[]) {
  let stack: Snapshot[] = [];
  let index = -1;
  for (const s of snaps) ({ stack, index } = pushSnapshot(stack, index, s));
  return { stack, index };
}

describe('snapshots', () => {
  it('de-dupes a step that changed nothing', () => {
    const clips = [clip('a')];
    const { stack } = stackOf(snapshotOf(clips), snapshotOf(clips));
    expect(stack).toHaveLength(1);
  });

  it('drops the redo tail when a step is pushed after an undo', () => {
    const { stack } = stackOf(snapshotOf([clip('a')]), snapshotOf([clip('a'), clip('b')]));
    const after = pushSnapshot(stack, 0, snapshotOf([clip('c')]));
    expect(after.stack.map((s) => s.clips.map((c) => c.id))).toEqual([['a'], ['c']]);
    expect(after.index).toBe(1);
  });

  it('retains only the last `limit` steps', () => {
    let stack: Snapshot[] = [];
    let index = -1;
    for (let i = 0; i < 10; i++) {
      ({ stack, index } = pushSnapshot(stack, index, snapshotOf([clip(`c${i}`)]), 4));
    }
    expect(stack).toHaveLength(4);
    expect(stack[0].clips[0].id).toBe('c6');
    expect(index).toBe(3);
  });
});

describe('restore', () => {
  it('hands back containers the editor may mutate without touching the stack', () => {
    const snap = snapshotOf([
      clip('a', { keyframes: [{ seconds: 1, image_b64: 'x' }], references: [] })
    ]);
    const back = restore(snap);
    back[0].prompt = 'edited';
    back[0].keyframes[0].seconds = 3;
    expect(snap.clips[0].prompt).toBe('a');
    expect(snap.clips[0].keyframes[0].seconds).toBe(1);
  });
});
