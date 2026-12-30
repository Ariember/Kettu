// Session browser routing for GPUI. Only the local desktop attaches a WebView2 bridge.

import { randomUUID } from 'node:crypto'
import {
  BROWSER_TOOL_NAMES,
  sameSessionBrowserTabs,
  type BrowserCallAnswer,
  type BrowserCallResult,
  type BrowserOriginDecision,
  type BrowserToolError,
  type BrowserToolName,
  type ExternalActiveSession,
  type ExternalBrowserNotice,
  type ExternalBrowserSessionState,
  type ExternalChromeTabChoice,
  type SessionBrowserEngine,
  type SessionBrowserTab,
} from '@shared/browser'
import {
  CONTROL_WAIT_MS,
  ControlWait,
  IDLE_CONTROL,
  SURFACE_ACCESS_WAIT_MS,
  SurfaceControls,
  type ControlOutcome,
  type SurfaceControl,
} from '@shared/control'
import type { SettingsFile } from '@shared/settings'
import type { AutoConnectEnv, DiscoveredActivePort } from './autoconnect-port'
import { BuiltinBrowser, type BrowserBridge } from './builtin'
import { BrowserCdp, ToolFailure, waitFailure } from './cdp'
import type { ExtensionConnection, ExtensionServer } from './extension-server'
import { ExternalBrowserManager } from './external'
import type { ExternalCdpClient } from './external-cdp'
import type { NativeHostRegistrationResult } from './native-messaging'
import { originOf, type BrowserOrigins } from './origins'
import { validateLocalUploadFiles, type ValidateUploadFilesOptions } from './upload'

const UPLOAD_APPROVAL_TTL_MS = SURFACE_ACCESS_WAIT_MS + 60_000
const MAX_PENDING_UPLOADS = 128

const BUILTIN_BROWSER_UNAVAILABLE =
  'The built-in browser is unavailable in this session. Call browser_targets and browser_select_target to use a connected Chrome/Edge extension profile or Chrome remote debugging, or share a tab from your browser.'

interface PendingUploadApproval {
  id: string
  sessionId: string
  url: string
  site: string
  origin: string
  paths: string[]
  createdAt: number
}

export interface ExternalBrowserToolsDeps {
  env: AutoConnectEnv
  origins: BrowserOrigins
  appVersion?: string
  helperBinaryPath?: string
  settings(): SettingsFile
  controlChanged?(sessionId: string, state: SurfaceControl): void
  handedBack?(sessionId: string, durationMs: number): void
  askAnswered?(sessionId: string, outcome: ControlOutcome): void
  waiting?(callId: number, waiting: boolean): void
  onSessionState?(state: ExternalBrowserSessionState): void
  onSessionTabsChanged?(sessionId: string, tabs: SessionBrowserTab[]): void
  onBoundSessionsChanged?(sessionIds: string[]): void
  onExternalNotice?(notice: ExternalBrowserNotice): void
  onExtensionConnectionsChanged?(reason: 'connect' | 'disconnect'): void
  onExtensionProfileRenamed?(conn: ExtensionConnection): void
  onOpenExtensionUpdate?(conn: ExtensionConnection): void
  extensionUpdateFor?(conn: Pick<ExtensionConnection, 'extensionId' | 'extensionVersion'>): {
    latestVersion: string
    releaseUrl: string
  } | null
  agentLabel?(sessionId: string): string
  sessionLabel?(sessionId: string): string
  focusKettu?(): void
  log(level: 'info' | 'warn' | 'error', message: string): void
  validateUploadFiles?: (
    rawPaths: unknown,
    options?: ValidateUploadFilesOptions,
  ) => ReturnType<typeof validateLocalUploadFiles>
  createClient?(options: ConstructorParameters<typeof ExternalCdpClient>[0]): ExternalCdpClient
  discoverPort?: () => Promise<DiscoveredActivePort | null>
  registerHost?: () => Promise<NativeHostRegistrationResult>
  extensionServerOptions?: Partial<ConstructorParameters<typeof ExtensionServer>[0]>
  directOverlayHeartbeatMs?: number
  extensionOverlayRetryMs?: number
  tabSwitchDetachReconcileMs?: number
  extensionTabsListTimeoutMs?: number
  extensionTimeoutProbeMs?: number
  extensionPingTimeoutMs?: number
  extensionReconnectWaitMs?: number
}

