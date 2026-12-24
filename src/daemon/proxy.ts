// The proxy of the daemon's own requests, as the app's sessions follow Settings › Advanced: the
// custom proxy, else the proxy variables the daemon runs with, plus automatic NO_PROXY bypass
// for any active self-hosted relay (`ownRelay`).

import { AsyncLocalStorage } from 'node:async_hooks'
import { lookup } from 'node:dns'
import http from 'node:http'
import type { LookupFunction } from 'node:net'
import type { Platform } from '@shared/platform'
import { hasBypassRange } from '@shared/proxy-bypass'
import { orderedEnabledOwnRelays, type ProxySettings, type SettingsFile } from '@shared/settings'
import type { Env } from '../agent-host/find-command'
import { proxyFetch } from '../agent-host/proxy-fetch'
import { applyProxy } from '../agent-host/shell-env'

const PROXY_VARIABLES = ['HTTP_PROXY', 'HTTPS_PROXY', 'ALL_PROXY', 'NO_PROXY'].flatMap((name) => [
  name,
  name.toLowerCase(),
])

const ACTIVE_PROXY_VARIABLES = ['HTTP_PROXY', 'HTTPS_PROXY', 'ALL_PROXY'].flatMap((name) => [
  name,
  name.toLowerCase(),
])

type SetGlobalProxyFromEnvFn = (env?: NodeJS.ProcessEnv) => () => void

const bypassFallbackProxy = new AsyncLocalStorage<boolean>()

/** The proxy variables the process's fetch was last given, as JSON. */
let applied: string | null = null
/** Puts the process's fetch back as it started, before the last proxy was set. */
let restore: (() => void) | null = null

function nodeSetGlobalProxyFromEnv(): SetGlobalProxyFromEnvFn | null {
  const fn = (http as { setGlobalProxyFromEnv?: unknown }).setGlobalProxyFromEnv
  return typeof fn === 'function' ? (fn as SetGlobalProxyFromEnvFn) : null
}

function hasActiveProxyEnv(variables: Env): boolean {
  return ACTIVE_PROXY_VARIABLES.some((name) => Boolean(variables[name]?.trim()))
}

/**
 * Node 22 fallback for Node 24's `http.setGlobalProxyFromEnv`: routes process-global `fetch`
 * through `proxyFetch` (HTTP, HTTPS, and SOCKS5 with `NO_PROXY`, loopback, and `ownRelay` bypass)
 * while using `AsyncLocalStorage` so direct hops inside `proxyFetch` invoke the underlying `fetch`
 * without recursion.
 */
function installFallbackProcessProxy(variables: Env, platform: Platform): () => void {
  if (!hasActiveProxyEnv(variables)) return () => {}
  const baseFetch = globalThis.fetch
  const routedFetch = proxyFetch(() => variables, platform)
  const wrappedFetch: typeof fetch = (input, init) => {
    if (bypassFallbackProxy.getStore()) return baseFetch(input, init)
    return bypassFallbackProxy.run(true, () => routedFetch(input, init))
  }
  globalThis.fetch = wrappedFetch
  return () => {
    if (globalThis.fetch === wrappedFetch) {
      globalThis.fetch = baseFetch
    }
  }
}

function daemonPlatform(platform: NodeJS.Platform = process.platform): Platform {
  if (platform === 'darwin' || platform === 'win32') return platform
  return 'linux'
}

export type OwnRelayBypassInput = string | readonly string[] | null | undefined

function normalizeOwnRelayBypassUrls(input: OwnRelayBypassInput): string[] {
  if (!input) return []
  if (typeof input === 'string') return input.trim() ? [input.trim()] : []
  const out: string[] = []
  for (const url of input) {
    const trimmed = url.trim()
    if (trimmed && !out.includes(trimmed)) out.push(trimmed)
  }
  return out
}

/**
 * Returns all enabled self-hosted relay URLs in priority order for automatic `NO_PROXY` bypass.
 */
