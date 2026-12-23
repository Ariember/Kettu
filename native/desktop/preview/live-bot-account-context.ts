// Host-only Bot `account_context` and webhook route resolver for GPUI desktop.
// Aligns with upstream `src/main/index.ts` `getAccountContext` + `resolveBotWebhookRoute`:
// enforces strict credential isolation (Kettu OAuth tokens only ever target official
// connectors; own-relay access keys only ever target the configured own-relay origin),
// performs zero I/O for disabled providers, bounds own-relay capability probes, and
// fences every async step against close, unbind, or cloud-disable races.

import { hostname } from 'node:os'
import type { BotAccountContextData } from '@shared/bots'
import { normalizeDeviceName } from '@shared/remote/device'
import { isAccessKey, ownRelayProblem } from '@shared/remote/own-relay'
import { isOwnRelayId } from '@shared/remote/relay'
import {
  orderedEnabledOwnRelays,
  type HostWebhookRouteInfo,
  type SettingsFile,
} from '@shared/settings'
import {
  officialConnectorsUrl,
  OWN_RELAY_ON_DEMAND_PROBE_WAIT_MS,
  OwnRelayCapabilities,
  resolveBotWebhookRoute,
  type BotWebhookOwnRelayCandidate,
} from '../../../src/host-services/webhook-route'

export interface BotAccountTokenSource {
  cloudEnabled(): boolean
  isClosed(): boolean
  botAccountToken(): Promise<{ signedIn: boolean; accessToken: string | null }>
}

export type BotOwnRelaySecretsReader = (assertAlive: () => void) => Promise<Record<string, string>>

export interface BotAccountContextBindings {
  /** Lazy AccountService resolver (e.g. `() => this.ensureAccount()` in LiveServices). */
  account?: () => BotAccountTokenSource
  /**
   * Read-only own-relay access keys reader reusing `HostingService.syncRelaySecrets`
   * (e.g. `(assertAlive) => this.syncStore('hosting').syncRelaySecrets(assertAlive)`).
   * Only invoked when at least one enabled self-hosted relay is configured.
   */
  ownRelayKeys?: BotOwnRelaySecretsReader
}

export type OwnRelayCapabilitiesLike = Pick<OwnRelayCapabilities, 'ensure'> &
  Partial<Pick<OwnRelayCapabilities, 'ensureWithin' | 'clear'>>

export interface ResolveBotAccountContextOptions {
  summary?: { signedIn: boolean; update(info: HostWebhookRouteInfo): void }
  settings?: { snapshot(): SettingsFile }
  bindings?: BotAccountContextBindings | null
  hostName?: () => string
  ownRelayCapabilities?: OwnRelayCapabilitiesLike
  ownRelayProbeWaitMs?: number
  officialUrl?: () => string
  isAlive?: () => boolean
}

function resolveHostId(file: SettingsFile | null, readHostName: () => string): string {
  const configured = file?.remote.name?.trim()
  if (configured) {
    return normalizeDeviceName(configured) ?? configured
  }
  let raw: string
  try {
    raw = readHostName()
  } catch {
    raw = ''
  }
  return normalizeDeviceName(raw) ?? (raw.trim() || 'Kettu')
}

function normalizeOwnRelayUrl(raw: string | undefined | null): string | null {
  if (typeof raw !== 'string') return null
  const trimmed = raw.trim().replace(/\/+$/, '')
  if (!trimmed || ownRelayProblem(trimmed) !== null) return null
  return trimmed
}

function safeAccessKey(raw: unknown): string | null {
  return isAccessKey(raw) ? raw : null
}

async function probeOwnRelayFeatures(
  caps: OwnRelayCapabilitiesLike,
  url: string,
  pin: string | null,
  waitMs: number,
): Promise<string[] | null> {
  try {
    if (typeof caps.ensureWithin === 'function') {
      return await caps.ensureWithin(url, pin, waitMs)
    }
    return await caps.ensure(url, pin)
  } catch {
    return null
  }
}