export interface ExternalBrowserCallOptions {
  allowTab?: string
  allowTarget?: string
  allowUpload?: string
  isolated?: boolean
  strictOrigins?: boolean
  waiting?: (waiting: boolean) => void
}

function isBrowserToolName(value: string): value is BrowserToolName {
  return (BROWSER_TOOL_NAMES as readonly string[]).includes(value)
}

function toolError(code: BrowserToolError['code'], message: string): BrowserCallAnswer {
  return { error: { code, message } }
}

function normalizeTabUrl(url: string): string | null {
  const parsed = URL.parse(url)
  if (!parsed || (parsed.protocol !== 'http:' && parsed.protocol !== 'https:')) return null
  return url
}

function projectSessionTabs(state: ExternalBrowserSessionState): SessionBrowserTab[] {
  return state.tabs.map((tab) => ({
    id: tab.id.slice(0, 64),
    url: normalizeTabUrl(tab.url),
    title: tab.title.length > 0 ? tab.title.slice(0, 512) : null,
    active: tab.id === state.agentTab,
    by: tab.owner,
    allowed: tab.owner === 'agent' || tab.shared,
  }))
}

export class ExternalBrowserTools {
  readonly controls: SurfaceControls
  readonly cdp: BrowserCdp
  readonly external: ExternalBrowserManager
  builtin?: BuiltinBrowser
  // A replaced bridge may still have replies in flight for the same host row.
  private builtinGeneration = 0

  attachBuiltin(bridge: BrowserBridge): void {
    this.builtin?.shutdown()
    this.builtin = new BuiltinBrowser(
      bridge,
      this.controls,
      this.deps.origins,
      (session) => this.external.engineOf(session) === 'builtin',
      this.deps.log,
      () => ++this.builtinGeneration,
    )
  }

  private readonly closingByAgent = new Set<string>()
  private readonly closeGeneration = new Map<string, number>()
  private readonly pendingUploads = new Map<string, PendingUploadApproval>()
  private readonly originWaits = new Map<string, Map<number, (waiting: boolean) => void>>()
  private readonly lastReportedTabs = new Map<string, SessionBrowserTab[]>()
  private lastBoundKey = ''

