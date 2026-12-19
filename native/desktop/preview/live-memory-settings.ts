import { harnessOf, isAgentId } from '@shared/agents'
import type {
  MemoryBackendId,
  MemoryImportScan,
  MemoryImportSource,
  MemoryLayer,
  MemoryOverview,
  MemoryProvidersConfig,
  PluginMemoryBackendInfo,
} from '@shared/memory'
import {
  BUILTIN_MEMORY_BACKEND_ID as BUILTIN,
  isValidMemoryBackendId,
  MEMORY_LAYERS,
  normalizeMemoryProvidersConfig,
  parsePluginMemoryBackendId,
} from '@shared/plugin-memory'
import { PreviewError } from './protocol'

export type ProviderLayer = 'default' | MemoryLayer
export type ProviderChange = {
  layer: ProviderLayer
  backend: MemoryBackendId | null
  reset: boolean
  previous: MemoryProvidersConfig
}

type Backend = Pick<PluginMemoryBackendInfo, 'id' | 'name' | 'pluginId' | 'layers' | 'state'>

export function projectProviders(overview: MemoryOverview) {
  const backends: Backend[] = []
  for (const backend of overview.availableBackends ?? []) {
    if (!backend || typeof backend.id !== 'string') continue
    const plugin = parsePluginMemoryBackendId(backend.id)
    if (!plugin || plugin.pluginId !== backend.pluginId) continue
    if (!Array.isArray(backend.layers)) continue
    const layers = MEMORY_LAYERS.filter((layer) => backend.layers.includes(layer))
    if (!layers.length || backends.some((other) => other.id === backend.id)) continue
    const name =
      typeof backend.name === 'string' && !/[\p{Cc}\ud800-\udfff]/u.test(backend.name)
        ? backend.name.trim().slice(0, 80)
        : ''
    backends.push({
      id: backend.id,
      name: name || plugin.backendId,
      pluginId: plugin.pluginId,
      layers,
      state: ['ready', 'needs_setup', 'disabled', 'error'].includes(backend.state)
        ? backend.state
        : 'error',
    })
  }
  return { providers: normalizeMemoryProvidersConfig(overview.providers), backends }
}

function record(data: unknown): data is Record<string, unknown> {
  return data !== null && typeof data === 'object' && !Array.isArray(data)
}

function isLayer(layer: unknown): layer is MemoryLayer {
  return layer === 'global' || layer === 'project' || layer === 'bot'
}

export function providerChange(data: Record<string, unknown>): ProviderChange {
  const { previous, backend, layer, reset = false } = data
  if (
    !record(previous) ||
    !isValidMemoryBackendId(previous.defaultBackend) ||
    Object.keys(previous).some((key) => key !== 'defaultBackend' && key !== 'layerOverrides') ||
    (previous.layerOverrides !== undefined &&
      (!record(previous.layerOverrides) ||
        Object.entries(previous.layerOverrides).some(
          ([key, value]) => !isLayer(key) || !isValidMemoryBackendId(value),
        ))) ||
    (layer !== 'default' && !isLayer(layer)) ||
    (!isValidMemoryBackendId(backend) && !(layer !== 'default' && backend === null)) ||
    typeof reset !== 'boolean' ||
    (reset && (layer === 'default' || backend !== BUILTIN))
  ) {
    throw new PreviewError('invalid_request')
  }
  return { layer, backend, reset, previous: normalizeMemoryProvidersConfig(previous) }
}