export function ownRelayBypassUrls(
  settings:
    | {
        remote?: Partial<
          Pick<SettingsFile['remote'], 'ownRelayEnabled' | 'ownRelay' | 'ownRelays' | 'relayOrder'>
        >
      }
    | null
    | undefined,
): string[] {
  const remote = settings?.remote
  if (!remote) return []
  if (Array.isArray(remote.ownRelays) && remote.ownRelays.length > 0) {
    return orderedEnabledOwnRelays({
      ownRelays: remote.ownRelays,
      relayOrder: remote.relayOrder ?? [],
    }).map((entry) => entry.url)
  }
  if (!remote.ownRelayEnabled || !remote.ownRelay?.url) return []
  return [remote.ownRelay.url]
}

/**
 * Returns the primary active self-hosted relay URL from settings when enabled, or `null`
 * otherwise. Kept for legacy single-URL callers.
 */
export function ownRelayBypassUrl(
  settings:
    | {
        remote?: Partial<
          Pick<SettingsFile['remote'], 'ownRelayEnabled' | 'ownRelay' | 'ownRelays' | 'relayOrder'>
        >
      }
    | null
    | undefined,
): string | null {
  return ownRelayBypassUrls(settings)[0] ?? null
}

/**
 * Computes the effective proxy environment variables (including loopback and all active `ownRelays`
 * bypasses) and applies them to Node's process-global `fetch` when changed.
 */
export function applyDaemonProcessProxy(
  proxy: ProxySettings,
  env: NodeJS.ProcessEnv,
  ownRelayUrl?: OwnRelayBypassInput,
  platform: NodeJS.Platform = process.platform,
): Env {
  const urls = normalizeOwnRelayBypassUrls(ownRelayUrl)
  const resolvedPlatform = daemonPlatform(platform)
  const variables = applyProxy(
    env,
    proxy,
    resolvedPlatform,
    urls.length > 0 ? { ownRelayUrl: urls[0], ownRelayUrls: urls } : undefined,
  )
  const chosen = JSON.stringify(PROXY_VARIABLES.map((name) => variables[name] ?? null))
  if (chosen !== applied) {
    // Setting variables that name no proxy changes nothing, so a change starts from no proxy.
    restore?.()
    const setGlobalProxy = nodeSetGlobalProxyFromEnv()
    restore = setGlobalProxy
      ? setGlobalProxy(variables)
      : installFallbackProcessProxy(variables, resolvedPlatform)
    applied = chosen
  }
  return variables
}

/** Resets cached process-global proxy state in unit tests. */
export function resetDaemonProcessProxyForTests(): void {
  restore?.()
  restore = null
  applied = null
}

/**
 * A fetch through the proxy `proxy()` sets. Updates the process proxy when settings change and
 * routes proxied requests through `proxyFetch` so HTTP, HTTPS, and SOCKS5 proxies behave
 * consistently across Node 22 and Node 24 without relying on worker-global fetch dispatchers.
 */
export function proxiedFetch(
  proxy: () => ProxySettings,
  env: NodeJS.ProcessEnv,
  ownRelayUrl?: () => OwnRelayBypassInput,
): (url: string, init: RequestInit) => Promise<Response> {
  const resolvedPlatform = daemonPlatform()
  return (url, init) => {
    const variables = applyDaemonProcessProxy(
      proxy(),
      env,
      ownRelayUrl?.() ?? null,
      resolvedPlatform,
    )
    if (!hasActiveProxyEnv(variables)) {
      return fetch(url, init)
    }
    // Node's process-wide fetch cannot bypass CIDR ranges. Keep those direct hops off it.
    const noProxy = variables.NO_PROXY || variables.no_proxy || ''
    const routedFetch = proxyFetch(() => variables, resolvedPlatform, {
      lookup: hasBypassRange(noProxy) ? (lookup as LookupFunction) : undefined,
    })
    return bypassFallbackProxy.run(true, () => routedFetch(url, init))
  }
}