export async function resolveLiveBotAccountContext(
  options: ResolveBotAccountContextOptions,
): Promise<BotAccountContextData> {
  const isAlive = options.isAlive ?? (() => true)
  const readHostName = options.hostName ?? hostname
  const unauthenticated = (file: SettingsFile | null): BotAccountContextData => ({
    hostId: resolveHostId(file, readHostName),
    accessToken: null,
    webhookRoute: null,
    webhookUnavailable: null,
  })

  if (!isAlive()) return unauthenticated(null)

  let file: SettingsFile | null
  try {
    file = options.settings?.snapshot() ?? null
  } catch {
    file = null
  }
  const hostId = resolveHostId(file, readHostName)
  if (!file || !options.bindings || !isAlive()) {
    return {
      hostId,
      accessToken: null,
      webhookRoute: null,
      webhookUnavailable: null,
    }
  }

  const assertAlive = (): void => {
    if (!isAlive()) throw new Error('Account context request aborted')
  }

  const cloudInitiallyOn = file.cloud.enabled === true
  const rawOrderedOwns = orderedEnabledOwnRelays(file.remote)
  const validOrderedOwns: {
    id: string
    url: string
    pin: string | null
    enabled: boolean
  }[] = []
  for (const entry of rawOrderedOwns) {
    if (entry.id !== 'default' && !isOwnRelayId(entry.id)) continue
    const url = normalizeOwnRelayUrl(entry.url)
    if (!url) continue
    validOrderedOwns.push({
      id: entry.id,
      url,
      pin: entry.pin ?? null,
      enabled: entry.enabled,
    })
  }

  const legacyOwnUrl = normalizeOwnRelayUrl(file.remote.ownRelay?.url)
  const legacyOwn =
    file.remote.ownRelayEnabled && legacyOwnUrl
      ? { url: legacyOwnUrl, pin: file.remote.ownRelay?.pin ?? null }
      : null
  const needsOwnRelayKeys = validOrderedOwns.length > 0 || legacyOwn !== null

  const accountTask = (async (): Promise<{ signedIn: boolean; accessToken: string | null }> => {
    if (options.summary) return { signedIn: options.summary.signedIn, accessToken: null }
    if (!cloudInitiallyOn || !options.bindings?.account || !isAlive()) {
      return { signedIn: false, accessToken: null }
    }
    try {
      const account = options.bindings.account()
      if (!isAlive() || account.isClosed() || !account.cloudEnabled()) {
        return { signedIn: false, accessToken: null }
      }
      const tokenState = await account.botAccountToken()
      if (!isAlive() || account.isClosed() || !account.cloudEnabled()) {
        return { signedIn: false, accessToken: null }
      }
      return {
        signedIn: tokenState.signedIn === true,
        accessToken:
          tokenState.signedIn === true &&
          typeof tokenState.accessToken === 'string' &&
          tokenState.accessToken.length > 0
            ? tokenState.accessToken
            : null,
      }
    } catch {
      return { signedIn: false, accessToken: null }
    }
  })()

  const ownRelayKeysTask = (async (): Promise<Record<string, string>> => {
    if (!needsOwnRelayKeys || !options.bindings?.ownRelayKeys || !isAlive()) {
      return {}
    }
    try {
      const raw = await options.bindings.ownRelayKeys(assertAlive)
      if (!isAlive() || !raw || typeof raw !== 'object') return {}
      const clean: Record<string, string> = {}
      for (const [id, value] of Object.entries(raw)) {
        if ((id === 'default' || isOwnRelayId(id)) && isAccessKey(value)) {
          clean[id] = value
        }
      }
      return clean
    } catch {
      return {}
    }
  })()

  const [accountState, ownRelayKeys] = await Promise.all([accountTask, ownRelayKeysTask])
  if (!isAlive()) {
    return {
      hostId,
      accessToken: null,
      webhookRoute: null,
      webhookUnavailable: null,
    }
  }

  const probeWaitMs =
    typeof options.ownRelayProbeWaitMs === 'number' &&
    Number.isFinite(options.ownRelayProbeWaitMs) &&
    options.ownRelayProbeWaitMs > 0
      ? Math.trunc(options.ownRelayProbeWaitMs)
      : OWN_RELAY_ON_DEMAND_PROBE_WAIT_MS
  const caps = options.ownRelayCapabilities ?? new OwnRelayCapabilities()

  // Only probe enabled self-hosted relays that have a stored access key (relays without a key
  // are ignored by resolveBotWebhookRoute and must not incur pointless network I/O).
  const featuresList: (string[] | null)[] = await Promise.all(
    validOrderedOwns.map((entry) => {
      const key = safeAccessKey(ownRelayKeys[entry.id])
      if (!key || !isAlive()) return Promise.resolve(null)
      return probeOwnRelayFeatures(caps, entry.url, entry.pin, probeWaitMs)
    }),
  )

  const primary = validOrderedOwns[0] ?? file.remote.ownRelays[0]
  const primaryKey =
    (primary ? safeAccessKey(ownRelayKeys[primary.id]) : null) ??
    safeAccessKey(ownRelayKeys.default)
  const legacyFeatures =
    validOrderedOwns.length > 0
      ? (featuresList[0] ?? null)
      : legacyOwn && primaryKey && isAlive()
        ? await probeOwnRelayFeatures(caps, legacyOwn.url, legacyOwn.pin, probeWaitMs)
        : null

  if (!isAlive()) {
    return {
      hostId,
      accessToken: null,
      webhookRoute: null,
      webhookUnavailable: null,
    }
  }

  // Re-check live cloud state after async awaits so disabling cloud mid-flight
  // never releases an official OAuth token or official connector route.
  let latestCloudOn: boolean
  try {
    latestCloudOn = options.settings?.snapshot().cloud.enabled === true
  } catch {
    latestCloudOn = false
  }
  const cloudEnabled = cloudInitiallyOn && latestCloudOn
  const signedIn = cloudEnabled && accountState.signedIn
  const accessToken = signedIn ? accountState.accessToken : null

  const ownRelays: BotWebhookOwnRelayCandidate[] = validOrderedOwns.map((entry, idx) => ({
    id: entry.id,
    url: entry.url,
    pin: entry.pin,
    enabled: entry.enabled,
    key: safeAccessKey(ownRelayKeys[entry.id]),
    features: featuresList[idx] ?? null,
  }))

  let resolvedOfficialUrl: string
  try {
    resolvedOfficialUrl = options.officialUrl ? options.officialUrl() : officialConnectorsUrl()
  } catch {
    resolvedOfficialUrl = officialConnectorsUrl()
  }

  const resolved = resolveBotWebhookRoute({
    officialUrl: resolvedOfficialUrl,
    cloudEnabled,
    signedIn,
    officialRelayEnabled: file.remote.relay === true,
    officialAccessToken: accessToken,
    ownRelayEnabled: file.remote.ownRelayEnabled === true,
    ownRelay: legacyOwn,
    ownRelayKey: primaryKey,
    ownRelayFeatures: legacyFeatures,
    ownRelays,
    webhookRelayId: file.remote.webhookRelayId ?? null,
  })

  if (isAlive()) options.summary?.update(resolved.info)
  return {
    hostId,
    accessToken,
    webhookRoute: resolved.route,
    webhookUnavailable: resolved.info.unavailable ?? null,
  }
}
