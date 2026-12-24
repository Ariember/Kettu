import { createHash, randomUUID } from 'node:crypto'
import path from 'node:path'
import { MARKET_NAME, type MarketServer } from '@shared/marketplace'
import { mcpFingerprint } from '@shared/mcp-fingerprint'
import { hostKernel } from '../native-kernel'
import { endpointOf, type OwnServer } from './servers'
import { watchDirectory, type DirectoryWatch } from '../native-watch'
import { JsonFile, type LogFn } from '../storage'
import { isBridgeSpec } from './mcp-terminal-files'
import type {
  McpDiscovery,
  McpDiscoveryRow,
  McpDiscoverySource,
  McpImportChoice,
} from '@shared/mcp-discovery'
import {
  finalizeNativeParse,
  importedServer,
  parseConfiguredMcpNames,
  parseMcpConfig,
  toDiscoveryFileError,
  toNativeMcpConfigFile,
  type ConfiguredMcp,
  type McpConfigFile,
  type NativeMcpScannedFile,
} from './mcp-config'

const MAX_CONFIG_BYTES = 2 * 1024 * 1024

function materializeScannedEntry(
  entry: NativeMcpScannedFile,
  file: McpConfigFile,
  options: { includeSecrets: boolean; excludeBridge: boolean },
): ReturnType<typeof parseMcpConfig> {
  const { path: filePath, app, agentId, project } = file
  const source = { path: filePath, app, agentId, project }
  if (entry.kind === 'error') {
    return {
      servers: [],
      error: toDiscoveryFileError(source, entry.error ?? { reason: 'unreadable' }),
    }
  }
  if (entry.kind === 'raw') {
    const parsed = parseMcpConfig(entry.rawText ?? '', file)
    let servers = options.excludeBridge
      ? parsed.servers.filter(({ spec }) => !isBridgeSpec(spec))
      : parsed.servers
    if (!options.includeSecrets) {
      servers = servers.map((server) => ({
        ...server,
        secrets: Object.create(null) as Record<string, string>,
      }))
    }
    return parsed.error ? { servers, error: parsed.error } : { servers }
  }
  return finalizeNativeParse(entry.servers ?? [], entry.error, source)
}

export async function readMcpConfig(
  file: McpConfigFile,
): Promise<ReturnType<typeof parseMcpConfig> | null> {
  const scanned = await hostKernel().scanMcpConfigs([toNativeMcpConfigFile(file)], {
    maxBytes: MAX_CONFIG_BYTES,
    includeSecrets: true,
    excludeBridge: false,
  })
  const entry = scanned[0]
  if (!entry) return null
  return materializeScannedEntry(entry, file, { includeSecrets: true, excludeBridge: false })
}

async function readMcpConfigs(
  files: readonly McpConfigFile[],
  options: { includeSecrets: boolean; excludeBridge: boolean },
) {
  if (files.length === 0)
    return { configured: [] as ConfiguredMcp[], errors: [] as McpDiscovery['errors'] }
  const scanned = await hostKernel().scanMcpConfigs(files.map(toNativeMcpConfigFile), {
    maxBytes: MAX_CONFIG_BYTES,
    includeSecrets: options.includeSecrets,
    excludeBridge: options.excludeBridge,
  })
  const configured: ConfiguredMcp[] = []
  const errors: McpDiscovery['errors'] = []
  for (const entry of scanned) {
    const file = files[entry.index]
    if (!file) continue
    const result = materializeScannedEntry(entry, file, options)
    configured.push(...result.servers)
    if (result.error) errors.push(result.error)
  }

  return { configured, errors }
}

export async function readOwnMcpServers(files: readonly McpConfigFile[]): Promise<OwnServer[]> {
  const { configured } = await readMcpConfigs(
    files.map((file) => ({ ...file, respectProjectDisabled: true })),
    { includeSecrets: false, excludeBridge: false },
  )
  const entries = new Map<string, OwnServer>()
  for (const { name, spec, secrets } of configured) {
    const values = Object.fromEntries(
      (spec.type === 'http' ? spec.headers : spec.env).flatMap((item) => {
        const value = 'input' in item ? secrets[item.name] : item.value
        return value === undefined ? [] : [[item.name, value]]
      }),
    )
    entries.set(name, { name, endpoint: endpointOf(spec), values })
  }
  return [...entries.values()]
}

