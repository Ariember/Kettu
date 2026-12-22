// The rule for a row imported again under the same key, shared by the database and the tests.

import type { UsageRow } from './model'
import { keepsNewerNative } from './native-stats'

/**
 * Whether `next` replaces `stored`: a message read half-written grows when a later scan finds
 * more of it, or gains a resolved model or reported cost once later records provide them.
 */
export function keepsNewer(stored: UsageRow, next: UsageRow): boolean {
  return keepsNewerNative(stored, next)
}
