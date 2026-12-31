// Local external desktop browser host for GPUI live-service.
// Bridges AgentHost `host:browser-*` control messages and session-level Share Tab / takeover
// controls onto connected Chrome/Edge extensions (Native Messaging) and Chrome 144+ AutoConnect.

import { isAbsolute, join, resolve } from 'node:path'
import type { BrowserFocus } from './live-sidecar'
import type { HostEvent } from '@shared/agent-host'
import type {
  BrowserCallAnswer,
  BrowserOriginAnswer,
  BrowserOriginDecision,
  ExternalActiveSession,
  ExternalBrowserNotice,
  ExternalBrowserSessionState,
  ExternalChromeTabChoice,
  SessionBrowserEngine,
  SessionBrowserTab,
} from '@shared/browser'
import type { ControlOutcome } from '@shared/control'
import type { HostToMain } from '@shared/host-control'
import { writeLog } from '@shared/log/process-log'
import type { SettingsFile } from '@shared/settings'
import { version } from '../../../package.json'
import type {
  AutoConnectEnv,
  DiscoveredActivePort,
} from '../../../src/host-services/browser/autoconnect-port'
import type {
  ExtensionConnection,
  ExtensionServer,
} from '../../../src/host-services/browser/extension-server'
import type { ExternalCdpClient } from '../../../src/host-services/browser/external-cdp'
import { ExternalBrowserTools } from '../../../src/host-services/browser/external-tools'
import {
  connectDescriptorPath,
  currentNativeHostEnv,
  localFile,
  registeredBrowsers,
  stableNativeHostDir,
  type NativeHostEnv,
  type NativeHostRegistrationResult,
} from '../../../src/host-services/browser/native-messaging'
import { BrowserOrigins, BrowserOriginStore } from '../../../src/host-services/browser/origins'
import { readJsonFile } from '../../../src/host-services/json-file'
import { PreviewError } from './protocol'

export type ExternalBrowserConnectionEvent = 'connect' | 'disconnect' | 'renameProfile'

export interface ExternalBrowserAgentHost {
  browserWaiting?(callId: number, waiting: boolean): void
  browserOriginAsked?(requestId: number, sessionId: string, origin: string): void
  browserOriginSettled?(requestId: number, decision: BrowserOriginAnswer): void
  browserHandedBack?(sessionId: string, durationMs: number): void
  browserAskAnswered?(sessionId: string, outcome: ControlOutcome): void
  browserBound?(sessionIds: readonly string[]): void
  browserTabsChanged?(sessionId: string, tabs: SessionBrowserTab[]): void
  browserTabsSynced?(sessions: Record<string, SessionBrowserTab[]>): void
}

export interface ExternalBrowserCallHandler {
  handleCall(
    message: Extract<HostToMain, { type: 'host:browser-call' }>,
  ): Promise<BrowserCallAnswer>
  handleOriginDecide(message: Extract<HostToMain, { type: 'host:browser-origin-decide' }>): void
  handleTurnEnded(sessionId: string): void
  handleAskAnswer(sessionId: string, outcome: ControlOutcome): void
}

export interface ExternalBrowserHostOptions {
  profile: string
  settings(): SettingsFile
  helperBinaryPath?: string
  env?: NativeHostEnv
  programs?: string[]
  transport?: 'tcp' | 'unix'
  appVersion?: string
  originWaitMs?: number
  onSessionState?(state: ExternalBrowserSessionState): void
  onExternalNotice?(notice: ExternalBrowserNotice): void
  focusKettu?(): void
  createClient?(options: ConstructorParameters<typeof ExternalCdpClient>[0]): ExternalCdpClient
  discoverPort?: () => Promise<DiscoveredActivePort | null>
  registerHost?: () => Promise<NativeHostRegistrationResult>
  extensionServerOptions?: Partial<ConstructorParameters<typeof ExtensionServer>[0]>
}

export interface SanitizedExtensionProfile {
  instanceId: string
  browser: string
  name: string
  extension: string
  preferred: boolean
  activeTabs: number
}

