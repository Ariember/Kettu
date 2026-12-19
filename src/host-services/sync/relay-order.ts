import type { OwnRelayConfig } from '@shared/settings'

function insertOwnRelaySlotInOrder(order: readonly string[], id: string): string[] {
  const slot = `own:${id}`
  const filtered = order.filter((item) => item !== slot)
  const communityIdx = filtered.indexOf('community')
  if (communityIdx >= 0) {
    filtered.splice(communityIdx, 0, slot)
    return filtered
  }
  return [...filtered, slot]
}

function defaultRelayOrderFor(
  nonOwnOrder: readonly string[],
  ownRelays: readonly Pick<OwnRelayConfig, 'id'>[],
): string[] {
  let order = [...nonOwnOrder]
  for (const entry of ownRelays) {
    order = insertOwnRelaySlotInOrder(order, entry.id)
  }
  return order
}

/**
 * Strips default-positioned `own:<id>` slots from `relayOrder` on export so adding or removing
 * per-ID self-hosted relays never mutates `relay-prefs:default` unless the user explicitly reordered them.
 */
export function portableRelayOrder(
  relayOrder: readonly string[],
  ownRelays: readonly Pick<OwnRelayConfig, 'id'>[],
): string[] {
  const nonOwnOrder = relayOrder.filter((slot) => !slot.startsWith('own:'))
  const expectedDefault = defaultRelayOrderFor(nonOwnOrder, ownRelays)
  if (
    expectedDefault.length === relayOrder.length &&
    expectedDefault.every((slot, index) => slot === relayOrder[index])
  ) {
    return nonOwnOrder
  }
  return [...relayOrder]
}

/** Merges a synced `relayOrder` with the local `ownRelays` list without displacing or dropping relays. */
export function mergeSyncedRelayOrder(
  incomingOrder: readonly string[],
  ownRelays: readonly Pick<OwnRelayConfig, 'id'>[],
): string[] {
  const hasExplicitOwnSlot = incomingOrder.some((slot) => slot.startsWith('own:'))
  if (!hasExplicitOwnSlot) {
    return defaultRelayOrderFor(incomingOrder, ownRelays)
  }
  let merged = [...incomingOrder]
  for (const entry of ownRelays) {
    const slot = `own:${entry.id}`
    if (!merged.includes(slot)) {
      merged = insertOwnRelaySlotInOrder(merged, entry.id)
    }
  }
  return merged
}