  constructor(private readonly deps: ExternalBrowserToolsDeps) {
    this.controls = new SurfaceControls({
      changed: (sessionId, state) => {
        this.builtin?.controlChanged(sessionId, state)
        deps.controlChanged?.(sessionId, state)
        this.external.controlChanged(sessionId, state)
      },
      handedBack: (sessionId, ms) => deps.handedBack?.(sessionId, ms),
      askAnswered: (sessionId, outcome) => deps.askAnswered?.(sessionId, outcome),
    })

    this.cdp = new BrowserCdp({
      tab: (sessionId) => this.external.agentTab(sessionId),
      tabContents: (tabId) => this.external.tabTarget(tabId),
      load: (sessionId, url) => this.external.load(sessionId, url),
      back: (sessionId) => this.external.back(sessionId),
      reload: (sessionId) => this.external.reload(sessionId),
      tabs: (sessionId, args) => this.externalTabs(sessionId, args),
      resize: (tabId, size) => this.external.resize(tabId, size),
      controls: this.controls,
      pointScale: () => Promise.resolve(1),
      unpinch: () => null,
      steady: (_tabId, capture) => capture(),
      prepareTab: async (sessionId) => {
        const generation = this.closeGeneration.get(sessionId) ?? 0
        await this.external.readyAgentTab(sessionId)
        if ((this.closeGeneration.get(sessionId) ?? 0) !== generation) {
          throw waitFailure(new ControlWait('gone'))
        }
      },
      verifyOrigin: (sessionId, _tool, _phase, approvedOrigin) =>
        this.external.verifyActiveTabOrigin(sessionId, approvedOrigin),
      setInjecting: (tabId, active) => this.external.setInputInjecting(tabId, active),
      log: (level, message) => deps.log(level, message),
    })

    this.external = new ExternalBrowserManager({
      env: deps.env,
      appVersion: deps.appVersion,
      helperBinaryPath: deps.helperBinaryPath,
      settings: deps.settings,
      control: (sessionId) => this.controls.state(sessionId),
      isInjecting: (tabId) => this.cdp.isInjecting(tabId),
      gateControl: (sessionId) => this.cdp.waitForControl(sessionId),
      needsOriginApproval: (sessionId, url) => this.deps.origins.needsAsking(sessionId, url),
      checkOrigin: async (sessionId, url) => {
        if (!this.deps.origins.needsAsking(sessionId, url)) return 'allow'
        const origin = originOf(url)
        if (origin === null) return 'deny'
        this.notifyOriginWait(sessionId, true)
        try {
          const answer = await this.deps.origins.ask(
            sessionId,
            origin,
            this.external.agentTab(sessionId) ?? undefined,
          )
          if (answer === 'session' || answer === 'project') return 'allow'
          return answer === 'timeout' ? 'timeout' : 'deny'
        } finally {
          this.notifyOriginWait(sessionId, false)
        }
      },
      watchTarget: (tabId, target) => this.cdp.watch(tabId, target),
      reattachedTarget: (tabId, target) => this.cdp.reattached(tabId, target),
      forgetTarget: (tabId) => this.cdp.forget(tabId),
      dialogOpened: (tabId, type, accepted) => this.cdp.dialogOpened(tabId, type, accepted),
      userTakeOver: (sessionId, tabId) => this.takeOver(sessionId, tabId),
      revertUserTakeOver: (sessionId, tabId) => this.revertTakeOver(sessionId, tabId),
      userHandBack: (sessionId, tabId) => this.handBack(sessionId, tabId),
      userAnswerAsk: (sessionId, outcome, tabId) => this.answerAsk(sessionId, outcome, tabId),
      agentTabClosed: (sessionId) => this.agentTabClosed(sessionId),
      onSessionState: (state) => this.handleSessionState(state),
      onExternalNotice: deps.onExternalNotice,
      agentLabel: deps.agentLabel,
      sessionLabel: deps.sessionLabel,
      focusKettu: deps.focusKettu,
      extensionUpdateFor: deps.extensionUpdateFor,
      onExtensionConnectionsChanged: deps.onExtensionConnectionsChanged,
      onExtensionProfileRenamed: deps.onExtensionProfileRenamed,
      onOpenExtensionUpdate: deps.onOpenExtensionUpdate,
      log: deps.log,
      createClient: deps.createClient,
      discoverPort: deps.discoverPort,
      registerHost: deps.registerHost,
      extensionServerOptions: deps.extensionServerOptions,
      directOverlayHeartbeatMs: deps.directOverlayHeartbeatMs,
      extensionOverlayRetryMs: deps.extensionOverlayRetryMs,
      tabSwitchDetachReconcileMs: deps.tabSwitchDetachReconcileMs,
      extensionTabsListTimeoutMs: deps.extensionTabsListTimeoutMs,
      extensionTimeoutProbeMs: deps.extensionTimeoutProbeMs,
      extensionPingTimeoutMs: deps.extensionPingTimeoutMs,
      extensionReconnectWaitMs: deps.extensionReconnectWaitMs,
    })
  }

  control(sessionId: string): SurfaceControl {
    return this.controls.state(sessionId)
  }

  controlForTab(sessionId: string, tabId: string): SurfaceControl {
    return this.external.agentTab(sessionId) === tabId
      ? this.controls.state(sessionId)
      : IDLE_CONTROL
  }

  takeOver(sessionId: string, tabId?: string | null): boolean {
    if (tabId !== undefined && tabId !== null && this.external.agentTab(sessionId) !== tabId) {
      return false
    }
    const changed = this.controls.takeOver(sessionId)
    if (!changed) this.external.resyncOverlay(sessionId)
    return changed
  }

  revertTakeOver(sessionId: string, tabId?: string | null): boolean {
    if (tabId !== undefined && tabId !== null && this.external.agentTab(sessionId) !== tabId) {
      return false
    }
    return this.controls.revertTakeOver(sessionId)
  }

  handBack(sessionId: string, tabId?: string | null): boolean {
    if (tabId !== undefined && tabId !== null && this.external.agentTab(sessionId) !== tabId) {
      return false
    }
    const changed = this.controls.handBack(sessionId)
    if (!changed) this.external.resyncOverlay(sessionId)
    return changed
  }

  answerAsk(sessionId: string, outcome: ControlOutcome, tabId?: string | null): boolean {
    if (tabId !== undefined && tabId !== null && this.external.agentTab(sessionId) !== tabId) {
      return false
    }
    const changed = this.controls.answer(sessionId, outcome)
    if (!changed) this.external.resyncOverlay(sessionId)
    return changed
  }

  decideOrigin(sessionId: string, requestId: number, decision: BrowserOriginDecision): void {
    this.deps.origins.answer(sessionId, requestId, decision)
  }

  turnEnded(sessionId: string): void {
    this.builtin?.turnEnded(sessionId)
    this.controls.turnEnded(sessionId)
  }

