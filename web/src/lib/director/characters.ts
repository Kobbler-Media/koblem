import { uid } from '@koblibs/ui';
import {
  DIRECTOR_FIRST_SOURCE_ID,
  type DirectorCharacter,
  type DirectorClip,
  type LtxCastMember
} from '#lib/api/client.ts';

/**
 * The project cast an LTX project brought with it. Nothing on MiniMax-H3 conditions on a character
 * sheet — references do that job — but each character's name and appearance sentence still brief the
 * prompt writer, so the roster is kept, read and saved back.
 */

/** The next free identity tag: above every tag already issued, so no character is relabelled. */
function nextSourceId(characters: DirectorCharacter[]): number {
  return characters.reduce(
    (max, c) => Math.max(max, (c.source_id ?? 0) + 1),
    DIRECTOR_FIRST_SOURCE_ID
  );
}

/**
 * Repair a loaded roster in place-ish (returns a new array): fill in ids and any missing/duplicate
 * `source_id`. A duplicate is the one corruption that must never survive a load — two characters
 * sharing a tag is exactly the failure the whole design exists to prevent — so the later one is
 * pushed to a fresh tag rather than left alone.
 */
export function normaliseCharacters(
  characters: DirectorCharacter[] | undefined
): DirectorCharacter[] {
  const out: DirectorCharacter[] = [];
  for (const c of characters ?? []) {
    const fixed: DirectorCharacter = { ...c, id: c.id || uid() };
    const clash =
      !Number.isFinite(fixed.source_id) ||
      fixed.source_id < DIRECTOR_FIRST_SOURCE_ID ||
      out.some((o) => o.source_id === fixed.source_id);
    if (clash) fixed.source_id = nextSourceId(out);
    out.push(fixed);
  }
  return out;
}

/**
 * The cast IN one shot, in roster order (so tags come out ascending).
 *
 * ## `character_ids` absent means EVERY character, not none
 *
 * The cast is a per-shot ENABLE list with an all-on default, and the three states are distinct:
 *
 * | `character_ids` | meaning |
 * |---|---|
 * | `undefined` | every character in the project (the default a new shot gets) |
 * | `[]`        | explicitly none — the user turned them all off |
 * | `[a, c]`    | exactly those |
 */
export function clipCharacters(
  clip: Pick<DirectorClip, 'character_ids'>,
  characters: DirectorCharacter[]
): DirectorCharacter[] {
  const ids = clip.character_ids;
  if (ids === undefined) return characters;
  if (ids.length === 0) return [];
  return characters.filter((c) => ids.includes(c.id));
}

/**
 * A shot's cast selection as an undo/dirty signature. `*` for the implicit default, so materialising
 * "all" into an explicit list is still seen as a change and isn't coalesced away.
 */
export function clipCastSignature(clip: Pick<DirectorClip, 'character_ids'>): string {
  return clip.character_ids === undefined ? '*' : clip.character_ids.join('+');
}

/**
 * Drop ids of characters that no longer exist, so a deleted cast member can't linger.
 *
 * A shot left with nothing keeps `[]`, and one on the implicit default keeps `undefined`: collapsing
 * an emptied list back to `undefined` would silently turn "none of them" into "all of them", which
 * is the exact inversion the three-state encoding exists to prevent.
 */
export function pruneClipCharacters(clip: DirectorClip, characters: DirectorCharacter[]): void {
  if (clip.character_ids === undefined) return;
  const live = new Set(characters.map((c) => c.id));
  clip.character_ids = clip.character_ids.filter((id) => live.has(id));
}

/**
 * The cast as the LLM prompt writers need it: a name to call each character by and the appearance
 * sentence they must reproduce character-for-character.
 *
 * Characters with neither are dropped — there is nothing for the writer to hold — so a project that
 * has not filled any of this in sends nothing and every draft stays byte-identical.
 */
export function castForPrompting(characters: DirectorCharacter[]): LtxCastMember[] {
  return characters
    .map((c) => ({
      name: c.name?.trim() ?? '',
      appearance: c.identity?.trim() ?? '',
      source_id: c.source_id
    }))
    .filter((c) => c.name || c.appearance);
}

/** The cast of ONE shot, for the per-shot draft path. */
export function castForClip(
  clip: Pick<DirectorClip, 'character_ids'>,
  characters: DirectorCharacter[]
): LtxCastMember[] {
  return castForPrompting(clipCharacters(clip, characters));
}