/**
 * All MCP server names declared across `files`, including disabled or partially valid entries
 * skipped by `readOwnMcpServers`.
 */
export async function readConfiguredMcpNames(files: readonly McpConfigFile[]): Promise<string[]> {
  if (files.length === 0) return []
  const inputs = files.map((file) =>
    toNativeMcpConfigFile({ ...file, respectProjectDisabled: true }),
  )
  const scanned = await hostKernel().readMcpConfigNames(inputs, MAX_CONFIG_BYTES)
  const names = new Set<string>()
  for (const entry of scanned) {
    if (entry.kind === 'names') {
      for (const name of entry.names ?? []) names.add(name)
      continue
    }
    const file = files[entry.index]
    if (!file) continue
    for (const name of parseConfiguredMcpNames(entry.rawText ?? '', {
      ...file,
      respectProjectDisabled: true,
    })) {
      names.add(name)
    }
  }
  return [...names]
}

interface Discovered {
  row: McpDiscoveryRow
  endpoints: Map<string, ConfiguredMcp>
  fingerprint: string
}

function key(value: unknown): string {
  return createHash('sha256').update(JSON.stringify(value)).digest('hex')
}

function keyDifferences(endpoints: readonly ConfiguredMcp[]): string[] {
  const names = new Set(endpoints.flatMap(({ secrets }) => Object.keys(secrets)))
  return [...names].filter(
    (name) => new Set(endpoints.map(({ secrets }) => secrets[name])).size > 1,
  )
}

function safeName(name: string): string {
  return name.trim().toLowerCase()
}

function hasWatchedName(files: ReadonlySet<string>, name: string): boolean {
  if (files.has(name)) return true
  if (process.platform !== 'win32') return false
  const lower = name.toLowerCase()
  for (const file of files) {
    if (file.toLowerCase() === lower) return true
  }
  return false
}

export function collectMcpServers(configured: readonly ConfiguredMcp[]): Discovered[] {
  const groups = new Map<string, ConfiguredMcp[]>()
  for (const server of configured) {
    const fingerprint = key(mcpFingerprint(server.spec))
    const group = groups.get(fingerprint) ?? []
    group.push(server)
    groups.set(fingerprint, group)
  }
  return [...groups].map(([fingerprint, servers]) => {
    const primary = servers[0]!
    const endpoints = new Map<string, ConfiguredMcp>()
    const sources: McpDiscoverySource[] = []
    for (const server of servers) {
      const sourceKey = key([server.source, server.name])
      if (endpoints.has(sourceKey)) continue
      endpoints.set(sourceKey, server)
      sources.push({
        ...server.source,
        name: server.name,
        id: sourceKey,
        keys: Object.keys(server.secrets),
        spec: server.spec,
      })
    }
    const differentKeys = keyDifferences([...endpoints.values()])
    return {
      endpoints,
      fingerprint,
      row: {
        id: randomUUID(),
        name: primary.name,
        spec: primary.spec,
        sources,
        differentKeys,
        existing: [],
        nameConflict: false,
        isNew: false,
      },
    }
  })
}

function sameEndpoints(before: Discovered, after: Discovered): boolean {
  return JSON.stringify([...before.endpoints]) === JSON.stringify([...after.endpoints])
}

export interface PreparedMcpImport {
  server: MarketServer
  secrets: Record<string, string>
  project?: string
}

interface SeenMcpFile {
  version: 1
  fingerprints: string[]
}

const MAX_SEEN = 2000

export function seenMcpFile(dataPath: string, log: LogFn): JsonFile<SeenMcpFile> {
  return new JsonFile<SeenMcpFile>({
    file: path.join(dataPath, 'state', 'mcp-discovery.json'),
    version: 1,
    migrations: {},
    log,
    empty: () => ({ version: 1, fingerprints: [] }),
    parse: ({ fingerprints }) =>
      Array.isArray(fingerprints) &&
      fingerprints.length <= MAX_SEEN &&
      fingerprints.every((id) => typeof id === 'string' && /^[0-9a-f]{64}$/.test(id))
        ? { version: 1, fingerprints }
        : 'invalid fingerprints',
  })
}