  endTurns(sessionIds: readonly string[] = this.controls.keys()): void {
    for (const sessionId of sessionIds) this.turnEnded(sessionId)
  }

  agentTabClosed(sessionId: string): void {
    this.bumpClosed(sessionId)
    this.controls.forget(sessionId)
    if (!this.closingByAgent.has(sessionId)) this.cdp.pageClosed(sessionId)
  }

  forget(sessionId: string): void {
    this.builtin?.close(sessionId)
    this.bumpClosed(sessionId)
    this.controls.forget(sessionId)
    if (!this.closingByAgent.has(sessionId)) this.cdp.pageClosed(sessionId)
    this.deps.origins.close(sessionId)
    this.external.forget(sessionId)
    this.originWaits.delete(sessionId)
    for (const [id, pending] of this.pendingUploads) {
      if (pending.sessionId === sessionId) this.pendingUploads.delete(id)
    }
    if (this.lastReportedTabs.delete(sessionId)) {
      this.deps.onSessionTabsChanged?.(sessionId, [])
    }
    this.emitBoundSessionsIfChanged()
  }

  setFocusedSession(active: ExternalActiveSession | null): void {
    this.external.setActiveSession(active)
  }

  sessionState(sessionId: string): ExternalBrowserSessionState {
    return this.external.sessionState(sessionId)
  }

  listUserChromeTabs(sessionId: string): Promise<ExternalChromeTabChoice[]> {
    return this.external.listUserChromeTabs(sessionId)
  }

  async shareTab(
    sessionId: string,
    targetId: string,
    options?: { makeActive?: boolean },
  ): Promise<ExternalBrowserSessionState> {
    const state = await this.external.shareTab(sessionId, targetId, options)
    this.emitBoundSessionsIfChanged()
    return state
  }

  async revokeTab(sessionId: string, targetId: string): Promise<ExternalBrowserSessionState> {
    const state = await this.external.revokeTab(sessionId, targetId)
    this.emitBoundSessionsIfChanged()
    return state
  }

  focusTab(targetId: string): Promise<void> {
    return this.external.focusTab(targetId)
  }

  async closeSessionTab(sessionId: string, targetId: string): Promise<ExternalBrowserSessionState> {
    const state = await this.external.closeSessionTab(sessionId, targetId)
    this.emitBoundSessionsIfChanged()
    return state
  }

  setSessionEngine(sessionId: string, engine: SessionBrowserEngine): ExternalBrowserSessionState {
    const state = this.external.setSessionEngine(sessionId, engine)
    this.emitBoundSessionsIfChanged()
    return state
  }

  setSessionExtensionInstance(sessionId: string, instanceId: string): ExternalBrowserSessionState {
    const state = this.external.setSessionExtensionInstance(sessionId, instanceId)
    this.emitBoundSessionsIfChanged()
    return state
  }

  settingsChanged(): void {
    this.external.settingsChanged()
  }

  async shutdown(): Promise<void> {
    this.builtin?.shutdown()
    this.endTurns()
    for (const sessionId of [...this.lastReportedTabs.keys()]) {
      this.deps.origins.close(sessionId)
    }
    this.lastReportedTabs.clear()
    this.pendingUploads.clear()
    this.originWaits.clear()
    await this.external.shutdown()
    await this.deps.origins.flush().catch(() => {})
  }