export interface SanitizedSessionBrowserOverview {
  action: 'sessionBrowser'
  command: 'overview'
  profiles: SanitizedExtensionProfile[]
  directConnected: boolean
  directBrowser: string | null
  directPort: number | null
  pendingShared: boolean
}

export interface SanitizedSessionBrowserSnapshot {
  action: 'sessionBrowser'
  sessionId: string
  rowId?: number
  engine: SessionBrowserEngine
  connected: boolean
  browserName: string | null
  browserVersion: string | null
  profileName: string | null
  instanceId: string | null
  control: ExternalBrowserSessionState['control']
  agentTab: string | null
  tabs: ExternalBrowserSessionState['tabs']
  privateTabCount: number
  error: string | null
  profiles: SanitizedExtensionProfile[]
}

const hostsByProfile = new Map<string, ExternalBrowserHost>()

function profileKey(profile: string): string {
  const resolved = resolve(profile)
  return process.platform === 'win32' ? resolved.toLowerCase() : resolved
}

export function registerExternalBrowserHost(profile: string, host: ExternalBrowserHost): void {
  hostsByProfile.set(profileKey(profile), host)
}

export function getExternalBrowserHost(profile: string): ExternalBrowserHost | undefined {
  return hostsByProfile.get(profileKey(profile))
}

export function unregisterExternalBrowserHost(profile: string, host: ExternalBrowserHost): void {
  const key = profileKey(profile)
  if (hostsByProfile.get(key) === host) {
    hostsByProfile.delete(key)
  }
}

const MAX_SESSION_ID_LENGTH = 128
const MAX_TARGET_ID_LENGTH = 256
const MAX_LABEL_LENGTH = 200

function hasControlChars(text: string): boolean {
  for (let i = 0; i < text.length; i++) {
    const code = text.charCodeAt(i)
    if (code <= 0x1f || code === 0x7f) return true
  }
  return false
}

function validId(value: unknown, maxLength: number): value is string {
  return (
    typeof value === 'string' &&
    value.length > 0 &&
    value.length <= maxLength &&
    !hasControlChars(value)
  )
}

function sanitizeDisplay(text: string, limit = MAX_LABEL_LENGTH): string {
  return Array.from(text)
    .filter((c) => c >= ' ' && c !== '\x7f' && !/[\u0080-\u009f\u202a-\u202e\u2066-\u2069]/.test(c))
    .slice(0, limit)
    .join('')
    .trim()
}

function isOriginDecision(value: unknown): value is BrowserOriginDecision {
  return value === 'session' || value === 'project' || value === 'deny'
}

function isControlOutcome(value: unknown): value is ControlOutcome {
  return value === 'done' || value === 'skipped'
}

function isSessionEngine(value: unknown): value is SessionBrowserEngine {
  return value === 'builtin' || value === 'extension' || value === 'autoconnect'
}

export class ExternalBrowserHost implements ExternalBrowserCallHandler {
  readonly tools: ExternalBrowserTools
  readonly origins: BrowserOrigins
  private readonly env: NativeHostEnv
  private readonly connectorFile: string
  private readonly connectionListeners = new Set<(event: ExternalBrowserConnectionEvent) => void>()
  private readonly sessionListeners = new Set<(state: ExternalBrowserSessionState) => void>()
  private readonly noticeListeners = new Set<(notice: ExternalBrowserNotice) => void>()
  private agentHost: ExternalBrowserAgentHost | null = null
  private closed = false

