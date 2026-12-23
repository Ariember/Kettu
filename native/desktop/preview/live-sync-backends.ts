// The desktop chooses a vault by a reviewed row number. Endpoints, plugin
// dispatch, access keys and the persisted selection stay in the local process.
import { createHash } from 'node:crypto'
import { isAbsolute, join } from 'node:path'
import { isDeepStrictEqual } from 'node:util'
import {
  OFFICIAL_SYNC_BACKEND_ID,
  ownRelaySyncBackendId,
  parseOwnRelaySyncBackendId,
  type SyncStorageBackend,
  type SyncBackendUnavailableReason,
} from '@shared/config-sync'
import { parsePluginSyncBackendId, type PluginSyncBackendInfo } from '@shared/plugin-sync'
import { ownRelayProblem, isAccessKey } from '@shared/remote/own-relay'
import { isOwnRelayId, SYNC_FEATURE } from '@shared/remote/relay'
import { orderedEnabledOwnRelays, type OwnRelayConfig, type SettingsFile } from '@shared/settings'
import { privateFolder } from '../../../src/daemon/key'
import type { IdentityCipher } from '../../../src/host-services/remote-identity'
import {
  KettuCloudSyncBackend,
  SyncBackendError,
} from '../../../src/host-services/sync/cloud-backend'
import { PluginSyncStorageBackend } from '../../../src/host-services/sync/plugin-backend'
import { OwnRelayCapabilities } from '../../../src/host-services/webhook-route'
import { createPinnedRelayFetch } from '../../../src/remote-host/relay-net'
import type { DesktopRuntime } from './live-services'
import { readLocalGrant, saveLocalGrant } from './live-sync-preferences'
import { registerReset } from './live-sync-reset'
import { PreviewError } from './protocol'

const official = OFFICIAL_SYNC_BACKEND_ID
type Owner = string | null
interface Location {
  id: string
  destination: string
}
interface Choice extends Location {
  kind: 'official' | 'relay' | 'plugin'
  name: string
  hint?: string
  reason?: SyncBackendUnavailableReason
}

export interface PluginSyncBackendSource {
  pluginSyncBackends(): PluginSyncBackendInfo[]
  subscribeSyncBackends(listener: (backends: PluginSyncBackendInfo[]) => void): () => void
}

interface Sources {
  profile: string
  cipher: IdentityCipher
  owner(): Owner | undefined
  remote(): SettingsFile['remote']
  plugins: NonNullable<DesktopRuntime['syncPlugins']>
  keys: NonNullable<DesktopRuntime['syncRelaySecrets']>
  checkStore(file: string): Promise<void>
  features?: Pick<OwnRelayCapabilities, 'ensure'>
  relayFetch?: typeof createPinnedRelayFetch
  /** Optional live `host:plugin-state` backend source (e.g. `LivePluginRemote`). */
  pluginState?: PluginSyncBackendSource
  /** Notified whenever enabled plugin sync backends change. */
  onPluginBackendsChanged?: (details: { currentUnavailable: boolean }) => void
}

const invalid = () => new PreviewError('invalid_request')
const stale = () => new PreviewError('conflict')
const denied = () => new PreviewError('operation_restricted')
const digest = (...parts: unknown[]) =>
  createHash('sha256').update(JSON.stringify(parts)).digest('hex')
const same = (a: Location, b: Location) => a.id === b.id && a.destination === b.destination
const cloud: Choice = { kind: 'official', id: official, destination: '', name: '' }
const relayLocation = (r: OwnRelayConfig): Location => ({
  id: ownRelaySyncBackendId(r.id),
  destination: digest(r.url, r.pin),
})
function parseSelection(raw: unknown): Location {
  if (
    !raw ||
    typeof raw !== 'object' ||
    Object.keys(raw).length !== 2 ||
    !('id' in raw) ||
    !('destination' in raw) ||
    typeof raw.id !== 'string' ||
    typeof raw.destination !== 'string'
  )
    throw denied()
  const { id, destination } = raw
  const relay = parseOwnRelaySyncBackendId(id)
  if (relay && isOwnRelayId(relay) && /^[0-9a-f]{64}$/.test(destination)) return { id, destination }
  if (destination === '' && (id === official || parsePluginSyncBackendId(id)))
    return { id, destination }
  throw denied()
}