  async call(
    callId: number,
    sessionId: string,
    tool: string,
    args: Record<string, unknown>,
    projectPath = '',
    options: ExternalBrowserCallOptions = {},
  ): Promise<BrowserCallAnswer> {
    const startedAt = Date.now()
    if (!isBrowserToolName(tool)) {
      return toolError('invalid', `Unknown browser tool ${tool}.`)
    }
    const isolated = options.isolated === true
    const builtinOnline = !isolated && this.builtin?.available(sessionId) === true

    if (tool === 'browser_targets') {
      return {
        result: await this.external.inspectTargets(sessionId, {
          isolated,
          builtinOnline,
        }),
      }
    }

    if (tool === 'browser_select_target') {
      const target = typeof args.target === 'string' ? args.target : ''
      if (target.trim() === '') return toolError('invalid', 'target must not be empty.')
      if (!builtinOnline && target.trim().toLowerCase() === 'builtin') {
        return toolError('unavailable', BUILTIN_BROWSER_UNAVAILABLE)
      }
      const answer = await this.external.selectTarget(sessionId, target, {
        isolated,
        builtinOnline,
        allowTarget: options.allowTarget,
      })
      if ('result' in answer) this.emitBoundSessionsIfChanged()
      return answer
    }

    if (isolated) {
      return toolError('not_allowed', 'Isolated Bot sessions cannot control your desktop browsers.')
    }

    // Auto-claim tabs staged from the browser extension popup before the session ran its first call.
    if (this.external.hasPendingSharedTabs()) {
      await this.external.claimPendingSharedTabs(sessionId)
    }

    const engine = this.external.engineOf(sessionId)
    if (engine === 'builtin') {
      if (!builtinOnline || !this.builtin)
        return toolError('unavailable', BUILTIN_BROWSER_UNAVAILABLE)
      try {
        await this.deps.origins.reloadStoreIfChanged()
        this.deps.origins.setProject(sessionId, projectPath)
        this.deps.origins.setStrictOrigins(
          sessionId,
          options.strictOrigins ?? this.deps.settings().general.strictPermissions,
        )
        const waiting = options.waiting ?? ((on: boolean) => this.deps.waiting?.(callId, on))
        return { result: await this.builtin.call(sessionId, tool, args, waiting) }
      } catch (error) {
        if (error instanceof ToolFailure) return toolError(error.code, error.message)
        this.deps.log('warn', 'Built-in browser request failed')
        return toolError('unavailable', 'The built-in browser request failed.')
      }
    }

    if (tool === 'browser_upload_file' && engine === 'extension') {
      return toolError(
        'unavailable',
        'browser_upload_file is not supported in Desktop extension mode because the extension debugger bridge cannot inject local files directly. Use browser_ask_user to ask the user to choose the file manually, or switch to Chrome direct (autoconnect) with browser_select_target.',
      )
    }

    if (options.allowTab) {
      this.external.allowTab(sessionId, options.allowTab, true)
    }
    const theirs = this.external.userTabFor(sessionId, tool, args)
    if (theirs) {
      return {
        error: {
          code: 'needs_allow',
          message: `The user opened the tab "${theirs.title}", so they must allow you to use it.`,
          tab: theirs,
        },
      }
    }

    await this.deps.origins.reloadStoreIfChanged().catch(() => {})
    this.deps.origins.setProject(sessionId, projectPath)
    if (options.strictOrigins !== undefined) {
      this.deps.origins.setStrictOrigins(sessionId, options.strictOrigins)
    }

    const report = options.waiting ?? ((on: boolean) => this.deps.waiting?.(callId, on))
    let waits = 0
    const waitListeners = new Set<(waiting: boolean) => void>()
    const wait = (on: boolean): void => {
      waits = Math.max(0, waits + (on ? 1 : -1))
      if (waits === (on ? 1 : 0)) {
        report(on)
        for (const listener of waitListeners) listener(on)
      }
    }
    this.setOriginWait(sessionId, callId, wait)
    const generation = this.closeGeneration.get(sessionId) ?? 0
    try {
      if (tool === 'browser_ask_user') {
        await this.external.readyAgentTab(sessionId)
        if ((this.closeGeneration.get(sessionId) ?? 0) !== generation) {
          throw waitFailure(new ControlWait('gone'))
        }
      }
      const waitOpts = {
        deadline: startedAt + CONTROL_WAIT_MS,
        waiting: wait,
      }
      const callOpts = {
        isWaiting: () => waits > 0,
        onWaitChange: (listener: (waiting: boolean) => void) => {
          waitListeners.add(listener)
          return () => waitListeners.delete(listener)
        },
      }
      if (tool === 'browser_upload_file') {
        const validate = this.deps.validateUploadFiles ?? validateLocalUploadFiles
        const files = await validate(args.paths, { baseDir: projectPath })
        this.prunePendingUploads()
        if (!options.allowUpload) {
          const target = await this.cdp.inspectUpload(
            sessionId,
            args,
            files.length,
            waitOpts,
            callOpts,
          )
          const id = randomUUID()
          this.pendingUploads.set(id, {
            id,
            sessionId,
            url: target.url,
            site: target.site,
            origin: target.origin,
            paths: files.map((file) => file.path),
            createdAt: Date.now(),
          })
          return {
            error: {
              code: 'needs_allow',
              message: `Uploading ${files.length} local file${files.length === 1 ? '' : 's'} to ${target.site} requires explicit user approval.`,
              upload: {
                id,
                site: target.site,
                url: target.url,
                files,
              },
            },
          }
        }
        const pending = this.pendingUploads.get(options.allowUpload)
        this.pendingUploads.delete(options.allowUpload)
        const pathsMatch =
          pending !== undefined &&
          pending.sessionId === sessionId &&
          Date.now() - pending.createdAt <= UPLOAD_APPROVAL_TTL_MS &&
          pending.paths.length === files.length &&
          pending.paths.every((expected, index) => expected === files[index]!.path)
        if (!pending || !pathsMatch) {
          return toolError(
            'not_allowed',
            'Upload approval is missing, expired, already used, or does not match the local files. Call browser_upload_file again to request approval.',
          )
        }
        const result = await this.cdp.call(sessionId, tool, args, waitOpts, {
          ...callOpts,
          upload: { files, approvedOrigin: pending.origin },
        })
        return {
          result: {
            text: result.text,
            value: result.value,
          },
        }
      }

      const result = await this.cdp.call(sessionId, tool, args, waitOpts, callOpts)
      return {
        result: {
          text: result.text,
          value: result.value,
          ...(result.image ? { image: result.image } : {}),
          ...(result.imageMimeType ? { imageMimeType: result.imageMimeType } : {}),
        },
      }
    } catch (caught) {
      if (caught instanceof ToolFailure) return toolError(caught.code, caught.message)
      this.deps.log(
        'warn',
        `External browser call ${tool} failed: ${(caught as Error)?.message ?? String(caught)}`,
      )
      return toolError('invalid', (caught as Error)?.message ?? String(caught))
    } finally {
      this.setOriginWait(sessionId, callId, null)
    }
  }