  private constructor(
    private readonly opts: ExternalBrowserHostOptions,
    store: BrowserOriginStore,
  ) {
    if (!isAbsolute(opts.profile)) throw new PreviewError('operation_restricted')
    this.env = opts.env ?? currentNativeHostEnv()
    this.connectorFile = join(opts.profile, 'gpui-browser-connector.json')
    const autoEnv: AutoConnectEnv = {
      platform: this.env.platform,
      home: this.env.home,
      localAppData: this.env.localAppData,
      configHome: this.env.xdgConfigHome,
      programFiles:
        opts.programs ??
        [process.env.ProgramFiles, process.env['ProgramFiles(x86)']].filter(
          (p): p is string => !!p && isAbsolute(p),
        ),
    }

    this.origins = new BrowserOrigins(store, {
      asked: ({ id, sessionId, origin }) => {
        this.agentHost?.browserOriginAsked?.(id, sessionId, origin)
      },
      settled: ({ id, decision }) => {
        this.agentHost?.browserOriginSettled?.(id, decision)
      },
      changed: () => {},
      strictPermissions: () => opts.settings().general.strictPermissions,
      waitMs: opts.originWaitMs,
    })

    this.tools = new ExternalBrowserTools({
      env: autoEnv,
      origins: this.origins,
      appVersion: opts.appVersion ?? version,
      helperBinaryPath: opts.helperBinaryPath,
      settings: opts.settings,
      handedBack: (sessionId, durationMs) => {
        this.agentHost?.browserHandedBack?.(sessionId, durationMs)
      },
      askAnswered: (sessionId, outcome) => {
        this.agentHost?.browserAskAnswered?.(sessionId, outcome)
      },
      waiting: (callId, waiting) => {
        this.agentHost?.browserWaiting?.(callId, waiting)
      },
      onSessionState: (state) => {
        opts.onSessionState?.(state)
        for (const listener of [...this.sessionListeners]) {
          try {
            listener(state)
          } catch {
            // Isolate UI subscriber failures.
          }
        }
      },
      onSessionTabsChanged: (sessionId, tabs) => {
        this.agentHost?.browserTabsChanged?.(sessionId, tabs)
      },
      onBoundSessionsChanged: (sessionIds) => {
        this.agentHost?.browserBound?.(sessionIds)
      },
      onExternalNotice: (notice) => {
        opts.onExternalNotice?.(notice)
        for (const listener of [...this.noticeListeners]) {
          try {
            listener(notice)
          } catch {
            // Isolate UI subscriber failures.
          }
        }
      },
      onExtensionConnectionsChanged: (reason) => {
        this.notifyConnectionListeners(reason)
      },
      onExtensionProfileRenamed: () => {
        this.notifyConnectionListeners('renameProfile')
      },
      focusKettu: opts.focusKettu,
      log: (level, message) => writeLog(level, 'external-browser', message),
      createClient: opts.createClient,
      discoverPort: opts.discoverPort,
      registerHost: opts.registerHost,
      extensionServerOptions: {
        env: this.env,
        ...(opts.transport ? { transport: opts.transport } : {}),
        ...opts.extensionServerOptions,
      },
    })
  }

  static async create(opts: ExternalBrowserHostOptions): Promise<ExternalBrowserHost> {
    if (!isAbsolute(opts.profile)) throw new PreviewError('operation_restricted')
    const store = await BrowserOriginStore.load(opts.profile)
    return new ExternalBrowserHost(opts, store)
  }

  get extensionServer(): ExtensionServer {
    return this.tools.external.getExtensionServer()
  }

  /** Resumes the Native Messaging IPC listener only when the user previously enabled it. */
  async resume(): Promise<void> {
    if (this.closed || this.extensionServer.isListening) return
    if (!(await localFile(this.connectorFile))) return
    const saved = await readJsonFile(this.connectorFile)
    if (
      saved.kind !== 'ok' ||
      !saved.value ||
      typeof saved.value !== 'object' ||
      !('enabled' in saved.value) ||
      saved.value.enabled !== true
    ) {
      return
    }
    if (this.opts.helperBinaryPath) {
      const browsers = await registeredBrowsers(this.opts.helperBinaryPath, this.env)
      if (browsers.length === 0) return
      this.tools.external.setNativeHostRegistrations(this.opts.helperBinaryPath, browsers)
    }
    try {
      await localFile(stableNativeHostDir(this.env), true)
      await localFile(connectDescriptorPath(this.env))
      if (!this.closed && !this.extensionServer.isListening) {
        await this.extensionServer.start()
      }
    } catch (error) {
      writeLog(
        'warn',
        'external-browser',
        `Could not resume extension listener: ${error instanceof Error ? error.message : String(error)}`,
      )
    }
  }

