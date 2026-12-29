// The driver of each protocol an agent speaks, and the one an agent starts through.

import type { AgentId } from '@shared/thread'
import { restoreConfig as restoreAcp } from './acp/stored-config'
import { protocolOf, type AgentDefinition, type AgentProtocol } from './catalog'
import { restoreConfig as restoreClaude } from './claude/stored-config'
import type { AgentDriver, HostedDriver, ProcessDriver } from './driver'
import { heldBack, inNpmRange, letThrough, type HarnessRule } from './harness-manifest'

/** Status and stored options need these fields even for agents that never run. */
type LazyDriver<D extends AgentDriver> = Omit<D, 'connect'> & { load(): Promise<D> }
export type DriverEntry = AgentDriver | LazyDriver<HostedDriver> | LazyDriver<ProcessDriver>

export const DRIVERS: Readonly<Record<AgentProtocol, DriverEntry>> = {
  acp: {
    kind: 'process',
    restoreConfig: restoreAcp,
    load: async () => (await import('./acp/driver')).ACP_DRIVER,
  },
  'acp-folders': {
    kind: 'hosted',
    restoreConfig: restoreAcp,
    load: async () => (await import('./acp/driver')).ACP_FOLDERS_DRIVER,
  },
  'acp-providers': {
    kind: 'hosted',
    restoreConfig: restoreAcp,
    load: async () => (await import('./acp/driver')).ACP_PROVIDERS_DRIVER,
  },
  'claude-sdk': {
    kind: 'hosted',
    reads: { limits: true, context: true },
    restoreConfig: restoreClaude,
    load: async () => (await import('./claude/driver')).CLAUDE_SDK_DRIVER,
  },
  'cline-sdk': {
    kind: 'hosted',
    load: async () => (await import('./cline/driver')).CLINE_SDK_DRIVER,
  },
  'codex-app-server': {
    kind: 'process',
    reads: { limits: true, contextEstimates: true },
    load: async () => (await import('./codex/driver')).CODEX_DRIVER,
  },
  'dsh-sdk': { kind: 'hosted', load: async () => (await import('./dsh/driver')).DSH_DRIVER },
  external: { kind: 'hosted', connect: (context) => context.def.external!.connect(context) },
  'opencode-server': {
    kind: 'hosted',
    load: async () => (await import('./opencode/driver')).OPENCODE_SERVER_DRIVER,
  },
  'pi-rpc': { kind: 'hosted', load: async () => (await import('./pi/driver')).PI_DRIVER },
  'zcode-cli': { kind: 'hosted', load: async () => (await import('./zcode/driver')).ZCODE_DRIVER },
}

/** What replaces the catalog's protocols or the built-in drivers, as a test does. */
export interface DriverOverrides {
  /** Each agent's protocol over the catalog's, such as the fake ACP agent under another's id. */
  protocols?: Partial<Record<AgentId, AgentProtocol>>
  drivers?: Partial<Record<AgentProtocol, AgentDriver>>
}

/**
 * The harness's preferred interface when a start can run on it: its program is a `version` the
 * catalog checked the interface on or the manifest's `rule` lets through, the rule does not hold
 * that version back, and a start over it has not `failed` for that version. Null for a start on
 * the definition's protocol.
 */
export function preferredProtocol(
  def: AgentDefinition,
  version: string | null,
  rule: HarnessRule | null,
  failed: string | null,
): AgentProtocol | null {
  const preferred = def.preferred
  if (!preferred || version === null || failed === version) return null
  const checked = inNpmRange(version, preferred.checked) || letThrough(rule, version)
  if (!checked || heldBack(rule, version)) return null
  return preferred.protocol
}

/** The protocol a launch speaks: the preferred one it `chose`, else the agent's own. */
export function protocolFor(
  def: AgentDefinition,
  overrides: DriverOverrides = {},
  chosen: AgentProtocol | null = null,
): AgentProtocol {
  return chosen ?? overrides.protocols?.[def.id] ?? protocolOf(def)
}

export function driverOf(
  def: AgentDefinition,
  overrides: DriverOverrides = {},
  chosen: AgentProtocol | null = null,
): DriverEntry {
  const protocol = protocolFor(def, overrides, chosen)
  return overrides.drivers?.[protocol] ?? DRIVERS[protocol]
}
