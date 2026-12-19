// The renderer can select these exact names, never arbitrary domains, item IDs,
// filenames, values, backend addresses or credential stores.
import {
  decodeSyncItemId,
  type ConfigSyncDomain,
  type SyncOptionalDomains,
} from '@shared/config-sync'
import { PreviewError } from './protocol'

export const collections = [
  'themes',
  'skills',
  'mcp',
  'workflows',
  'commandsRoles',
  'plugins',
  'memory',
  'secrets',
  'hostsNetwork',
  'tasksBoard',
  'botPersonas',
  'routines',
  'sshBookmarks',
  'modelProviders',
] as const
export type Collection = (typeof collections)[number]
export type CollectionChoices = Partial<Record<Collection | 'botPersonasBackupOnly', true>>

export function isCollection(name: unknown): name is Collection {
  return typeof name === 'string' && collections.some((key) => key === name)
}

const domainNames: Record<Collection, ConfigSyncDomain> = {
  themes: 'themes',
  skills: 'skills',
  mcp: 'mcp',
  workflows: 'workflows',
  commandsRoles: 'commands-roles',
  plugins: 'plugins',
  memory: 'memory',
  secrets: 'secrets',
  hostsNetwork: 'hosts-network',
  tasksBoard: 'tasks-board',
  botPersonas: 'optional',
  routines: 'optional',
  sshBookmarks: 'optional',
  modelProviders: 'optional',
}

export function collectionOf(domain: ConfigSyncDomain, id: string): Collection | undefined {
  if (domain !== 'optional') return collections.find((choice) => domainNames[choice] === domain)
  const logical = decodeSyncItemId(id) ?? id
  if (logical.startsWith('bot-persona:')) return 'botPersonas'
  if (logical.startsWith('routine:')) return 'routines'
  if (logical.startsWith('ssh-bookmark:') || logical.startsWith('ssh-credential:'))
    return 'sshBookmarks'
  if (logical.startsWith('model-provider:')) return 'modelProviders'
  return
}

export function parseCollections(raw: unknown): CollectionChoices {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw))
    throw new PreviewError('invalid_request')
  const choices: CollectionChoices = {}
  for (const key of Object.keys(raw)) {
    if (
      (!isCollection(key) && key !== 'botPersonasBackupOnly') ||
      Object.getOwnPropertyDescriptor(raw, key)?.value !== true
    )
      throw new PreviewError('invalid_request')
    choices[key] = true
  }
  if (choices.botPersonasBackupOnly && !choices.botPersonas)
    throw new PreviewError('invalid_request')
  return choices
}

export function collectionDomains(choices: CollectionChoices): ConfigSyncDomain[] {
  return [...new Set(collections.filter((c) => choices[c]).map((c) => domainNames[c]))]
}

export function optionalChoices(choices: CollectionChoices): SyncOptionalDomains {
  return {
    botPersonas: !!choices.botPersonas,
    routines: !!choices.routines,
    sshBookmarks: !!choices.sshBookmarks,
    modelProviders: !!choices.modelProviders,
  }
}

export function enabledItem(
  choices: CollectionChoices,
  domain: ConfigSyncDomain,
  itemId: string,
): boolean {
  const type = collectionOf(domain, itemId)
  return !!type && !!choices[type]
}
