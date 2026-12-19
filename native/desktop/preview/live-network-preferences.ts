// Local GPUI settings only. Never return proxy credentials to readers and
// never include private network fields in catalog patches or remote sync.
import type { IdentityCipher } from '../../../src/host-services/remote-identity'
import { mergeSettings, validateSettingsPatch } from '../../../src/host-services/settings-schema'
import { harnessOf, isAgentId, type AgentId } from '@shared/agents'
import {
  checkCustomProxyUrl,
  DEFAULT_AGENT_PROXY,
  type BrowserProxySettings,
  type ProxySettings,
  type SettingsFile,
} from '@shared/settings'
import { liveIdentityCipher } from './live-identity-cipher'
import type { LiveSettings } from './live-settings'
import { PreviewError } from './protocol'

type Custom = Extract<ProxySettings, { mode: 'custom' }>
const MAX_URL = 4096
const MAX_ENVELOPE = 128 * 1024

function fields(data: Record<string, unknown>, allowed: string[]): void {
  if (Object.keys(data).some((key) => !allowed.includes(key))) {
    throw new PreviewError('unexpected_field')
  }
}

function custom(url: unknown, bypass: unknown): Custom {
  if (
    typeof url !== 'string' ||
    url.length > MAX_URL ||
    /[\p{Cc}\ud800-\udfff]/u.test(url) ||
    checkCustomProxyUrl(url) !== null ||
    !/^[a-z0-9]+:\/\/[^/\\?#]+\/?$/i.test(url) ||
    typeof bypass !== 'string' ||
    bypass.length > MAX_URL ||
    !/^[\p{L}\p{M}\p{N}*._,[\]: /%-]*$/u.test(bypass)
  ) {
    throw new PreviewError('invalid_request')
  }
  return { mode: 'custom', url: url.trim(), noProxy: bypass.trim() }
}

function authenticated(proxy: Custom): boolean {
  const endpoint = new URL(proxy.url)
  return !!(endpoint.username || endpoint.password)
}

type Proxy = ProxySettings | BrowserProxySettings
type Scope = 'global' | 'browser' | { agentId: AgentId }

function endpointUrl(value: string): string {
  const endpoint = new URL(value)
  return endpoint.protocol + '//' + endpoint.host
}

export function publicProxy(proxy: Proxy) {
  if (proxy.mode !== 'custom') return { mode: proxy.mode === 'off' ? 'environment' : proxy.mode }
  const safe = custom(proxy.url, proxy.noProxy)
  return {
    mode: 'custom',
    url: endpointUrl(safe.url),
    noProxy: safe.noProxy,
    authenticated: authenticated(safe),
    ...('applyToBrowser' in proxy && proxy.applyToBrowser ? { applyToBrowser: true } : {}),
  }
}

function withProxy(current: SettingsFile, proxy: Proxy, scope: Scope): SettingsFile {
  const patch =
    typeof scope === 'object'
      ? { agentProxies: { [scope.agentId]: proxy } }
      : scope === 'browser'
        ? { browser: { proxy } }
        : { proxy }
  return mergeSettings(current, validateSettingsPatch(patch))
}

function updatedProxy(current: Proxy, data: Record<string, unknown>, scope: Scope): Proxy {
  const scoped = scope !== 'global'
  if (data.mode !== 'custom') {
    if (scoped ? data.mode !== 'follow' && data.mode !== 'direct' : data.mode !== 'environment') {
      throw new PreviewError('invalid_request')
    }
    fields(data, ['action', 'mode'])
    return { mode: data.mode === 'direct' ? 'direct' : scoped ? 'follow' : 'environment' }
  }
  fields(data, [
    'action',
    'mode',
    'url',
    'noProxy',
    'keepUrl',
    ...(scoped ? [] : ['applyToBrowser']),
  ])
  if (data.applyToBrowser !== undefined && typeof data.applyToBrowser !== 'boolean')
    throw new PreviewError('invalid_request')
  let url = data.url
  if (data.keepUrl === true) {
    // A bypass-only edit may preserve credentials for the *same* endpoint and scope.
    // Never transplant stored authentication to a newly supplied host or browser.
    if (current.mode !== 'custom' || endpointUrl(current.url) !== data.url) {
      throw new PreviewError('invalid_request')
    }
    url = current.url
  } else if (data.keepUrl !== undefined) throw new PreviewError('invalid_request')
  const proxy = custom(url, data.noProxy)
  if (data.applyToBrowser === true) proxy.applyToBrowser = true
  return proxy
}

export async function setNetworkProxy(settings: LiveSettings, data: Record<string, unknown>) {
  const scope = data.action === 'setBrowserProxy' ? 'browser' : 'global'
  const select = (current: SettingsFile) =>
    scope === 'browser' ? current.browser.proxy : current.proxy
  await settings.mutate((current) =>
    withProxy(current, updatedProxy(select(current), data, scope), scope),
  )
  return publicProxy(select(await settings.readTrustedSnapshot()))
}

export function withAgentProxy(
  current: SettingsFile,
  agentId: AgentId,
  raw: unknown,
): SettingsFile {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw) || 'action' in raw) {
    throw new PreviewError('invalid_request')
  }
  const scope = { agentId }
  const previous = current.agentProxies[agentId] ?? DEFAULT_AGENT_PROXY
  const proxy = updatedProxy(previous, raw as Record<string, unknown>, scope)
  return withProxy(current, proxy, scope)
}