  bind(host: ExternalBrowserAgentHost | null): void {
    this.agentHost = host
    if (host) {
      const bound = this.tools.external.boundSessionIds()
      if (bound.length > 0) host.browserBound?.(bound)
    }
  }

  subscribeConnectionEvents(listener: (event: ExternalBrowserConnectionEvent) => void): () => void {
    this.connectionListeners.add(listener)
    return () => {
      this.connectionListeners.delete(listener)
    }
  }

  subscribeSessionState(listener: (state: ExternalBrowserSessionState) => void): () => void {
    this.sessionListeners.add(listener)
    return () => {
      this.sessionListeners.delete(listener)
    }
  }

  subscribeExternalNotice(listener: (notice: ExternalBrowserNotice) => void): () => void {
    this.noticeListeners.add(listener)
    return () => {
      this.noticeListeners.delete(listener)
    }
  }

  /** Returns sanitized connection overview for the session header toolbar. */
  async connectionOverview(): Promise<SanitizedSessionBrowserOverview> {
    const status = await this.tools.external.status()
    return {
      action: 'sessionBrowser',
      command: 'overview',
      profiles: this.sanitizedProfiles(),
      directConnected: status.connected,
      directBrowser: status.browserName ? sanitizeDisplay(status.browserName, 80) || null : null,
      directPort: status.port,
      pendingShared: this.tools.external.hasPendingSharedTabs(),
    }
  }

  /** Transfers the row's private pages and external binding on the first message. */
  transferSession(fromSessionId: string, toSessionId: string): boolean {
    if (this.closed || fromSessionId === toSessionId) return false
    this.tools.builtin?.transferDraft(fromSessionId, toSessionId)
    const moved = this.tools.external.transferSession(fromSessionId, toSessionId)
    if (moved) {
      this.origins.transfer(fromSessionId, toSessionId)
    }
    return moved
  }

  /** Ends archived or removed sessions cleanly without closing user-shared tabs. */
  endSessions(sessionIds: readonly string[]): void {
    if (this.closed || sessionIds.length === 0) return
    this.tools.external.endSessions(sessionIds)
    for (const id of sessionIds) {
      this.tools.builtin?.close(id)
      this.origins.close(id)
    }
  }

  /** Projects a raw ExternalBrowserSessionState into the wire-safe GPUI snapshot shape. */
  snapshotForState(
    state: ExternalBrowserSessionState,
    rowId?: number,
  ): SanitizedSessionBrowserSnapshot {
    const base = this.projectSnapshot(state)
    return rowId === undefined ? base : { ...base, rowId }
  }

  setNativeHostRegistrations(hostPath: string | null, browsers: readonly string[]): void {
    this.tools.external.setNativeHostRegistrations(hostPath, browsers)
  }

  disconnectDirect(): void {
    this.tools.external.disconnectDirect()
  }

  settingsChanged(): void {
    if (this.closed) return
    this.tools.settingsChanged()
  }

  probeOnResume(): void {
    if (this.closed) return
    this.tools.external.probeExtensionsOnResume()
  }

  handleCall(
    message: Extract<HostToMain, { type: 'host:browser-call' }>,
  ): Promise<BrowserCallAnswer> {
    if (this.closed) {
      return Promise.resolve({
        error: {
          code: 'unavailable',
          message: 'External desktop browser host is shutting down.',
        },
      })
    }
    return this.tools.call(
      message.callId,
      message.sessionId,
      message.tool,
      message.args,
      message.projectPath,
      {
        allowTab: message.allowTab,
        allowTarget: message.allowTarget,
        allowUpload: message.allowUpload,
        isolated: message.isolated,
        strictOrigins: message.strictOrigins,
      },
    )
  }

  handleOriginDecide(message: Extract<HostToMain, { type: 'host:browser-origin-decide' }>): void {
    if (this.closed) return
    if (!Number.isSafeInteger(message.requestId) || !isOriginDecision(message.decision)) return
    this.tools.decideOrigin(message.sessionId, message.requestId, message.decision)
  }

  handleTurnEnded(sessionId: string): void {
    if (this.closed) return
    this.tools.turnEnded(sessionId)
  }