export class McpDiscoveryService {
  private active: Promise<McpDiscovery> | undefined
  private groups = new Map<string, Discovered>()
  private known = new Set<string>()
  private loaded = false
  private fresh = new Set<string>()
  private notice: string | null = null
  private watches = new Map<string, { files: Set<string>; watch: DirectoryWatch }>()
  private timer: ReturnType<typeof setTimeout> | undefined
  private watchEpoch = 0

  constructor(
    private readonly deps: {
      log?: LogFn
      files(): McpConfigFile[]
      seen?: JsonFile<SeenMcpFile>
      library(): readonly MarketServer[]
      changed(): void
    },
  ) {}

  scan(): Promise<McpDiscovery> {
    this.active ??= this.read().finally(() => {
      this.active = undefined
    })
    return this.active
  }

  dismiss(notice: string): void {
    if (this.notice !== notice) return
    this.notice = null
    this.fresh.clear()
    this.deps.changed()
  }

  prepare(choices: readonly McpImportChoice[]): PreparedMcpImport[] {
    const library = this.deps.library()
    const byId = new Map([...this.groups.values()].map((group) => [group.row.id, group]))
    const names = new Set(library.map(({ name }) => safeName(name)))
    const used = new Set<string>()
    return choices.map((choice) => {
      const group = byId.get(choice.id)
      if (!group)
        throw new Error('The MCP configuration changed. Review it again before importing.')
      const name = choice.name.trim()
      if (!MARKET_NAME.test(name) || name === 'kettu' || names.has(safeName(name))) {
        throw new Error('Choose an available MCP server name.')
      }
      const selection = choice.sourceId && group.endpoints.get(choice.sourceId)
      if ((choice.sourceId || group.row.differentKeys.length > 0 || choice.another) && !selection) {
        throw new Error('Choose which configuration to import.')
      }
      const source = selection || group.endpoints.values().next().value!
      const endpointId = [...group.endpoints].find(([, endpoint]) => endpoint === source)![0]
      const variant = group.row.id + ':' + endpointId
      if (used.has(variant)) throw new Error('Import each source only once.')
      const exists = library.some((entry) => key(mcpFingerprint(entry.spec)) === group.fingerprint)
      if (
        (exists || [...used].some((entry) => entry.startsWith(group.row.id + ':'))) &&
        (!choice.another || group.row.differentKeys.length === 0)
      ) {
        throw new Error('This MCP server is already in your library.')
      }
      const origins = [...group.endpoints.values()].map(({ source }) => source)
      if (
        exists &&
        library.some(
          (entry) => JSON.stringify(entry.importedWith) === JSON.stringify(source.source),
        )
      )
        throw new Error('This configuration is already in your library.')
      names.add(safeName(name))
      used.add(variant)
      return {
        server: {
          ...importedServer('manual:' + randomUUID(), source, name, choice.agents, origins),
          ...(group.row.differentKeys.length > 0 ? { importedWith: source.source } : {}),
        },
        secrets: source.secrets,
        project: source.source.project,
      }
    })
  }

  stop(): void {
    this.watchEpoch++
    clearTimeout(this.timer)
    this.timer = undefined
    for (const { watch } of this.watches.values()) watch.close()
    this.watches.clear()
  }

  async flush(): Promise<void> {
    await this.deps.seen?.flush()
  }