// An authenticated URL is sealed per agent. Never reuse an encrypted endpoint
// for another account, or include these private fields in the public profile.
export class AgentProxyProfiles {
  private readonly profiles = new Map<AgentId, ProxyProfile>()

  constructor(private readonly cipher: IdentityCipher = liveIdentityCipher) {}

  private get(agentId: AgentId) {
    let profile = this.profiles.get(agentId)
    if (!profile) {
      profile = new ProxyProfile(this.cipher)
      this.profiles.set(agentId, profile)
    }
    return profile
  }

  async stored(values: SettingsFile['agentProxies']) {
    const entries: Record<string, unknown> = {}
    for (const agentId of this.profiles.keys()) {
      if (!values[agentId]) this.profiles.delete(agentId)
    }
    for (const [agentId, proxy] of Object.entries(values)) {
      if (!isAgentId(agentId) || harnessOf(agentId) === 'fake-agent' || !proxy)
        throw new PreviewError('invalid_request')
      const saved = await this.get(agentId).stored(proxy)
      if (saved) entries[agentId] = saved
    }
    return Object.keys(entries).length ? entries : undefined
  }

  async load(current: SettingsFile, raw: unknown) {
    if (!raw || typeof raw !== 'object' || Array.isArray(raw))
      throw new PreviewError('host_start_failed')
    let next = current
    for (const [agentId, saved] of Object.entries(raw)) {
      if (!isAgentId(agentId) || harnessOf(agentId) === 'fake-agent')
        throw new PreviewError('host_start_failed')
      next = await this.get(agentId).load(next, saved, { agentId })
    }
    return next
  }
}

export class ProxyProfile {
  private cached?: { url: string; sealedUrl: string }

  constructor(private readonly cipher: IdentityCipher = liveIdentityCipher) {}

  private async ensureProtected(): Promise<void> {
    if (this.cipher.plainText() || !(await this.cipher.available())) {
      throw new PreviewError('operation_restricted')
    }
  }

  async stored(proxy: Proxy) {
    if (proxy.mode !== 'custom') {
      this.cached = undefined
      return proxy.mode === 'direct' ? { mode: 'direct' } : undefined
    }
    const extras = 'applyToBrowser' in proxy && proxy.applyToBrowser ? { applyToBrowser: true } : {}
    const safe = custom(proxy.url, proxy.noProxy)
    if (!authenticated(safe)) {
      this.cached = undefined
      return { url: safe.url, noProxy: safe.noProxy, ...extras }
    }
    if (!this.cached || this.cached.url !== safe.url) {
      await this.ensureProtected()
      const protectedUrl = await this.cipher.encrypt(safe.url)
      if (!protectedUrl.length || protectedUrl.length > MAX_ENVELOPE) {
        throw new PreviewError('request_failed')
      }
      this.cached = { url: safe.url, sealedUrl: protectedUrl.toString('base64') }
    }
    return { sealedUrl: this.cached.sealedUrl, noProxy: safe.noProxy, ...extras }
  }

  async load(current: SettingsFile, raw: unknown, scope: Scope = 'global'): Promise<SettingsFile> {
    try {
      if (!raw || typeof raw !== 'object' || Array.isArray(raw)) throw new Error()
      const source = raw as Record<string, unknown>
      if (scope !== 'global' && source.mode === 'direct') {
        fields(source, ['mode'])
        return withProxy(current, { mode: 'direct' }, scope)
      }
      fields(source, [
        'url',
        'sealedUrl',
        'noProxy',
        ...(scope === 'global' ? ['applyToBrowser'] : []),
      ])
      if (source.applyToBrowser !== undefined && typeof source.applyToBrowser !== 'boolean')
        throw new Error()
      const restore = (proxy: Custom) => {
        if (source.applyToBrowser === true) proxy.applyToBrowser = true
        return withProxy(current, proxy, scope)
      }
      if (source.sealedUrl === undefined) {
        const proxy = custom(source.url, source.noProxy)
        if (authenticated(proxy)) throw new Error()
        return restore(proxy)
      }
      const sealed = source.sealedUrl
      if (
        source.url !== undefined ||
        typeof sealed !== 'string' ||
        !sealed ||
        sealed.length > MAX_ENVELOPE * 2
      )
        throw new Error()
      const bytes = Buffer.from(sealed, 'base64')
      if (bytes.length > MAX_ENVELOPE || bytes.toString('base64') !== sealed) throw new Error()
      await this.ensureProtected()
      const decrypted = await this.cipher.decrypt(bytes)
      const proxy = custom(decrypted.result, source.noProxy)
      if (!authenticated(proxy)) throw new Error()
      if (!decrypted.shouldReEncrypt) this.cached = { url: proxy.url, sealedUrl: sealed }
      return restore(proxy)
    } catch {
      throw new PreviewError('host_start_failed')
    }
  }
}