  handleAskAnswer(sessionId: string, outcome: ControlOutcome): void {
    if (this.closed || !isControlOutcome(outcome)) return
    this.tools.answerAsk(sessionId, outcome)
  }

  /**
   * Session-level UI boundary for GPUI (Share Tab picker, Revoke, Focus, Close, Engine/Profile
   * switch, Take Over, Hand Back, Answer Ask, and Focused Session sync).
   */
  async handleSessionCommand(data: Record<string, unknown>): Promise<unknown> {
    if (this.closed) throw new PreviewError('operation_restricted')
    if (data.action !== 'sessionBrowser' || typeof data.command !== 'string') {
      throw new PreviewError('invalid_request')
    }
    const command = data.command

    if (command === 'focusSession') {
      const rawSessionId = data.sessionId
      if (rawSessionId === null) {
        this.tools.setFocusedSession(null)
        return { action: 'sessionBrowser', command: 'focusSession', ok: true }
      }
      if (!validId(rawSessionId, MAX_SESSION_ID_LENGTH)) {
        throw new PreviewError('invalid_request')
      }
      const active: ExternalActiveSession = {
        sessionId: rawSessionId,
        title: typeof data.title === 'string' ? sanitizeDisplay(data.title) || null : null,
        agentName:
          typeof data.agentName === 'string' ? sanitizeDisplay(data.agentName, 80) || null : null,
        readOnly: data.readOnly === true,
      }
      this.tools.setFocusedSession(active)
      return { action: 'sessionBrowser', command: 'focusSession', ok: true }
    }

    if (!validId(data.sessionId, MAX_SESSION_ID_LENGTH)) {
      throw new PreviewError('invalid_request')
    }
    const sessionId = data.sessionId

    switch (command) {
      case 'state':
        return this.projectSnapshot(this.tools.sessionState(sessionId))
      case 'listTabs': {
        const tabs = await this.tools.listUserChromeTabs(sessionId)
        return {
          action: 'sessionBrowser',
          command: 'listTabs',
          sessionId,
          tabs: tabs.map((tab) => this.sanitizeTabChoice(tab)),
        }
      }
      case 'shareTab': {
        if (!validId(data.targetId, MAX_TARGET_ID_LENGTH)) {
          throw new PreviewError('invalid_request')
        }
        const makeActive = data.makeActive !== false
        const state = await this.tools.shareTab(sessionId, data.targetId, { makeActive })
        return this.projectSnapshot(state)
      }
      case 'revokeTab': {
        if (!validId(data.targetId, MAX_TARGET_ID_LENGTH)) {
          throw new PreviewError('invalid_request')
        }
        const state = await this.tools.revokeTab(sessionId, data.targetId)
        return this.projectSnapshot(state)
      }
      case 'focusTab': {
        if (!validId(data.targetId, MAX_TARGET_ID_LENGTH)) {
          throw new PreviewError('invalid_request')
        }
        const current = this.tools.sessionState(sessionId)
        if (!current.tabs.some((tab) => tab.id === data.targetId)) {
          throw new PreviewError('operation_restricted')
        }
        await this.tools.focusTab(data.targetId)
        return this.projectSnapshot(this.tools.sessionState(sessionId))
      }
      case 'closeTab': {
        if (!validId(data.targetId, MAX_TARGET_ID_LENGTH)) {
          throw new PreviewError('invalid_request')
        }
        const state = await this.tools.closeSessionTab(sessionId, data.targetId)
        return this.projectSnapshot(state)
      }
      case 'setEngine': {
        if (!isSessionEngine(data.engine)) {
          throw new PreviewError('invalid_request')
        }
        const state =
          data.engine === 'extension' && validId(data.instanceId, MAX_TARGET_ID_LENGTH)
            ? this.tools.setSessionExtensionInstance(sessionId, data.instanceId)
            : this.tools.setSessionEngine(sessionId, data.engine)
        return this.projectSnapshot(state)
      }
      case 'takeOver': {
        const tabId = validId(data.tabId, MAX_TARGET_ID_LENGTH) ? data.tabId : undefined
        const changed = this.tools.takeOver(sessionId, tabId)
        return { ...this.projectSnapshot(this.tools.sessionState(sessionId)), changed }
      }
      case 'handBack': {
        const tabId = validId(data.tabId, MAX_TARGET_ID_LENGTH) ? data.tabId : undefined
        const changed = this.tools.handBack(sessionId, tabId)
        return { ...this.projectSnapshot(this.tools.sessionState(sessionId)), changed }
      }
      case 'answerAsk': {
        if (!isControlOutcome(data.outcome)) {
          throw new PreviewError('invalid_request')
        }
        const tabId = validId(data.tabId, MAX_TARGET_ID_LENGTH) ? data.tabId : undefined
        const changed = this.tools.answerAsk(sessionId, data.outcome, tabId)
        return { ...this.projectSnapshot(this.tools.sessionState(sessionId)), changed }
      }
      default:
        throw new PreviewError('invalid_request')
    }
  }