export function backendRequest(
  data: unknown,
):
  | { index: number; revision: number }
  | { relayPush: boolean; revision: number }
  | false
  | undefined {
  if (
    !data ||
    typeof data !== 'object' ||
    !Object.hasOwn(data, 'action') ||
    !('action' in data) ||
    data.action !== 'syncBackends'
  )
    return
  const keys = Object.keys(data)
  if (keys.length === 1) return false
  if (
    keys.length !== 3 ||
    !keys.includes('revision') ||
    !('revision' in data) ||
    typeof data.revision !== 'number' ||
    !Number.isSafeInteger(data.revision) ||
    data.revision < 1
  )
    throw invalid()
  if (keys.includes('relayPush') && 'relayPush' in data && typeof data.relayPush === 'boolean')
    return { relayPush: data.relayPush, revision: data.revision }
  if (
    !keys.includes('index') ||
    !('index' in data) ||
    typeof data.index !== 'number' ||
    !Number.isSafeInteger(data.index) ||
    data.index < 0
  )
    throw invalid()
  return { index: data.index, revision: data.revision }
}

export class LocalSyncBackends {
  private revision = 0
  private current?: { owner: Owner; location: Location; relayPush: boolean }
  private review?: { owner: Owner; revision: number; choices: Choice[] }
  private readonly features: Pick<OwnRelayCapabilities, 'ensure'>
  private selecting = false
  private hasPluginStateEvent = false
  private unsubPluginState?: () => void
  constructor(private readonly sources: Sources) {
    this.features = sources.features ?? new OwnRelayCapabilities()
    this.unsubPluginState = sources.pluginState?.subscribeSyncBackends(() => {
      this.hasPluginStateEvent = true
      this.onPluginBackendsChanged()
    })
  }
  get relayPush() {
    return this.current?.relayPush ?? true
  }
  get isOfficial() {
    return !this.current || this.current.location.id === official
  }

  /** Invalidates any cached backend menu review and reports whether a selected plugin backend vanished. */
  onPluginBackendsChanged(): boolean {
    this.review = undefined
    this.revision++
    const currentId = this.current?.location.id
    const currentUnavailable =
      currentId !== undefined &&
      parsePluginSyncBackendId(currentId) !== null &&
      !this.plugins().some((entry) => entry.id === currentId)
    try {
      this.sources.onPluginBackendsChanged?.({ currentUnavailable })
    } catch {
      // Isolate observer errors from plugin state updates.
    }
    return currentUnavailable
  }

  close() {
    this.unsubPluginState?.()
    this.unsubPluginState = undefined
    this.clear()
  }

  clear() {
    this.current = undefined
    this.review = undefined
    this.revision++
  }

  // Retain the existing Kettu Cloud profile. Each alternative destination gets
  // its own key, settings grant, synchronization cursor and rollback directory.
  scope(owner: Owner): string | null {
    if (!this.current || this.current.owner !== owner || this.isOfficial) return owner
    const { id, destination } = this.current.location
    return 'local-vault-' + digest(owner, id, destination)
  }

  private store(owner: Owner) {
    if (!isAbsolute(this.sources.profile)) throw denied()
    const key = digest('sync-storage', owner)
    const folder = join(this.sources.profile, 'sync')
    return {
      folder,
      file: join(folder, 'backend-' + key + '.json'),
      binding: 'desktop-backend:' + key,
    }
  }

  private async read(owner: Owner) {
    const { file, binding } = this.store(owner)
    await this.sources.checkStore(file)
    const saved = await readLocalGrant(file, this.sources.cipher, binding)
    if (saved === undefined) return
    if (
      !saved ||
      typeof saved !== 'object' ||
      !('location' in saved) ||
      !('relayPush' in saved) ||
      typeof saved.relayPush !== 'boolean'
    )
      throw denied()
    return { location: parseSelection(saved.location), relayPush: saved.relayPush }
  }