/** Keep unrelated overrides. A partial default only overrides the layers it supports. */
export function changeRouting(overview: MemoryOverview, change: ProviderChange) {
  const { providers, backends } = projectProviders(overview)
  if (JSON.stringify(providers) !== JSON.stringify(change.previous)) {
    throw new PreviewError('conflict')
  }
  const { backend, layer, reset } = change
  const selected = backends.find((b) => b.id === backend)
  if (backend && backend !== BUILTIN && !selected) throw new PreviewError('not_found')
  let defaultBackend = providers.defaultBackend
  const layerOverrides = { ...providers.layerOverrides }
  if (layer === 'default') {
    if (!backend) throw new PreviewError('invalid_request')
    if (selected && selected.layers.length < MEMORY_LAYERS.length) {
      for (const supported of selected.layers) layerOverrides[supported] = backend
      if (defaultBackend === backend) defaultBackend = BUILTIN
    } else {
      defaultBackend = backend
    }
  } else if (reset) {
    if (defaultBackend === BUILTIN) delete layerOverrides[layer]
    else layerOverrides[layer] = BUILTIN
    const fallback = backends.find((b) => b.id === defaultBackend)
    if (
      MEMORY_LAYERS.every(
        (current) =>
          (layerOverrides[current] ?? defaultBackend) === BUILTIN ||
          (!layerOverrides[current] && fallback && !fallback.layers.includes(current)),
      )
    )
      return { defaultBackend: BUILTIN }
  } else if (backend === null) {
    delete layerOverrides[layer]
  } else {
    if (selected && !selected.layers.includes(layer)) throw new PreviewError('operation_restricted')
    layerOverrides[layer] = backend
  }
  return normalizeMemoryProvidersConfig({ defaultBackend, layerOverrides })
}

/** Keep host entry keys private. The UI only receives indices tied to one specific scan. */
export function importSelection(
  scan: MemoryImportScan,
  authorize: (path: string) => string,
  providers: MemoryProvidersConfig,
) {
  const sources: Array<Pick<MemoryImportSource, 'agentId' | 'project'>> = []
  const entries: Array<{ key: string; aboutUser: boolean }> = []
  const groups = []
  if (!Array.isArray(scan?.sources)) throw new PreviewError('request_failed')
  for (const source of scan.sources) {
    if (!isAgentId(source.agentId) || harnessOf(source.agentId) === 'fake-agent') continue
    let project: string
    try {
      project = authorize(source.project)
    } catch {
      continue
    }
    if (!Array.isArray(source.entries) || !source.entries.length) continue
    const items = []
    for (const entry of source.entries) {
      if (typeof entry.key !== 'string' || !entry.key || typeof entry.title !== 'string') {
        throw new PreviewError('request_failed')
      }
      const index = entries.length
      const aboutUser = entry.aboutUser === true
      entries.push({ key: entry.key, aboutUser })
      if (aboutUser) {
        items.push({
          index,
          title: entry.title.replace(/\s+/g, ' ').slice(0, 200),
          description:
            typeof entry.description === 'string'
              ? entry.description.replace(/\s+/g, ' ').slice(0, 500)
              : '',
        })
      }
    }
    sources.push({ agentId: source.agentId, project })
    groups.push({
      agent: source.agentName.slice(0, 120),
      project: source.projectName.slice(0, 200),
      count: source.entries.length,
      items,
    })
  }
  return {
    sources,
    entries,
    groups,
    fingerprint: JSON.stringify([providers, sources, entries, groups]),
  }
}

export function authorizeImport(
  overview: MemoryOverview,
  selection: ReturnType<typeof importSelection>,
  global: number[],
) {
  const count = selection.entries.length
  if (!count || new Set(global).size !== global.length) throw new PreviewError('invalid_request')
  const keys = global.map((index) => {
    const entry = selection.entries[index]
    if (!entry?.aboutUser) throw new PreviewError('operation_restricted')
    return entry.key
  })
  const writable = (layer: MemoryLayer) => {
    const status = overview.layers?.[layer]
    return (
      !status ||
      (status.state === 'ready' && (status.capabilities?.write ?? status.backendId === BUILTIN))
    )
  }
  if ((keys.length > 0 && !writable('global')) || (keys.length < count && !writable('project'))) {
    throw new PreviewError('operation_restricted')
  }
  return { sources: selection.sources, global: keys }
}
