import type {
  HostRelay,
  OwnRelayEndpoint,
  RelayGroup,
  RelayPolicy,
  RelayRoutingMode,
} from '@shared/remote/relay'

export interface BuildHostRelayInput {
  relayId: string | null
  cloudUrls: string[]
  ownEndpoints: OwnRelayEndpoint[]
  groups: RelayGroup[]
  officialEnabled: boolean
  communityEnabled: boolean
  ownRelayCount: number
  relayMode: RelayRoutingMode
  policy: RelayPolicy
  /** When true, keeps binary pairing payloads on v2/v3/v4 whenever v5 is not required. */
  forPairing?: boolean
}

/**
 * Builds the `HostRelay` payload for JSON welcomes/`relay.moved` (`forPairing: false`) or binary
 * pairing codes (`forPairing: true`). Keeps returning a valid `HostRelay` whenever cloud groups
 * are active even if `cloudUrls` is empty (e.g., bare-IP pinned official nodes).
 */
export function buildHostRelayPayload(input: BuildHostRelayInput): HostRelay | null {
  const {
    relayId,
    cloudUrls,
    ownEndpoints,
    groups,
    officialEnabled,
    communityEnabled,
    ownRelayCount,
    relayMode,
    policy,
    forPairing = false,
  } = input
  if (!relayId) return null
  const cloudUsable = groups.length > 0
  const primaryOwn = ownEndpoints[0]
  if (!officialEnabled && !communityEnabled && ownEndpoints.length === 0) return null
  const isLegacySimple =
    !officialEnabled &&
    ownRelayCount < 2 &&
    (communityEnabled && ownRelayCount === 1 ? relayMode === 'auto' : relayMode === 'priority')
  const includeExtended = forPairing ? officialEnabled || ownRelayCount >= 2 : !isLegacySimple
  // Expose own relay in `urls` only when no cloud relay is usable and there is a single
  // legacy own relay so older clients never send Kettu tokens to a self-hosted endpoint.
  if (!cloudUsable && primaryOwn) {
    if (!includeExtended && ownEndpoints.length === 1) {
      return {
        id: relayId,
        urls: [primaryOwn.url],
        ...(primaryOwn.pin ? { pin: primaryOwn.pin } : {}),
        own: primaryOwn,
      }
    }
    return {
      id: relayId,
      urls: [],
      own: primaryOwn,
      owns: ownEndpoints,
      groups: [],
      policy,
    }
  }
  if (cloudUsable) {
    return {
      id: relayId,
      urls: cloudUrls,
      ...(primaryOwn ? { own: primaryOwn } : {}),
      ...(ownEndpoints.length > 0 && (includeExtended || ownEndpoints.length > 1)
        ? { owns: ownEndpoints }
        : {}),
      ...(includeExtended ? { groups, policy } : {}),
    }
  }
  return null
}