  async close(): Promise<void> {
    if (this.closed) return
    this.closed = true
    unregisterExternalBrowserHost(this.opts.profile, this)
    this.agentHost = null
    this.connectionListeners.clear()
    this.sessionListeners.clear()
    this.noticeListeners.clear()
    await this.tools.shutdown()
  }

  private sanitizedProfiles(): SanitizedExtensionProfile[] {
    return this.tools.external.listExtensionInstances().map((inst) => ({
      instanceId: inst.instanceId,
      browser: sanitizeDisplay(inst.browserName, 80) || 'Chromium',
      name: sanitizeDisplay(inst.profileName, 80) || 'Default',
      extension: sanitizeDisplay(inst.extensionVersion, 40),
      preferred: inst.isDefault,
      activeTabs: inst.activeTabs,
    }))
  }

  private notifyConnectionListeners(event: ExternalBrowserConnectionEvent): void {
    if (this.closed) return
    for (const listener of [...this.connectionListeners]) {
      try {
        listener(event)
      } catch {
        // Isolate subscriber errors.
      }
    }
  }

  private sanitizeTabChoice(tab: ExternalChromeTabChoice): ExternalChromeTabChoice {
    return {
      targetId: tab.targetId,
      title: sanitizeDisplay(tab.title) || 'Tab',
      url: tab.url,
      alreadyShared: tab.alreadyShared,
      ownedByKettu: tab.ownedByKettu,
      ...(tab.inKettuGroup !== undefined ? { inKettuGroup: tab.inKettuGroup } : {}),
    }
  }

  private projectSnapshot(state: ExternalBrowserSessionState): SanitizedSessionBrowserSnapshot {
    return {
      action: 'sessionBrowser',
      sessionId: state.sessionId,
      engine: state.engine,
      connected: state.connected,
      browserName: state.browserName ? sanitizeDisplay(state.browserName, 80) || null : null,
      browserVersion: state.browserVersion
        ? sanitizeDisplay(state.browserVersion, 40) || null
        : null,
      profileName: state.profileName ? sanitizeDisplay(state.profileName, 80) || null : null,
      instanceId: state.instanceId,
      control: state.control,
      agentTab: state.agentTab,
      tabs: state.tabs.map((tab) => ({
        ...tab,
        title: sanitizeDisplay(tab.title) || 'Tab',
      })),
      privateTabCount: state.privateTabCount,
      error: state.error,
      profiles: this.sanitizedProfiles(),
    }
  }
}

export interface SessionBrowserServiceContext {
  rowForSession?(sessionId: string): number | undefined
  rowKey(rowId: number): string | undefined
  emit(id: number, data: unknown): void
}

/**
 * Row-scoped GPUI workbench bridge over `ExternalBrowserHost`. Keeps raw host session IDs off
 * the wire by mapping GPUI row indices on the host side and pushing live state, extension
 * connection changes, and popup share notices back to GPUI.
 */
export class LiveSessionBrowserService {
  private readonly sessionByRow = new Map<number, string>()
  private readonly rowBySession = new Map<string, number>()
  private readonly unsubState: () => void
  private readonly unsubConnections: () => void
  private readonly unsubNotice: () => void
  private closed = false

