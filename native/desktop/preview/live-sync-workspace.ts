// Host-only projection for the optional workspace collections. There is
// no renderer-selected path, key, host, shell or remote port in this interface.
import { THEME_MIX_PARTS, themeHasMixPart, type ThemeMixPart } from '@shared/themes'
import type { ThemeAvailability } from './live-client-prefs'
import type { ConfigSyncDomain, SyncConflictCopy } from '@shared/config-sync'
import type { HostConfigSyncBridge, SyncUnavailableScope } from '@shared/config-sync-bridge'
import type { ThemeStore } from '../../../src/host-services/themes'
import { isScopeUnavailable } from '../../../src/host-services/sync/manager'
import { DesktopLocalSyncAdapter } from '../../../src/host-services/sync/local-adapter'
import type {
  LocalSyncAdapter,
  SyncApplyBatch,
  SyncApplyResult,
  SyncRestoreContext,
} from '../../../src/host-services/sync/manager'
import {
  assertNoSensitiveLeak,
  exportPortableWorkspace,
  type ExportedSyncItems,
  type LocalSyncInput,
  type LocalBotOwnerIdentity,
} from '../../../src/host-services/sync/provider'
import {
  checkDocuments,
  keepBothDocuments,
  readCommands,
  readWorkflows,
} from './live-sync-documents'
import {
  collections,
  enabledItem,
  collectionOf,
  collectionDomains,
  optionalChoices,
  type Collection,
  type CollectionChoices,
} from './live-sync-domains'
import type { DesktopRuntime } from './live-services'
import { PreviewError } from './protocol'

export interface NetworkSync {
  hostSyncSupport(runtime: DesktopRuntime): { hostsNetwork: boolean; sshBookmarks: boolean }
  createHostSyncAdapter(
    runtime: DesktopRuntime,
    selection: { hostsNetwork: boolean; sshBookmarks: boolean },
    assertAlive: () => void,
  ): LocalSyncAdapter
  describeHostChange(domain: string, itemId: string, value?: unknown): string[]
}

export interface SecretSync {
  secretSyncSupported(runtime: DesktopRuntime): boolean
  createSecretSyncAdapter(runtime: DesktopRuntime, assertAlive: () => void): LocalSyncAdapter
}
export interface WorkspaceSync {
  supported: readonly Collection[]
  readThemeAvailability?(): Promise<ThemeAvailability>
  keepBoth?(conflict: SyncConflictCopy, check: () => void): Promise<void>
  create(
    choices: CollectionChoices,
    deviceId: string,
    assertAlive: () => void,
    owner?: LocalBotOwnerIdentity,
  ): LocalSyncAdapter
  describeHostChange?: NetworkSync['describeHostChange']
}

type Scope = SyncUnavailableScope | 'workflows'
const scopes: Partial<Record<Collection, Scope>> = {
  skills: 'skills.custom',
  workflows: 'workflows',
  plugins: 'plugins',
  memory: 'memory',
  tasksBoard: 'tasksBoard',
  botPersonas: 'optional.botPersonas',
  routines: 'optional.routines',
  modelProviders: 'optional.modelProviders',
}

function unavailable(): never {
  throw new PreviewError('operation_restricted')
}

function selectedScopes(choices: CollectionChoices): Set<Scope> {
  const out = new Set<Scope>()
  for (const collection of collections) {
    const scope = scopes[collection]
    if (choices[collection] && scope) out.add(scope)
  }
  return out
}

// Collection keys are part of the authorization. A routine must never be
// accepted as a Bot, or one file be overwritten using another item's approval.
function matchesRecord(domain: ConfigSyncDomain, key: string, value: unknown): boolean {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return false
  const {
    kind,
    id,
    themeId,
    layer,
    botId,
    projectKey,
    key: project,
  } = value as Record<string, unknown>
  const named = typeof id === 'string' && !!id
  switch (domain) {
    case 'optional':
      return (
        named &&
        typeof kind === 'string' &&
        ['bot_persona', 'routine', 'ssh_bookmark', 'ssh_credential', 'model_provider'].includes(
          kind,
        ) &&
        key === kind.replace('_', '-') + ':' + id
      )
    case 'skills':
      return kind === 'builtin_disabled'
        ? key === '_builtin-disabled'
        : (kind === 'ref' || kind === 'custom') && named && key === kind + ':' + id
    case 'mcp':
      return kind === 'kettu_builtin'
        ? key === '_kettu-builtin'
        : kind === 'server' && named && key === 'server:' + id
    case 'themes':
      return kind === 'tweak'
        ? typeof themeId === 'string' && key === 'tweak:' + themeId
        : (kind === 'catalog' || kind === 'custom') && named && key === id
    case 'plugins':
    case 'workflows':
      return named && key === id
    case 'commands-roles':
      return named && (kind === 'command' || kind === 'role') && key === kind + ':' + id
    case 'memory':
      if (!named) return false
      if (layer === 'global') return key === 'global:' + id
      if (layer === 'project') return key === 'project:' + (projectKey || 'default') + ':' + id
      return layer === 'bot' && key === 'bot:' + (botId || 'default') + ':' + id
    case 'tasks-board':
      return typeof project === 'string' && key === 'project:' + project
    case 'hosts-network':
      // The network adapter validates its separate set of records and permissions.
      return true
    default:
      return false
  }
}

