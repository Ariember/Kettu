// Inbound relay connections for a single confirmed desktop hosting session.
// Account tokens, self-hosted access keys and the signing seed stay on the Node side.
import {
  RELAY_URL,
  WEB_FEATURE,
  WEBHOOKS_FEATURE,
  hostProfile,
  importRelayKey,
  parseRelayInfo,
  relayHostId,
  relayTokenFamily,
  type HostRelay,
  type RelayGroup,
  type RelayKey,
  type RelayPolicy,
} from '@shared/remote/relay'
import { RelayHost, type RelayHostOptions, type RelayStatus } from '@shared/remote/relay-host'
import { REGION_KEYS } from '@shared/remote/relay-regions'
import { accessKeyEnd } from '@shared/remote/own-relay'
import { relayReport, type OwnRelayReport, type RelayReport } from '@shared/remote/status'
import { webSocketTransport } from '@shared/remote/websocket-transport'
import { orderedEnabledOwnRelays, type OwnRelayConfig, type SettingsFile } from '@shared/settings'
import {
  loadAccessKeys,
  loadRelayKey,
  type IdentityCipher,
} from '../../../src/host-services/remote-identity'
import {
  RELAY_TOKEN_RENEW_MS,
  UNAUTHORIZED_COOLDOWN_MS,
} from '../../../src/host-services/relay-token'
import { buildHostRelayPayload } from '../../../src/remote-host/host-relay'
import { openRelaySocket, readRelayInfo } from '../../../src/remote-host/relay-net'
import { RemoteRegions, type RemoteRegionsOptions } from '../../../src/remote-host/relay-regions'
import { RelaySwitch } from '../../../src/remote-host/relay-switch'
import type { RemoteServer, ServerRegions } from '../../../src/remote-host/server'
import type { RelayAccount } from './live-remote-relay'
import { PreviewError } from './protocol'

type Remote = SettingsFile['remote']
type Grant = Awaited<ReturnType<RelayAccount['relayGrant']>>
type RelayIssue =
  | 'signed_out'
  | 'cloud_disabled'
  | 'unsupported'
  | 'unavailable'
  | 'unauthorized'
  | 'identity'
  | 'account_changed'
  | 'regions'
type RelayState =
  | RelayStatus['connection']['state']
  | 'off'
  | 'standby'
  | 'unavailable'
  | 'upgrade'
  | 'missing_key'
  | 'awaiting_regions'
  | 'no_regions'

export interface WireRelayNode {
  name: string
  state: RelayState
  rtt: number | null
}
export interface WireHostingPool {
  slot: string
  url?: string
  alias?: string
  pinned?: boolean
  name?: string
  web?: boolean
  webhooks?: boolean
  enabled: boolean
  state: RelayState
  connected: number
  rtt: number | null
  nodes: WireRelayNode[]
}
export interface WireHostingRelay {
  mode: Remote['relayMode']
  pools: WireHostingPool[]
  webhookRelayId?: string | null
  issue?: RelayIssue
  discoverable: boolean
  listed: boolean
  measuring: boolean
}

export interface HostingRelayOptions {
  account?: () => RelayAccount
  openSocket?: RelayHostOptions['openSocket']
  fetchInfo?: RelayHostOptions['fetchInfo']
  loadRegions?: (options: RemoteRegionsOptions) => Promise<RemoteRegions | null>
  onOwnRelayFeatures?: (url: string, pin: string | null, features: string[]) => void
}
interface Options extends HostingRelayOptions {
  profile: string
  remote: Remote
  cipher: IdentityCipher
  cloud(): boolean
  now(): number
  locale(): string
  changed(): void
  checkFiles(): Promise<void>
}

// The host sends updates to connected devices before a relay is retired. A lost peer
// must not keep the old route alive indefinitely.
const MOVE_WAIT_MS = 2000
const RETRY_MS = 60_000
const MAX_TIMER = 2 ** 31 - 1
const GROUPS: RelayGroup[] = ['official', 'community']

export function enabledSlot(remote: Remote, slot: string): boolean {
  if (slot === 'official') return remote.officialRelay
  if (slot === 'community') return remote.communityRelay
  return remote.ownRelays.some((entry) => entry.enabled && slot === 'own:' + entry.id)
}

