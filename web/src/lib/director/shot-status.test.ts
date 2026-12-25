import { describe, expect, it } from 'vitest';
import { shotStatusIn } from './shot-status';

describe('shotStatusIn', () => {
  const shot = { prompt: 'one' };

  it('a prompt-less shot is never rendered', () => {
    expect(shotStatusIn({ prompt: '  ' }, { delivered: ['block'], live: null }, 0)).toBe('none');
  });

  it('nothing delivered means nothing rendered', () => {
    expect(shotStatusIn(shot, { delivered: [], live: null }, 0)).toBe('none');
  });

  /** The delivered entry is the composed block for the whole generation, never the shot's own text,
   *  so its presence is the whole answer. */
  it('is rendered once its generation was delivered, whatever the text says', () => {
    expect(shotStatusIn(shot, { delivered: ['block'], live: null }, 0)).toBe('ok');
    expect(shotStatusIn(shot, { delivered: ['block'], live: null }, 1)).toBe('none');
  });

  /** Mid-render the delivered list is the PREVIOUS render's; a shot whose partial has landed is done
   *  and everything else is in the queue. */
  it('reads a live render instead of the previous one', () => {
    const live = { delivered: ['x', 'y'], live: [{ index: 0 }] };
    expect(shotStatusIn(shot, live, 0)).toBe('ok');
    expect(shotStatusIn(shot, live, 1)).toBe('busy');
  });

  it('reports busy even before any partial has landed', () => {
    expect(shotStatusIn(shot, { delivered: [], live: [] }, 0)).toBe('busy');
  });
});
