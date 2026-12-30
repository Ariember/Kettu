// Building a disabled host snapshot must not load listeners or relay transports.
import type { SettingsFile } from '@shared/settings'
import type { WireHostingRelay } from './live-hosting-relay'

type Remote = SettingsFile['remote']

export function enabledSlot(remote: Remote, slot: string): boolean {
  if (slot === 'official') return remote.officialRelay
  if (slot === 'community') return remote.communityRelay
  return remote.ownRelays.some((entry) => entry.enabled && slot === 'own:' + entry.id)
}

export function slotInfo(remote: Remote, slot: string) {
  const own = remote.ownRelays.find((entry) => 'own:' + entry.id === slot)
  return {
    slot,
    enabled: enabledSlot(remote, slot),
    ...(own
      ? { name: own.name || own.url, url: own.url, alias: own.name ?? '', pinned: own.pin !== null }
      : {}),
  }
}

export function idleRelay(remote: Remote): WireHostingRelay {
  return {
    mode: remote.relayMode,
    webhookRelayId: remote.webhookRelayId ?? null,
    discoverable: remote.discoverable,
    listed: false,
    measuring: false,
    pools: remote.relayOrder.map((slot) => ({
      ...slotInfo(remote, slot),
      state: 'off',
      connected: 0,
      rtt: null,
      nodes: [],
    })),
  }
}