  async load(owner: Owner): Promise<void> {
    if (this.current?.owner === owner) return
    if (this.selecting) throw new PreviewError('session_busy')
    const generation = this.revision
    const saved = await this.read(owner)
    // A choice made before sign-in applies to initial setup. Never inherit
    // the guest's destination, vault identity or access to its collections.
    const initial = !saved && owner !== null ? (await this.read(null))?.relayPush : undefined
    if (this.current?.owner === owner) return
    if (this.sources.owner() !== owner || this.revision !== generation || this.selecting)
      throw stale()
    this.current = {
      owner,
      location: saved?.location ?? cloud,
      relayPush: saved?.relayPush ?? initial ?? true,
    }
  }

  private relays() {
    return orderedEnabledOwnRelays(this.sources.remote()).filter(
      (entry) => isOwnRelayId(entry.id) && !ownRelayProblem(entry.url),
    )
  }

  private plugins(): Choice[] {
    const choices: Choice[] = []
    const rawList =
      this.sources.pluginState &&
      (this.hasPluginStateEvent || this.sources.pluginState.pluginSyncBackends().length > 0)
        ? this.sources.pluginState.pluginSyncBackends()
        : this.sources.plugins.list()
    for (const backend of rawList) {
      const parsed = parsePluginSyncBackendId(backend.id)
      if (
        !parsed ||
        parsed.pluginId !== backend.pluginId ||
        parsed.backendId !== backend.backendId ||
        !backend.name.trim() ||
        backend.name.length > 80 ||
        /[\0\r\n]/.test(backend.name) ||
        choices.some((c) => c.id === backend.id)
      )
        continue
      choices.push({
        kind: 'plugin',
        id: backend.id,
        destination: '',
        name: backend.name,
        ...(backend.description ? { hint: backend.description.slice(0, 300) } : {}),
      })
    }
    return choices
  }

  private async choices(assertActive: () => void): Promise<Choice[]> {
    const entries = this.relays()
    const keys = entries.length ? await this.sources.keys(assertActive) : {}
    assertActive()
    const relays = await Promise.all(
      entries.map(async (entry): Promise<Choice> => {
        let reason: SyncBackendUnavailableReason | undefined
        if (!isAccessKey(keys[entry.id])) reason = 'missing_access_key'
        else {
          const features = await this.features.ensure(entry.url, entry.pin)
          if (features === null) reason = 'probe_failed'
          else if (!features.includes(SYNC_FEATURE)) reason = 'sync_unsupported'
        }
        return {
          ...relayLocation(entry),
          kind: 'relay',
          name: entry.name || entry.url,
          hint: entry.url,
          ...(reason ? { reason } : {}),
        }
      }),
    )
    assertActive()
    if (!isDeepStrictEqual(entries, this.relays())) throw stale()
    return [cloud, ...relays, ...this.plugins()]
  }

  async menu(
    owner: Owner,
    selection: Exclude<ReturnType<typeof backendRequest>, undefined>,
    invalidate: () => void,
  ) {
    await this.load(owner)
    const current = this.current!
    const review = this.review
    if (this.selecting) throw new PreviewError('session_busy')
    if (selection && (!review || review.owner !== owner || selection.revision !== review.revision))
      throw stale()
    this.selecting = true
    const assertActive = () => {
      if (this.current !== current || this.sources.owner() !== owner) throw stale()
    }
    try {
      const choices = await this.choices(assertActive)
      if (selection) {
        const next = 'index' in selection ? choices[selection.index] : cloud
        if (
          'index' in selection &&
          (!next || !isDeepStrictEqual(next, review?.choices[selection.index]))
        )
          throw stale()
        if ('relayPush' in selection && (owner !== null || !this.isOfficial)) throw denied()
        const relayPush = 'relayPush' in selection ? selection.relayPush : current.relayPush
        if (!next || next.reason) throw denied()
        if (!same(current.location, next) || current.relayPush !== relayPush) {
          const location = { id: next.id, destination: next.destination }
          const { file, folder, binding } = this.store(owner)
          const { cipher } = this.sources
          if (!(await cipher.available()) || cipher.plainText()) throw denied()
          assertActive()
          await this.sources.checkStore(file)
          if (process.platform !== 'win32') await privateFolder(folder)
          await saveLocalGrant(file, cipher, binding, { location, relayPush }, async () => {
            await this.sources.checkStore(file)
            assertActive()
            if (!this.installed(location)) throw stale()
          })
          assertActive()
          current.location = location
          current.relayPush = relayPush
          invalidate()
        }
      }
      const revision = ++this.revision
      this.review = { owner, revision, choices }
      const index = choices.findIndex((c) => same(c, current.location))
      return {
        action: 'syncBackends',
        revision,
        selected: index < 0 ? null : index,
        relayPush: current.relayPush,
        items: choices.map(({ kind, name, hint, reason }) => ({
          kind,
          name,
          ...(hint ? { hint } : {}),
          ...(reason ? { reason } : {}),
        })),
      }
    } finally {
      this.selecting = false
    }
  }