  private async read(): Promise<McpDiscovery> {
    const generation = this.watchEpoch
    if (!this.loaded) {
      const seen = await this.deps.seen?.load().catch(() => undefined)
      this.known = new Set(seen?.fingerprints ?? [])
      this.loaded = true
    }
    let learned = false
    const files = this.deps.files()
    const wanted = await this.resolveWantedWatches(files)
    if (generation === this.watchEpoch) {
      const pending = this.syncWatches(wanted)
      if (pending.length) {
        // Install listeners before reading so edits during native startup are included.
        await Promise.allSettled(pending)
        if (
          generation === this.watchEpoch &&
          files.some((file) => !wanted.has(path.dirname(file.path)))
        ) {
          // A missing config directory may have appeared while its ancestor was opening.
          const latest = await this.resolveWantedWatches(files)
          if (
            generation === this.watchEpoch &&
            [...latest.keys()].some((folder) => !wanted.has(folder))
          ) {
            await Promise.allSettled(this.syncWatches(latest))
          }
        }
      }
    }
    // Kettu's own entries, written for an agent's terminal, are the library's already.
    const { configured, errors } = await readMcpConfigs(files, {
      includeSecrets: true,
      excludeBridge: true,
    })

    const library = this.deps.library()
    const fingerprints = new Map<string, string[]>()
    const names = new Set(library.map(({ name }) => safeName(name)))
    for (const server of library) {
      const fingerprint = key(mcpFingerprint(server.spec))
      const kept = fingerprints.get(fingerprint) ?? []
      kept.push(server.id)
      fingerprints.set(fingerprint, kept)
    }
    const current = new Map<string, Discovered>()
    const servers = collectMcpServers(configured).map((group) => {
      const { row, fingerprint } = group
      const before = this.groups.get(fingerprint)
      if (before && sameEndpoints(before, group)) row.id = before.row.id
      row.existing = fingerprints.get(fingerprint) ?? []
      for (const source of row.sources) {
        const configured = group.endpoints.get(source.id)
        source.imported = library.some(
          (entry) =>
            row.existing.includes(entry.id) &&
            JSON.stringify(entry.importedWith) === JSON.stringify(configured?.source),
        )
      }
      row.nameConflict =
        names.has(safeName(row.name)) || !MARKET_NAME.test(row.name) || row.name === 'kettu'
      if (!this.known.has(fingerprint) && row.existing.length === 0) {
        this.fresh.add(fingerprint)
        this.notice = randomUUID()
      }
      if (!this.known.has(fingerprint)) learned = true
      this.known.add(fingerprint)
      row.isNew = this.fresh.has(fingerprint) && row.existing.length === 0
      current.set(fingerprint, group)
      return row
    })
    this.groups = current
    if (learned) {
      this.known = new Set([...this.known].slice(-MAX_SEEN))
      this.deps.seen?.save({ version: 1, fingerprints: [...this.known] })
    }
    return { servers, errors, notice: servers.some(({ isNew }) => isNew) ? this.notice : null }
  }

  private async resolveWantedWatches(
    files: readonly McpConfigFile[],
  ): Promise<Map<string, Set<string>>> {
    if (files.length === 0) return new Map()
    const targets = await hostKernel().resolveMcpWatchTargets(files.map((file) => file.path))
    const wanted = new Map<string, Set<string>>()
    for (const target of targets) {
      wanted.set(target.folder, new Set(target.names))
    }
    return wanted
  }

  private scheduleChanged(): void {
    const generation = this.watchEpoch
    clearTimeout(this.timer)
    this.timer = setTimeout(() => {
      this.timer = undefined
      if (generation !== this.watchEpoch) return
      this.deps.changed()
    }, 150)
    this.timer.unref()
  }

  private syncWatches(wanted: ReadonlyMap<string, Set<string>>): Promise<void>[] {
    const pending: Promise<void>[] = []
    for (const [folder, entry] of this.watches) {
      if (wanted.has(folder)) continue
      entry.watch.close()
      this.watches.delete(folder)
    }
    const warn = (): void => {
      this.deps.log?.('warn', 'MCP configuration watch failed. The next scan will retry.')
    }
    for (const [folder, names] of wanted) {
      const existing = this.watches.get(folder)
      if (existing) {
        existing.files = names
        continue
      }
      try {
        const watcher = watchDirectory(
          folder,
          (name) => {
            const current = this.watches.get(folder)
            if (current?.watch !== watcher || (name && !hasWatchedName(current.files, name))) return
            this.scheduleChanged()
          },
          () => {
            if (this.watches.get(folder)?.watch !== watcher) return
            this.watches.delete(folder)
            watcher.close()
            warn()
          },
        )
        this.watches.set(folder, { files: names, watch: watcher })
        pending.push(watcher.ready)
      } catch {
        warn()
      }
    }
    return pending
  }
}