function slotInfo(remote: Remote, slot: string) {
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

export class HostingRelays {
  private remote: Remote
  private closed = false
  private key: RelayKey | null = null
  private id: string | null = null
  private account: RelayAccount | null = null
  private unsubscribe?: () => void
  private grant: Grant | null = null
  private generation = 0
  private waiting = false
  private refreshing = false
  private nextUnauthorized = 0
  private renew?: ReturnType<typeof setTimeout>
  private expiry?: ReturnType<typeof setTimeout>
  private issue?: RelayIssue
  private regions: RemoteRegions | null = null
  private loadingRegions?: Promise<RemoteRegions | null>
  private measuring = false
  private readonly pools = new Map<string, RelaySwitch>()
  private readonly ownKeys = new Map<string, string>()
  private readonly ownVersions = new WeakMap<RelayHost, string | null>()
  private readonly ownFeatures = new WeakMap<RelayHost, string[]>()
  private readonly webServers = new WeakSet<RelayHost>()
  private sentRoute: string | undefined
  private lastAccount: string | null = null
  plainTextKey = false

  constructor(
    private readonly server: RemoteServer,
    private readonly options: Options,
  ) {
    this.remote = options.remote
  }

  get accountId(): string | null {
    return this.options.cloud() ? (this.account?.relayAccountId() ?? null) : null
  }
  get clientId(): string | null {
    return relayTokenFamily(this.grant?.token)
  }
  get relayId(): string | null {
    return this.id
  }
  get relayKey(): RelayKey | null {
    return this.key
  }
  get relayToken(): string | null {
    return this.grant?.token ?? null
  }
  async ensureSigningKey(): Promise<{ key: RelayKey; id: string } | null> {
    if (this.closed) return null
    if (this.key && this.id) return { key: this.key, id: this.id }
    try {
      await this.options.checkFiles()
      if (this.closed) return null
      const identity = await loadRelayKey(this.options.profile, this.options.cipher)
      const key = await importRelayKey(Buffer.from(identity.privateKey, 'base64'))
      const id = await relayHostId(key.publicKey)
      if (this.closed) return null
      this.key = key
      this.id = id
      this.plainTextKey = identity.plainText
      return { key, id }
    } catch {
      return null
    }
  }
  get connected(): boolean {
    return [...this.pools.values()].some((pool) => (pool.current?.legs().length ?? 0) > 0)
  }
  get canShareDesktop(): boolean {
    for (const [slot, pool] of this.pools) {
      const legs = pool.current?.legs()
      if (!legs?.length) continue
      if (slot.startsWith('own:')) return true
      if (
        slot === 'official' &&
        legs.some(({ url }) => url !== RELAY_URL && this.regions?.regionGroup(url) === 'official')
      )
        return true
    }
    return false
  }
  private get cloudWanted(): boolean {
    return (
      !this.closed &&
      !!this.options.account &&
      this.options.cloud() &&
      (this.remote.communityRelay || this.remote.officialRelay)
    )
  }
  private get cloudActive(): boolean {
    return GROUPS.some((group) => !!this.pools.get(group)?.current)
  }
  private get groups(): RelayGroup[] {
    return GROUPS.filter(
      (group) =>
        enabledSlot(this.remote, group) &&
        !!this.grant &&
        (group === 'community' || this.grant.groups.includes(group)),
    )
  }
  private get owns(): OwnRelayConfig[] {
    return orderedEnabledOwnRelays(this.remote).filter(({ id }) => this.ownKeys.has(id))
  }

  browserSources() {
    return this.owns.map(({ url, id, name }) => {
      const active = this.pools.get('own:' + id)?.current
      return { url, name, web: !!active && this.webServers.has(active) }
    })
  }
  private get policy(): RelayPolicy {
    const order: string[] = []
    for (const slot of this.remote.relayOrder) {
      if (slot === 'official' || slot === 'community') {
        if (this.groups.includes(slot)) order.push(slot)
      } else {
        const own = this.owns.find(({ id }) => slot === 'own:' + id)
        if (own) order.push('own:' + own.url)
      }
    }
    return { mode: this.remote.relayMode, order }
  }

  payload(forPairing = false): HostRelay | null {
    const groups = this.groups
    const cloudUrls = new Set<string>()
    for (const group of groups) {
      if (group === 'community') cloudUrls.add(RELAY_URL)
      for (const region of this.pools.get(group)?.current?.relays ?? []) {
        if (!region.pin) cloudUrls.add(region.url)
      }
    }
    const ownEndpoints = this.owns.map(({ id, name, url, pin }) => ({
      id,
      url,
      ...(name ? { name } : {}),
      ...(pin ? { pin } : {}),
    }))
    return buildHostRelayPayload({
      relayId: this.id,
      cloudUrls: [...cloudUrls],
      groups,
      ownEndpoints,
      officialEnabled: groups.includes('official'),
      communityEnabled: groups.includes('community'),
      ownRelayCount: ownEndpoints.length,
      relayMode: this.remote.relayMode,
      policy: this.policy,
      forPairing,
    })
  }

  private cloudStatus(): RelayStatus[] {
    return GROUPS.flatMap((group) =>
      (this.pools.get(group)?.current?.status ?? []).map((status) =>
        status.url === RELAY_URL ? status : { ...status, group },
      ),
    )
  }
  private legs() {
    return this.cloudStatus()
      .filter((entry) => entry.connection.state === 'connected')
      .map((entry) => ({ ...entry, hostRtt: entry.rtt ?? null }))
  }
  readonly regionBridge: ServerRegions = {
    offered: () => this.cloudActive && !!this.regions?.offered,
    message: () => (this.cloudActive ? (this.regions?.regionsMessage(this.legs()) ?? null) : null),
    preferred: (deviceId, value) => {
      if (this.cloudActive) void this.regions?.preferred(deviceId, value)
    },
    seen: (deviceId) => this.regions?.seen(deviceId),
    ownMessage: () => {
      if (!this.payload()) return null
      const owns = this.owns.map(({ id, url, pin, name }) => {
        const relay = this.pools.get('own:' + id)?.current
        return {
          id,
          url,
          ...(pin ? { pin } : {}),
          ...(name ? { name } : {}),
          rtt: relay?.legs()[0]?.hostRtt ?? null,
          connected: !!relay?.legs().length,
        }
      })
      return {
        type: 'relay.own',
        own: owns[0] ?? null,
        ...(owns.length ? { owns } : {}),
        groups: this.groups,
        policy: this.policy,
      }
    },
  }

  snapshot(): WireHostingRelay {
    const status = this.cloudStatus()
    const available =
      this.regions?.availableRegions(status, this.legs()) ??
      status.map((entry) => ({ ...entry, rtt: entry.rtt ?? null }))
    const pools = this.remote.relayOrder.map((slot): WireHostingPool => {
      const info = slotInfo(this.remote, slot)
      const own = slot.startsWith('own:')
      const entries = own
        ? (this.pools.get(slot)?.current?.status ?? [])
        : available.filter((entry) => (entry.group ?? 'community') === slot)
      const nodes = entries.map((entry): WireRelayNode => ({
        name:
          entry.names?.[this.options.locale()] ||
          entry.name ||
          (entry.id === 'main' ? 'Kettu' : entry.id),
        state: entry.connection.state,
        rtt: entry.rtt == null ? null : Math.round(entry.rtt),
      }))
      const connected = nodes.filter((node) => node.state === 'connected')
      const times = connected.flatMap((node) => (node.rtt == null ? [] : [node.rtt]))
      let state: RelayState = 'off'
      if (info.enabled) {
        if (connected.length) state = 'connected'
        else if (this.issue === 'identity') state = 'unavailable'
        else if (own && !this.ownKeys.has(slot.slice(4))) state = 'missing_key'
        else if (!own && !this.grant) state = this.waiting ? 'connecting' : 'unavailable'
        else if (!own && !this.groups.includes(slot as RelayGroup)) state = 'upgrade'
        else if (slot === 'official' && !nodes.length) {
          state = this.regions?.offered ? 'no_regions' : 'awaiting_regions'
        } else state = nodes.find((node) => node.state !== 'standby')?.state ?? 'standby'
      }
      const ownHost = own ? this.pools.get(slot)?.current : undefined
      const ownFeatures = ownHost ? this.ownFeatures.get(ownHost) : undefined
      return {
        ...info,
        ...(ownHost && this.webServers.has(ownHost) ? { web: true } : {}),
        ...(ownFeatures ? { webhooks: ownFeatures.includes(WEBHOOKS_FEATURE) } : {}),
        state,
        connected: connected.length,
        rtt: times.length ? Math.min(...times) : null,
        nodes,
      }
    })
    return {
      pools,
      mode: this.remote.relayMode,
      webhookRelayId: this.remote.webhookRelayId ?? null,
      ...(this.issue ? { issue: this.issue } : {}),
      discoverable: this.remote.discoverable,
      listed:
        !!this.server.options.discovery?.on &&
        this.cloudStatus().some((entry) => entry.connection.state === 'connected'),
      measuring: this.measuring,
    }
  }

  relayReport(): RelayReport {
    const cloud = this.options.cloud()
    const signedIn = this.accountId !== null
    const officialRelays = this.pools.get('official')?.current?.status ?? []
    const communityRelays = this.pools.get('community')?.current?.status ?? []
    const relays = this.cloudStatus()
    const ownRelays: OwnRelayReport[] = this.remote.ownRelays.map((config) => {
      const host = this.pools.get('own:' + config.id)?.current ?? null
      const status = host?.status[0]
      const features = host ? this.ownFeatures.get(host) : undefined
      return {
        id: config.id,
        name: config.name,
        url: config.url,
        enabled: config.enabled,
        pinned: config.pin !== null,
        version: host ? (this.ownVersions.get(host) ?? null) : null,
        rtt: host?.legs()[0]?.hostRtt ?? null,
        web: !!host && this.webServers.has(host),
        keyEnd: accessKeyEnd(this.ownKeys.get(config.id) ?? null),
        ...(status?.connection ? { connection: status.connection } : {}),
        ...(features ? { features } : {}),
      }
    })
    const primaryOwn = ownRelays.find((entry) => entry.enabled !== false) ?? ownRelays[0] ?? null
    const primaryConfig =
      this.remote.ownRelays.find((entry) => entry.enabled) ?? this.remote.ownRelays[0] ?? null
    return relayReport({
      official: this.remote.relay,
      officialEnabled: this.remote.officialRelay,
      communityEnabled: this.remote.communityRelay,
      mode: this.remote.relayMode,
      order: this.remote.relayOrder,
      ownEnabled: this.remote.ownRelayEnabled,
      cloud,
      signedIn,
      relays,
      officialRelays,
      communityRelays,
      ...(this.regions ? { available: this.regions.availableRegions(relays, this.legs()) } : {}),
      own: primaryConfig ? { url: primaryConfig.url, pin: primaryConfig.pin } : null,
      ownStatus: primaryOwn
        ? {
            version: primaryOwn.version,
            rtt: primaryOwn.rtt,
            web: primaryOwn.web,
            ...(primaryOwn.connection ? { connection: primaryOwn.connection } : {}),
            ...(primaryOwn.features ? { features: primaryOwn.features } : {}),
          }
        : null,
      keyEnd: primaryOwn?.keyEnd ?? null,
      ownRelays,
    })
  }

  private changed(): void {
    if (!this.closed) this.options.changed()
  }

  private makeRelay(group: RelayGroup | OwnRelayConfig): RelayHost | null {
    if (!this.key || !this.id || this.closed) return null
    const own = typeof group === 'object' ? group : null
    const main = own?.url ?? RELAY_URL
    const slot = own ? 'own:' + own.id : String(group)
    // A grant may arrive before the region store can be loaded. A retry can
    // recover that store without replacing the already running main relay.
    const regions = () => (own ? null : this.regions)
    const host: RelayHost = new RelayHost({
      main,
      key: this.key,
      id: this.id,
      ...(group === 'official' ? { noMain: true } : {}),
      ...(own ? { own: { id: own.id, url: main, ...(own.pin ? { pin: own.pin } : {}) } } : {}),
      openSocket: this.options.openSocket ?? openRelaySocket,
      fetchInfo: async (url, pin): Promise<unknown> => {
        const info = await (this.options.fetchInfo ?? readRelayInfo)(url, pin)
        if (own && !this.closed) {
          const parsed = parseRelayInfo(info)
          this.ownVersions.set(host, parsed?.version ?? null)
          if (parsed) {
            this.ownFeatures.set(host, parsed.features)
            this.options.onOwnRelayFeatures?.(own.url, own.pin ?? null, parsed.features)
          }
          if (parsed?.features.includes(WEB_FEATURE)) this.webServers.add(host)
          else this.webServers.delete(host)
        }
        return info
      },
      accepted: (socket, origin) => {
        const via = own
          ? 'own-relay'
          : origin === RELAY_URL
            ? 'main-relay'
            : group === 'official' && regions()?.regionGroup(origin) === 'official'
              ? 'official-relay'
              : 'community-relay'
        void webSocketTransport(socket, true).then(
          (transport) => {
            if (
              this.closed ||
              this.pools.get(slot)?.current !== host ||
              (!own &&
                (!this.cloudWanted ||
                  this.grant?.account !== this.accountId ||
                  this.grant.expiresAt <= this.options.now()))
            )
              return transport.close()
            this.server.accept(transport, via)
          },
          () => this.options.changed(),
        )
      },
      profile: () => {
        const { host, discovery, staticKey } = this.server.options
        return discovery?.on ? hostProfile(staticKey.publicKey, host.name, host.platform) : null
      },
      changed: () => this.changed(),
      drained: () => regions()?.hostDrained(),
      failed: () => regions()?.regionFailed(),
      connected: (region, ok) => regions()?.hostConnected(region, ok),
      unauthorized: (_region, token) => {
        if (!own) this.unauthorized(token)
      },
      measured: (region, rtt) => regions()?.hostMeasured(region, rtt),
      legsChanged: () => {
        if (this.closed) return
        if (own) this.server.ownRelayChanged()
        else this.server.regionsChanged()
        this.changed()
      },
      log: this.server.options.log,
    })
    if (group === 'official') host.setPlan(regions()?.planOfficial() ?? [])
    if (group === 'community') host.setPlan(regions()?.planCommunity() ?? null)
    return host
  }

  private setPool(slot: string, entry: RelayGroup | OwnRelayConfig, token: string | null): void {
    let pool = this.pools.get(slot)
    if (!token) {
      this.pools.delete(slot)
      pool?.stop()
      return
    }
    if (!pool) {
      pool = new RelaySwitch(() => this.makeRelay(entry))
      this.pools.set(slot, pool)
    }
    pool.set(true, token)
  }

  private syncPools(): void {
    if (this.closed) return
    for (const group of GROUPS) {
      this.setPool(group, group, this.groups.includes(group) ? (this.grant?.token ?? null) : null)
    }
    const owns = this.owns
    for (const [slot, pool] of this.pools) {
      if (slot.startsWith('own:') && !owns.some(({ id }) => slot === 'own:' + id)) {
        this.pools.delete(slot)
        pool.stop()
      }
    }
    for (const entry of owns) {
      this.setPool('own:' + entry.id, entry, this.ownKeys.get(entry.id) ?? null)
    }
    this.regions?.update()
    this.server.options.discovery?.setEnabled(this.remote.discoverable && this.pools.size > 0)
    for (const pool of this.pools.values()) pool.current?.profileChanged()
    this.server.ownRelayChanged()
    this.server.regionsChanged()
    this.changed()
  }

  private async move(): Promise<void> {
    if (this.closed) return
    const relay = this.payload()
    const key = JSON.stringify(relay)
    if (key === this.sentRoute) return
    this.sentRoute = key
    let timer: ReturnType<typeof setTimeout> | undefined
    try {
      await Promise.race([
        this.server.relayMoved(relay),
        new Promise<void>((resolve) => {
          timer = setTimeout(resolve, MOVE_WAIT_MS)
          timer.unref?.()
        }),
      ])
    } catch {
      // A failed peer cannot prevent the host from retiring a route. It will
      // receive the current route in the welcome when it next connects.
      this.server.options.log('warn', 'Could not deliver the new relay route')
    } finally {
      clearTimeout(timer)
    }
  }

  private async loadRegions(): Promise<RemoteRegions | null> {
    const load = this.options.loadRegions ?? RemoteRegions.load
    return load({
      userDataPath: this.options.profile,
      main: RELAY_URL,
      keys: REGION_KEYS,
      app: 'desktop',
      device: false,
      log: this.server.options.log,
      hostId: () => this.id,
      // RemoteRegions only uses accessToken as a signed-in check. Never request or pass
      // an OAuth access token to a relay.
      accessToken: () => (this.cloudActive ? (this.grant?.token ?? null) : null),
      relayToken: () => (this.cloudActive ? (this.grant?.token ?? null) : null),
      relayOn: () => this.cloudActive,
      plan: () => {},
      planOfficial: (plan) => this.pools.get('official')?.current?.setPlan(plan),
      planCommunity: (plan) => this.pools.get('community')?.current?.setPlan(plan),
      hostChanged: () => this.server.regionsChanged(),
      timesChanged: () => this.changed(),
      statusChanged: () => this.changed(),
      hostLegRtt: (url) =>
        this.cloudStatus().find(
          (entry) => entry.url === url && entry.connection.state === 'connected',
        )?.rtt ?? null,
      measureHostLegs: async () => {
        await Promise.all(GROUPS.map((group) => this.pools.get(group)?.current?.measure()))
      },
    })
  }

  private schedule(ms: number): void {
    clearTimeout(this.renew)
    this.renew = setTimeout(
      () => {
        void this.refresh()
      },
      Math.min(ms, MAX_TIMER),
    )
    this.renew.unref?.()
  }

  private resetGrant(issue?: RelayIssue): void {
    ++this.generation
    this.waiting = this.refreshing = false
    if (this.grant) {
      this.server.options.pairing.stop()
      this.server.options.discovery?.stop()
    }
    this.grant = null
    this.issue = issue
    clearTimeout(this.renew)
    clearTimeout(this.expiry)
  }

  private dropGrant(issue?: RelayIssue): void {
    // Authorization has ended. Close these sockets immediately, even when
    // a peer has not finished receiving its updated route.
    this.resetGrant(issue)
    this.syncPools()
    void this.move()
  }

  private unauthorized(token: string): void {
    if (this.closed || !this.grant || token !== this.grant.token) return
    this.dropGrant('unauthorized')
    const delay = Math.max(0, this.nextUnauthorized - this.options.now())
    this.nextUnauthorized = this.options.now() + delay + UNAUTHORIZED_COOLDOWN_MS
    this.schedule(delay)
  }

  private async refresh(): Promise<void> {
    if (this.refreshing || !this.cloudWanted || !this.account || !this.id) return
    const generation = this.generation
    this.refreshing = true
    this.waiting = !this.grant
    this.changed()
    try {
      const grant = await this.account.relayGrant()
      if (this.closed || generation !== this.generation || !this.cloudWanted) return
      if (
        grant.account !== this.accountId ||
        (this.lastAccount && grant.account !== this.lastAccount)
      ) {
        this.dropGrant('account_changed')
        return
      }
      this.lastAccount = grant.account
      this.issue = undefined
      if (!this.regions) {
        this.loadingRegions ??= this.loadRegions()
        try {
          this.regions = await this.loadingRegions
        } catch {
          // The main relay can serve community users without regional routing.
          this.issue = 'regions'
        } finally {
          this.loadingRegions = undefined
        }
      }
      if (
        this.closed ||
        generation !== this.generation ||
        !this.cloudWanted ||
        grant.account !== this.accountId
      )
        return
      const left = grant.expiresAt - this.options.now()
      if (!Number.isSafeInteger(grant.expiresAt) || left <= 0 || !grant.token)
        throw new PreviewError('request_failed')
      this.grant = grant
      this.waiting = false
      clearTimeout(this.expiry)
      this.expiry = setTimeout(
        () => {
          if (this.closed || grant !== this.grant) return
          this.dropGrant('unauthorized')
          if (this.cloudWanted) void this.refresh()
        },
        Math.min(left, MAX_TIMER),
      )
      this.expiry.unref?.()
      this.schedule(Math.max(30_000, left - RELAY_TOKEN_RENEW_MS))
      this.server.accountChanged()
      this.syncPools()
      await this.move()
    } catch (error) {
      if (this.closed || generation !== this.generation || !this.cloudWanted) return
      const code = error instanceof PreviewError ? error.code : null
      this.waiting = false
      if (code === 'auth_required' || code === 'operation_restricted') {
        this.dropGrant(this.accountId ? 'unauthorized' : 'signed_out')
      } else if (code === 'unsupported_op') {
        this.dropGrant('unsupported')
      } else {
        this.issue = 'unavailable'
        this.schedule(RETRY_MS)
        this.changed()
      }
    } finally {
      if (generation === this.generation) this.refreshing = false
    }
  }

  private accountChanged(): void {
    if (this.closed) return
    this.server.accountChanged()
    if (!this.cloudWanted) return
    if (!this.accountId) return this.dropGrant('signed_out')
    if (this.lastAccount && this.lastAccount !== this.accountId)
      return this.dropGrant('account_changed')
    if (!this.grant) void this.refresh()
  }

  async apply(remote: Remote, retry = false): Promise<void> {
    if (this.closed) return
    const previous = this.remote
    this.remote = remote
    if (retry) this.lastAccount = null
    const wantsOwn = remote.ownRelays.some((entry) => entry.enabled)
    if (!this.cloudWanted) {
      // On a settings change, the old sockets can still tell connected
      // devices how to reconnect. Keep them until move() below has flushed.
      this.resetGrant(remote.relay ? 'cloud_disabled' : undefined)
    }
    if (!this.closed && (this.cloudWanted || wantsOwn)) {
      try {
        await this.options.checkFiles()
        if (this.closed) return
        if (!this.key) {
          const identity = await loadRelayKey(this.options.profile, this.options.cipher)
          const key = await importRelayKey(Buffer.from(identity.privateKey, 'base64'))
          const id = await relayHostId(key.publicKey)
          if (this.closed) return
          this.key = key
          this.id = id
          this.plainTextKey = identity.plainText
        }
        if (wantsOwn) {
          const keys = await loadAccessKeys(this.options.profile, this.options.cipher)
          if (this.closed) return
          this.ownKeys.clear()
          for (const entry of orderedEnabledOwnRelays(remote)) {
            const key = keys[entry.id]
            if (key) this.ownKeys.set(entry.id, key)
          }
        } else this.ownKeys.clear()
        if (this.issue === 'identity') this.issue = undefined
      } catch {
        this.ownKeys.clear()
        this.dropGrant('identity')
        return
      }
    } else this.ownKeys.clear()
    if (this.closed) return
    if (this.cloudWanted && !this.account) {
      this.account = this.options.account!()
      this.unsubscribe = this.account.onRelayAccountChange(() => this.accountChanged())
    }
    if (previous !== remote) await this.move()
    if (this.closed) return
    this.syncPools()
    if (retry) for (const pool of this.pools.values()) pool.current?.retry()
    if (
      this.cloudWanted &&
      (retry ||
        (!this.grant && this.issue !== 'account_changed') ||
        this.issue === 'cloud_disabled')
    ) {
      this.issue = undefined
      void this.refresh()
    }
  }

  cloudDisabled(): void {
    if (this.closed) return
    this.dropGrant(this.remote.relay ? 'cloud_disabled' : undefined)
  }

  measure(): void {
    if (this.measuring || !this.pools.size) throw new PreviewError('operation_restricted')
    this.measuring = true
    this.changed()
    const probes = [...this.pools].flatMap(([slot, pool]) =>
      slot.startsWith('own:') || !this.regions ? [pool.current?.measure()] : [],
    )
    if (this.cloudActive) probes.push(this.regions?.measureNow())
    void Promise.all(probes)
      .catch(() => {
        if (!this.closed && this.cloudActive) this.issue = 'unavailable'
      })
      .finally(() => {
        this.measuring = false
        this.changed()
      })
  }

  async stop(): Promise<void> {
    if (this.closed) return
    this.closed = true
    ++this.generation
    this.unsubscribe?.()
    clearTimeout(this.renew)
    clearTimeout(this.expiry)
    this.server.options.discovery?.setEnabled(false)
    for (const pool of this.pools.values()) pool.stop()
    this.pools.clear()
    this.grant = this.key = this.account = null
    this.ownKeys.clear()
    const regions = this.regions ?? (await this.loadingRegions?.catch(() => null))
    await regions?.stop()
  }
}