  private relay(location: Location) {
    return this.relays().find((r) => same(relayLocation(r), location))
  }
  private installed(location: Location) {
    return (
      location.id === official ||
      !!this.relay(location) ||
      this.plugins().some((p) => same(p, location))
    )
  }

  // No account bearer token is accepted here. The plugin dispatcher only
  // accepts encrypted storage messages, and each relay uses its own pinned origin.
  create(deviceId: string, scope: string, signal: AbortSignal): SyncStorageBackend {
    const current = this.current
    if (!current || current.location.id === official) throw denied()
    const location = current.location
    const { id } = location
    const check = () => {
      if (
        signal.aborted ||
        this.current !== current ||
        current.location !== location ||
        this.sources.owner() !== current.owner ||
        this.scope(current.owner) !== scope ||
        !this.installed(location)
      )
        throw denied()
    }
    check()
    let raw: SyncStorageBackend
    if (parsePluginSyncBackendId(id)) {
      raw = new PluginSyncStorageBackend({
        backendId: id,
        deviceId,
        invoke: async (call) => {
          check()
          if (call.backendId !== id) throw denied()
          const answer = await this.sources.plugins.invoke(call)
          check()
          return answer
        },
      })
    } else {
      const entry = this.relay(location)
      if (!entry) throw denied()
      const transport = (this.sources.relayFetch ?? createPinnedRelayFetch)(entry.pin)
      raw = new KettuCloudSyncBackend({
        id,
        deviceId,
        syncBaseUrl: entry.url + '/v1/sync',
        getAccessToken: async () => {
          check()
          const features = await this.features.ensure(entry.url, entry.pin)
          check()
          if (!features?.includes(SYNC_FEATURE)) throw denied()
          const keys = await this.sources.keys(check)
          check()
          const key = keys[entry.id]
          if (!isAccessKey(key)) throw denied()
          return key
        },
        fetch: async (input, init) => {
          check()
          if (typeof input !== 'string') throw denied()
          const url = new URL(input)
          if (
            url.origin !== entry.url ||
            url.username ||
            url.password ||
            url.hash ||
            !url.pathname.startsWith('/v1/sync/')
          )
            throw denied()
          const response = await transport(input, {
            ...init,
            credentials: 'omit',
            redirect: 'error',
            referrerPolicy: 'no-referrer',
            signal: init?.signal ? AbortSignal.any([signal, init.signal]) : signal,
          })
          check()
          return response
        },
      })
    }
    const guard = async <T>(op: () => Promise<T>): Promise<T> => {
      check()
      try {
        const result = await op()
        check()
        return result
      } catch (error) {
        check()
        if (error instanceof SyncBackendError)
          throw new SyncBackendError(error.code, 'Sync request failed', {
            status: error.status,
            currentEtag: error.currentEtag,
            serverGeneration: error.serverGeneration,
          })
        if (error instanceof PreviewError) throw error
        throw new PreviewError('request_failed')
      }
    }
    const guarded: SyncStorageBackend = {
      id,
      status: () => guard(() => raw.status()),
      list: (params) => guard(() => raw.list(params)),
      get: (domain, item) => guard(() => raw.get(domain, item)),
      put: (params) => guard(() => raw.put(params)),
      delete: (params) => guard(() => raw.delete(params)),
      reset: async () => {
        throw denied()
      },
    }
    registerReset(guarded, () => guard(() => raw.reset()))
    return guarded
  }
}