function networkItem(item: { domain: ConfigSyncDomain; itemId: string }): boolean {
  return (
    item.domain === 'hosts-network' || collectionOf(item.domain, item.itemId) === 'sshBookmarks'
  )
}

function split(
  batch: SyncApplyBatch,
  select: (item: { domain: ConfigSyncDomain; itemId: string }) => boolean,
): SyncApplyBatch {
  return {
    settings: {},
    upserts: batch.upserts.filter(select),
    deletes: batch.deletes.filter(select),
  }
}

export function restoreChanges(
  snapshot: ExportedSyncItems,
  current: ExportedSyncItems,
  choices: CollectionChoices,
  context: SyncRestoreContext,
): SyncApplyBatch {
  const change: SyncApplyBatch = { settings: {}, upserts: [], deletes: [] }
  const optional = optionalChoices(choices)
  const unavailableScopes = new Set<SyncUnavailableScope>([
    ...(current.unavailableScopes ?? []),
    ...(snapshot.unavailableScopes ?? []),
  ])
  for (const domain of collectionDomains(choices)) {
    if (domain === 'settings' || domain === 'secrets' || !context.domains?.includes(domain))
      continue
    if (
      !snapshot[domain] ||
      typeof snapshot[domain] !== 'object' ||
      Array.isArray(snapshot[domain])
    )
      unavailable()
    const enabled = (key: string) => {
      const selected = collectionOf(domain, key)
      if (!selected || !choices[selected] || isScopeUnavailable(domain, key, unavailableScopes))
        return false
      if (domain !== 'optional') return true
      const opt = selected as keyof typeof optional
      return optional[opt] && context.optionalDomains?.[opt] === true
    }
    for (const itemId of Object.keys(current[domain])) {
      if (enabled(itemId) && !Object.hasOwn(snapshot[domain], itemId))
        change.deletes.push({ domain, itemId })
    }
    for (const [itemId, value] of Object.entries(snapshot[domain])) {
      if (!enabled(itemId)) continue
      if (
        domain === 'optional' &&
        value &&
        typeof value === 'object' &&
        ('forceInstantiate' in value || 'relocatedTo' in value)
      )
        unavailable()
      if (JSON.stringify(current[domain][itemId]) !== JSON.stringify(value))
        change.upserts.push({ domain, itemId, value })
    }
  }
  return change
}