  private async externalTabs(
    sessionId: string,
    args: Record<string, unknown>,
  ): Promise<BrowserCallResult> {
    if (args.action === 'close') {
      this.closingByAgent.add(sessionId)
      try {
        return await this.external.tabs(sessionId, args)
      } finally {
        this.closingByAgent.delete(sessionId)
      }
    }
    return this.external.tabs(sessionId, args)
  }

  private handleSessionState(state: ExternalBrowserSessionState): void {
    if (state.engine !== 'builtin') this.builtin?.close(state.sessionId)
    this.deps.onSessionState?.(state)
    const nextTabs = projectSessionTabs(state)
    const prevTabs = this.lastReportedTabs.get(state.sessionId)
    if (!prevTabs || !sameSessionBrowserTabs(prevTabs, nextTabs)) {
      if (nextTabs.length === 0) this.lastReportedTabs.delete(state.sessionId)
      else this.lastReportedTabs.set(state.sessionId, nextTabs)
      this.deps.onSessionTabsChanged?.(state.sessionId, nextTabs)
    }
    this.emitBoundSessionsIfChanged()
  }

  private emitBoundSessionsIfChanged(): void {
    const ids = this.external.boundSessionIds().sort()
    const key = ids.join('\0')
    if (key === this.lastBoundKey) return
    this.lastBoundKey = key
    this.deps.onBoundSessionsChanged?.(ids)
  }

  private bumpClosed(sessionId: string): void {
    if (!this.closingByAgent.has(sessionId)) {
      this.closeGeneration.set(sessionId, (this.closeGeneration.get(sessionId) ?? 0) + 1)
    }
  }

  private setOriginWait(
    sessionId: string,
    callId: number,
    wait: ((waiting: boolean) => void) | null,
  ): void {
    if (wait === null) {
      const map = this.originWaits.get(sessionId)
      if (!map) return
      map.delete(callId)
      if (map.size === 0) this.originWaits.delete(sessionId)
      return
    }
    let map = this.originWaits.get(sessionId)
    if (!map) {
      map = new Map()
      this.originWaits.set(sessionId, map)
    }
    map.set(callId, wait)
  }

  private notifyOriginWait(sessionId: string, waiting: boolean): void {
    const map = this.originWaits.get(sessionId)
    if (!map) return
    for (const listener of [...map.values()]) {
      listener(waiting)
    }
  }

  private prunePendingUploads(now = Date.now()): void {
    for (const [id, pending] of this.pendingUploads) {
      if (now - pending.createdAt > UPLOAD_APPROVAL_TTL_MS) {
        this.pendingUploads.delete(id)
      }
    }
    while (this.pendingUploads.size > MAX_PENDING_UPLOADS) {
      const oldest = this.pendingUploads.keys().next().value
      if (oldest === undefined) break
      this.pendingUploads.delete(oldest)
    }
  }
}