  constructor(
    private readonly host: ExternalBrowserHost,
    private readonly ctx: SessionBrowserServiceContext,
  ) {
    if (ctx.rowForSession) {
      host.tools.attachBuiltin({
        rowForSession: (key, allowDraft) => {
          if (allowDraft && key.startsWith('draft:')) return this.rowBySession.get(key)
          return ctx.rowForSession?.(key)
        },
        emit: ctx.emit,
      })
    }
    this.unsubState = host.subscribeSessionState((state) => {
      if (this.closed) return
      const rowId = this.rowBySession.get(state.sessionId)
      if (rowId === undefined) return
      const snap = this.host.snapshotForState(state, rowId)
      this.ctx.emit(rowId, {
        event: 'sessionBrowser',
        rowId,
        snapshot: { ...snap, sessionId: `row:${rowId}` },
      })
    })
    this.unsubConnections = host.subscribeConnectionEvents(() => {
      if (this.closed) return
      void this.pushOverview()
    })
    this.unsubNotice = host.subscribeExternalNotice((notice) => {
      if (this.closed) return
      const rowId = notice.sessionId ? this.rowBySession.get(notice.sessionId) : undefined
      this.ctx.emit(rowId ?? 0, {
        event: 'sessionBrowserNotice',
        notice: {
          kind: notice.kind,
          rowId: rowId ?? null,
          tabTitle: sanitizeDisplay(notice.tabTitle) || 'Tab',
          ...(notice.reason ? { reason: notice.reason } : {}),
        },
      })
    })
  }

  receiveBuiltin(rowId: number, data: Record<string, unknown>): void {
    if (!this.closed) this.host.tools.builtin?.receive(rowId, data)
  }

  canSleep(): boolean {
    return this.host.tools.external.canSleep() && (this.host.tools.builtin?.canSleep() ?? true)
  }

  sleepFocus(): BrowserFocus | undefined {
    const active = this.host.tools.external.activeSession()
    if (!active) return
    const { sessionId: session, title, agentName, readOnly } = active
    const rowId = this.rowBySession.get(session)
    if (rowId === undefined || this.ctx.rowKey(rowId) !== session) return
    return { rowId, session, title, agentName, readOnly }
  }

  async restoreFocus(focus: BrowserFocus): Promise<void> {
    const { rowId, session, title, agentName, readOnly } = focus
    if (this.ctx.rowKey(rowId) !== session) return
    await this.handle(rowId, {
      action: 'sessionBrowser',
      command: 'focusSession',
      title,
      agentName,
      readOnly,
    })
  }

  private resolveSessionId(rowId: number): string {
    const persisted = this.ctx.rowKey(rowId)
    const draftId = `draft:${rowId}`
    const previous = this.sessionByRow.get(rowId)
    if (persisted) {
      if (previous === draftId) {
        this.host.transferSession(draftId, persisted)
        this.rowBySession.delete(draftId)
      } else if (previous && previous !== persisted) {
        this.rowBySession.delete(previous)
      }
      this.sessionByRow.set(rowId, persisted)
      this.rowBySession.set(persisted, rowId)
      return persisted
    }
    if (previous && previous !== draftId) {
      this.rowBySession.delete(previous)
    }
    this.sessionByRow.set(rowId, draftId)
    this.rowBySession.set(draftId, rowId)
    return draftId
  }

  private pushOverview(): Promise<void> {
    return this.host
      .connectionOverview()
      .then((overview) => {
        if (this.closed) return
        this.ctx.emit(0, { event: 'sessionBrowserOverview', overview })
      })
      .catch(() => {})
  }