export function createWorkspaceSync(
  runtime: DesktopRuntime,
  network?: NetworkSync,
  secrets?: SecretSync,
): WorkspaceSync {
  const networkSupport = network?.hostSyncSupport(runtime)
  const supported = collections.filter((name) => {
    if (name === 'secrets') return !!secrets?.secretSyncSupported(runtime)
    if (name === 'themes') return !!runtime.settings.themes
    if (name === 'hostsNetwork' || name === 'sshBookmarks') return !!networkSupport?.[name]
    return !scopes[name] || !!runtime.configSync
  })
  const readThemeAvailability = runtime.settings.themes
    ? async () =>
        runtime.settings.themes.withSyncStore(async (store) => {
          const result = new Map<string, Set<ThemeMixPart>>()
          for (const id of store.installedIds()) {
            const theme = store.effectiveTheme(id)
            if (theme)
              result.set(
                id,
                new Set(THEME_MIX_PARTS.filter((part) => themeHasMixPart(theme, part))),
              )
          }
          return result
        })
    : undefined
  return {
    supported,
    readThemeAvailability,
    describeHostChange: network?.describeHostChange,
    async keepBoth(conflict, check) {
      check()
      const { domain, itemId, remoteValue } = conflict
      if (
        (domain !== 'workflows' && domain !== 'commands-roles') ||
        !matchesRecord(domain, itemId, remoteValue)
      )
        unavailable()
      assertNoSensitiveLeak(remoteValue, 'workspace collection')
      const workflow = domain === 'workflows'
      if (workflow && !runtime.configSync) unavailable()
      const library = workflow
        ? await runtime.configSync?.readSnapshot(new Set(['workflows']))
        : undefined
      check()
      await keepBothDocuments(runtime.profile, conflict, library?.pluginWorkflowIds ?? [], check)
      check()
      if (workflow) {
        const result = await runtime.configSync!.applyChanges({ refreshWorkflows: true })
        check()
        if (result.warnings?.length) throw new PreviewError('request_failed')
      }
    },
    create(choices, deviceId, check, botOwner) {
      if (collections.some((key) => choices[key] && !supported.includes(key))) unavailable()
      const networkAdapter =
        choices.hostsNetwork || choices.sshBookmarks
          ? network?.createHostSyncAdapter(
              runtime,
              { hostsNetwork: !!choices.hostsNetwork, sshBookmarks: !!choices.sshBookmarks },
              check,
            )
          : undefined
      const secretAdapter = choices.secrets
        ? secrets?.createSecretSyncAdapter(runtime, check)
        : undefined
      const requested = selectedScopes(choices)
      const settings = runtime.settings
      const owner: LocalBotOwnerIdentity = botOwner ?? { hostId: null, hostName: null, deviceId }
      const readHost = async () => {
        check()
        if (!requested.size) return
        const snap = await runtime.configSync?.readSnapshot(requested)
        check()
        if (!snap) throw new PreviewError('request_failed')
        return snap
      }
      const bridge: HostConfigSyncBridge | undefined = runtime.configSync
        ? {
            readSnapshot: async () => (await readHost()) ?? null,
            applyChanges: async (request) => {
              check()
              const result = await runtime.configSync!.applyChanges(request)
              check()
              return result
            },
          }
        : undefined
      const readLocalInput = async (): Promise<LocalSyncInput> => {
        check()
        const file = await settings.readTrustedSnapshot()
        check()
        const host = await readHost()
        const input: LocalSyncInput = { unavailableScopes: host?.unavailableScopes }
        if (choices.themes) {
          await settings.themes.withSyncStore(async (store) => {
            check()
            input.themes = await store.syncInputs()
            input.themeTweaks = await store.syncTweakInputs()
            input.failedThemeIds = store.failedThemeIds()
            if (input.failedThemeIds.length) throw new PreviewError('request_failed')
          })
        }
        if (choices.skills) {
          input.skills = {
            disabledBuiltinSkills: file.marketplace.disabledBuiltinSkills ?? [],
            refs: file.marketplace.skills.filter(
              (s) => s.source !== 'local' && s.source !== 'plugin',
            ),
            custom: host?.customSkills,
          }
        }
        if (choices.mcp) {
          const { off, disabledGroups, disabledTools } = file.mcp.kettu
          input.mcp = {
            kettuBuiltin: { off, disabledGroups, disabledTools },
            servers: file.marketplace.mcp,
          }
        }
        check()
        if (choices.workflows)
          input.workflows = await readWorkflows(runtime.profile, host?.pluginWorkflowIds ?? [])
        if (choices.commandsRoles) input.commandsRoles = await readCommands(runtime.profile)
        if (choices.plugins) input.plugins = host?.plugins
        if (choices.memory) {
          input.memories = host?.memories
          if (host?.deletedMemories) input.deletedMemories = host.deletedMemories
        }
        if (choices.tasksBoard) input.tasksBoard = host?.projectMetas
        if (choices.botPersonas || choices.routines || choices.modelProviders)
          input.optional = {
            ...(choices.botPersonas ? { botPersonas: host?.botPersonas, botOwner: owner } : {}),
            ...(choices.routines ? { routines: host?.routines } : {}),
            ...(choices.modelProviders ? { modelProviders: host?.modelProviders } : {}),
          }
        if (secretAdapter) {
          check()
          const vault = await secretAdapter.readLocalInput()
          check()
          if (!vault.secretsVault) throw new PreviewError('request_failed')
          input.secretsVault = vault.secretsVault
          if (vault.unavailableScopes?.length)
            input.unavailableScopes = [
              ...(input.unavailableScopes ?? []),
              ...vault.unavailableScopes,
            ]
        }
        if (networkAdapter) {
          const remote = await networkAdapter.readLocalInput()
          if (remote.unavailableScopes?.length)
            input.unavailableScopes = [
              ...(input.unavailableScopes ?? []),
              ...remote.unavailableScopes,
            ]
          if (choices.hostsNetwork) input.hostsNetwork = remote.hostsNetwork
          if (choices.sshBookmarks)
            input.optional = {
              ...input.optional,
              sshBookmarks: remote.optional?.sshBookmarks,
              sshCredentials: remote.optional?.sshCredentials,
            }
        }
        check()
        return input
      }

      const applyRemoteChanges = async (batch: SyncApplyBatch): Promise<SyncApplyResult> => {
        check()
        if (
          Object.keys(batch.settings).length ||
          [...batch.upserts, ...batch.deletes].some(
            (item) => !enabledItem(choices, item.domain, item.itemId),
          )
        )
          unavailable()
        for (const { domain, itemId, value } of batch.upserts) {
          if (domain === 'secrets') continue
          assertNoSensitiveLeak(value, 'workspace collection')
          if (!matchesRecord(domain, itemId, value)) unavailable()
        }
        const local = split(batch, (item) => item.domain !== 'secrets' && !networkItem(item))
        const remote = split(batch, networkItem)
        const credentials = split(batch, (item) => item.domain === 'secrets')
        const changed = [...local.upserts, ...local.deletes]
        const files = changed.some((v) => v.domain === 'workflows' || v.domain === 'commands-roles')
        let verifyDocuments: (() => Promise<void>) | undefined
        if (files) {
          const workflows = changed.some((v) => v.domain === 'workflows')
            ? await runtime.configSync?.readSnapshot(new Set(['workflows']))
            : undefined
          check()
          verifyDocuments = await checkDocuments(
            runtime.profile,
            local,
            workflows?.pluginWorkflowIds ?? [],
          )
        }
        const reviewed = await settings.readTrustedSnapshot()
        const apply = async (themes?: ThemeStore) => {
          check()
          let warned = false
          const desktop = new DesktopLocalSyncAdapter({
            userDataPath: runtime.profile,
            settings: {
              get: () => reviewed,
              update: (patch) => settings.applySyncedMarketplace(reviewed, patch, check),
              addOwnRelay: unavailable,
              updateOwnRelay: unavailable,
              removeOwnRelay: unavailable,
              useOwnRelay: unavailable,
            },
            themes,
            agentHost: bridge,
            hostIdentity: { getSelf: () => owner },
            isBotPersonasBackupOnly: () => !!choices.botPersonasBackupOnly,
            log: {
              info: () => {},
              warn: () => {
                warned = true
              },
              error: () => {
                warned = true
              },
            },
          })
          const result = await desktop.applyRemoteChanges(local)
          check()
          if (
            warned &&
            ![...(result.upserts ?? []), ...(result.deletes ?? [])].some(
              (x) => x.status !== 'applied',
            )
          )
            throw new PreviewError('request_failed')
          return result
        }
        const ordinary = changed.length
          ? changed.some((v) => v.domain === 'themes')
            ? await settings.themes.withSyncStore((store) => apply(store))
            : await apply()
          : undefined
        check()
        if (verifyDocuments) {
          await verifyDocuments()
          check()
        }
        let peers: SyncApplyResult | void = undefined
        if (remote.upserts.length || remote.deletes.length) {
          if (!networkAdapter) unavailable()
          peers = await networkAdapter.applyRemoteChanges(remote)
          if (peers?.deletes?.some((change) => change.status !== 'applied'))
            throw new PreviewError('conflict')
        }
        check()
        let keys: SyncApplyResult | void = undefined
        if (credentials.upserts.length || credentials.deletes.length) {
          if (!secretAdapter) unavailable()
          keys = await secretAdapter.applyRemoteChanges(credentials)
          check()
          if (keys?.deletes?.some((item) => item.status !== 'applied'))
            throw new PreviewError('conflict')
        }
        return {
          upserts: [
            ...(ordinary?.upserts ?? []),
            ...(peers?.upserts ?? []),
            ...(keys?.upserts ?? []),
          ],
          deletes: [
            ...(ordinary?.deletes ?? []),
            ...(peers?.deletes ?? []),
            ...(keys?.deletes ?? []),
          ],
        }
      }
      return {
        readLocalInput,
        applyRemoteChanges,
        restoreBackupState: async (snapshot, context) => {
          if (!context) unavailable()
          const current = exportPortableWorkspace(await readLocalInput(), {
            optionalDomains: optionalChoices(choices),
          })
          const result = await applyRemoteChanges(
            restoreChanges(snapshot, current, choices, context),
          )
          if (
            [...(result.upserts ?? []), ...(result.deletes ?? [])].some(
              (x) => x.status !== 'applied',
            )
          )
            throw new PreviewError('request_failed')
        },
      }
    },
  }
}
