/**
 * Writing EVERY render unit's prompt in one go, one call per unit.
 *
 * 🔴 **It cannot mint anything.** The generations are DERIVED from the clips by `packGenerations`
 * and never stored as a packing, so the pass re-prompts a timeline; it does not lay one out. Laying
 * one out is `planDirectorTimeline` (auto-direct).
 */

/** The most units one pass will take on. Past it the editor says so and points at `Draft all`. */
export const SCRIPT_PASS_MAX_UNITS = 24;

export interface ScriptPassUnit {
  /** Generation id. */
  id: string;
  /** What this unit RENDERS at — the snapped duration, not the authored sum. */
  seconds: number;
  /** What each part of this unit is FOR, in order. Empty strings keep their position. */
  parts: string[];
}