  async handle(rowId: number, data: unknown): Promise<unknown> {
    if (this.closed) throw new PreviewError('operation_restricted')
    if (!data || typeof data !== 'object' || Array.isArray(data)) {
      throw new PreviewError('invalid_request')
    }
    const rec = data as Record<string, unknown>
    if (rec.action !== 'sessionBrowser' || typeof rec.command !== 'string') {
      throw new PreviewError('invalid_request')
    }

    if (rec.command === 'builtin') {
      const persisted = this.ctx.rowKey(rowId)
      const browser = this.host.tools.builtin
      if (!browser || !Number.isSafeInteger(rowId) || rowId < 0)
        throw new PreviewError('operation_restricted')
      if (persisted) {
        if (this.ctx.rowForSession?.(persisted) !== rowId)
          throw new PreviewError('operation_restricted')
      } else if (
        rec.draft !== true ||
        typeof rec.op !== 'string' ||
        !['new', 'navigate', 'back', 'forward', 'reload', 'close'].includes(rec.op)
      ) {
        throw new PreviewError('operation_restricted')
      }
      const session = this.resolveSessionId(rowId)
      if (rec.op === 'share') this.host.tools.setSessionEngine(session, 'builtin')
      await browser.user(session, rec)
      return { ok: true }
    }

    if (rec.command === 'overview') {
      return this.host.connectionOverview()
    }

    if (rec.command === 'focusSession') {
      if (rec.focused === false) {
        return this.host.handleSessionCommand({
          action: 'sessionBrowser',
          command: 'focusSession',
          sessionId: null,
        })
      }
      const persisted = this.ctx.rowKey(rowId)
      const draftId = `draft:${rowId}`
      // Match upstream stores/browser.ts: an unbound draft does not grab popup focus unless
      // it already has an explicit external browser binding, so popup shares stage into
      // pendingSharedTabs and auto-claim on the first message.
      const draftBound = !persisted && this.host.tools.external.boundSessionIds().includes(draftId)
      if (!persisted && !draftBound) {
        return this.host.handleSessionCommand({
          action: 'sessionBrowser',
          command: 'focusSession',
          sessionId: null,
        })
      }
      const sessionId = this.resolveSessionId(rowId)
      return this.host.handleSessionCommand({
        action: 'sessionBrowser',
        command: 'focusSession',
        sessionId,
        title: typeof rec.title === 'string' ? rec.title : null,
        agentName: typeof rec.agentName === 'string' ? rec.agentName : null,
        readOnly: rec.readOnly === true,
      })
    }

    const sessionId = this.resolveSessionId(rowId)
    const reply = await this.host.handleSessionCommand({
      ...rec,
      sessionId,
    })
    if (reply && typeof reply === 'object' && !Array.isArray(reply)) {
      const out = reply as Record<string, unknown>
      if (out.action === 'sessionBrowser') {
        return {
          ...out,
          rowId,
          sessionId: `row:${rowId}`,
        }
      }
    }
    return reply
  }

  receive(event: HostEvent): void {
    if (this.closed) return
    if (event.type === 'session.summary') {
      if (event.summary.archivedAt != null) {
        const archivedId = event.summary.id
        const rowId = this.rowBySession.get(archivedId)
        if (rowId !== undefined) {
          this.rowBySession.delete(archivedId)
          if (this.sessionByRow.get(rowId) === archivedId) this.sessionByRow.delete(rowId)
        }
        this.host.endSessions([archivedId])
        return
      }
      // Transfer any draft browser binding if a row just received its persisted session ID.
      for (const [rowId, tracked] of [...this.sessionByRow.entries()]) {
        if (!tracked.startsWith('draft:')) continue
        const persisted = this.ctx.rowKey(rowId)
        if (persisted) {
          this.host.transferSession(tracked, persisted)
          this.rowBySession.delete(tracked)
          this.sessionByRow.set(rowId, persisted)
          this.rowBySession.set(persisted, rowId)
        }
      }
      return
    }
    if (event.type === 'session.removed') {
      const removedId = event.sessionId
      const rowId = this.rowBySession.get(removedId)
      if (rowId !== undefined) {
        this.rowBySession.delete(removedId)
        if (this.sessionByRow.get(rowId) === removedId) this.sessionByRow.delete(rowId)
      }
      this.host.endSessions([removedId])
    }
  }

  close(): void {
    if (this.closed) return
    this.closed = true
    this.host.tools.builtin?.shutdown()
    this.unsubState()
    this.unsubConnections()
    this.unsubNotice()
    this.sessionByRow.clear()
    this.rowBySession.clear()
  }
}

export type { ExtensionConnection }
