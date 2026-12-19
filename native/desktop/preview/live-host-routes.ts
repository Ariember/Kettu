// The settings page sees the names and positions of configured routes.
// Resolve a position against the same host and revision at selection time.
// Relay URLs, account ids, keys and pins stay in the host process.
import { addressKey, parseAddress } from '@shared/remote/address'
import type { DirectAddress } from '@shared/remote/protocol'
import { MAX_HOST_ADDRESSES, type HostStatus, type ClientRelayNodes } from '@shared/remote/hosts'
import {
  buildHostRelayChain,
  classifyHostActiveRoute,
  hostRelayRouteFromSlot,
  parseHostRelayRouteUi,
} from '@shared/remote/relay-ui-model'
import {
  isRegionId,
  localizedRegionName,
  regionGroupOf,
  resolveOfficialRelaySelection,
} from '@shared/remote/relay-regions'
import { PreviewError } from './protocol'

type Clean = (text: unknown, limit: number) => string | null
const time = (n: number | null) =>
  n !== null && Number.isFinite(n) && n >= 0 && n <= 600_000 ? Math.round(n) : null

export function hostRoutes(
  host: HostStatus,
  nodes: ClientRelayNodes | undefined,
  clean: Clean,
  displayed?: Map<string, string[]>,
) {
  const chain = buildHostRelayChain(host, nodes)
  if (chain.length)
    displayed?.set(
      host.id,
      chain.map((item) => item.slot),
    )
  const active = classifyHostActiveRoute(host, nodes)
  const choice = parseHostRelayRouteUi(host.relayRoute, chain)
  return {
    kind: active.kind,
    failover: active.isFailover,
    rtt: time(active.rtt),
    mode: choice.mode,
    chain: chain.map((item) => ({
      name: clean(item.name, 80) ?? (item.origin ? clean(URL.parse(item.origin)?.host, 100) : null),
      kind: item.kind,
      preferred: choice.preferredSlot === item.slot,
      rank: item.rank,
      rtt: time(item.rtt),
      active: item.active,
      desktop: item.supportsRemoteDesktop,
      pinned: item.pinned === true,
    })),
  }
}

export type HostRoutes = ReturnType<typeof hostRoutes>

export function hostMode(
  host: HostStatus,
  nodes: ClientRelayNodes | undefined,
  selection: unknown,
) {
  const chain = buildHostRelayChain(host, nodes)
  if (chain.length < 2) throw new PreviewError('operation_restricted')
  if (selection === 'auto' || selection === 'follow') return selection
  if (
    typeof selection !== 'number' ||
    !Number.isSafeInteger(selection) ||
    selection < 0 ||
    selection >= chain.length
  )
    throw new PreviewError('invalid_request')
  return hostRelayRouteFromSlot(chain[selection]!.slot)
}

export function hostAddresses(values: unknown): DirectAddress[] {
  if (!Array.isArray(values) || !values.length || values.length > MAX_HOST_ADDRESSES)
    throw new PreviewError('invalid_request')
  const seen = new Set<string>()
  const result: DirectAddress[] = []
  for (const raw of values) {
    const address = typeof raw === 'string' && raw.length <= 300 ? parseAddress(raw) : null
    if (!address || seen.has(addressKey(address))) throw new PreviewError('invalid_request')
    seen.add(addressKey(address))
    result.push(address)
  }
  return result
}

export function clientRelayNodes(
  nodes: ClientRelayNodes,
  preference: string,
  locale: string,
  clean: Clean,
) {
  const { orderedNodes, unavailablePreferenceId } = resolveOfficialRelaySelection(
    nodes.official.filter((node) => isRegionId(node.id)),
    preference,
  )
  const relayNodes = orderedNodes.map((node) => ({
    id: node.id,
    name: node.id === 'main' ? null : clean(localizedRegionName(node.name, node.names, locale), 80),
    kind: regionGroupOf(node),
    rtt: time(node.rtt),
    active: node.inUse,
    preferred: preference === 'official:' + node.id,
  }))
  return { relayNodes, ...(unavailablePreferenceId ? { relayPreferenceUnavailable: true } : {}) }
}

export type RelayNodes = ReturnType<typeof clientRelayNodes>['relayNodes']
