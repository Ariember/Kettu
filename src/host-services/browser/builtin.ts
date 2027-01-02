// The user and agent select tabs independently. The native side owns COM and
// window layout. Only a session-bound, explicitly shared page is a CDP target.
import { normalizeBrowserAddress } from '@shared/browser-address'
import { MAX_SESSION_TABS, type BrowserCallResult, type BrowserToolName } from '@shared/browser'
import { CONTROL_WAIT_MS, SurfaceControls, type SurfaceControl } from '@shared/control'
import { BrowserCdp, ToolFailure, type LoadOutcome } from './cdp'
import { originOf, type BrowserOrigins } from './origins'
import type { CdpMessageListener, CdpTarget } from './transport'

export interface BrowserBridge {
  rowForSession(sessionId: string, allowDraft?: boolean): number | undefined
  emit(row: number, data: unknown): void
}

type Data = Record<string, unknown>
type Pending = { op: string; resolve(value: unknown): void; reject(error: ToolFailure): void }
const unavailable = () => new ToolFailure('unavailable', 'The built-in browser is unavailable.')
const restricted = () =>
  new ToolFailure('not_allowed', 'The page is private or its origin was not approved.')

function rendererFailure(code: unknown): ToolFailure {
  switch (code) {
    case 'navigation_failed':
      return new ToolFailure('navigation_failed', 'Page navigation failed or was blocked.')
    case 'not_allowed':
      return restricted()
    case 'stale_ref':
      return new ToolFailure('stale_ref', 'The document or element changed. Take a new snapshot.')
    case 'timeout':
      return new ToolFailure('timeout', 'The built-in browser request timed out.')
    case 'invalid_result':
    case 'invalid':
      return new ToolFailure('invalid', 'The page could not complete the browser command.')
    default:
      return unavailable()
  }
}

function address(value: unknown): string {
  const url = typeof value === 'string' && value.length <= 8192 ? URL.parse(value) : null
  if (!url || !originOf(url.href) || url.username || url.password) throw restricted()
  return url.href
}

class Page implements CdpTarget {
  url = ''
  title = ''
  closed = false
  created = false
  loading = false
  documentLoading = false
  allowedOrigin: string | null = null
  error = false
  watching = false
  openedByAgent: boolean
  canGoBack = false
  canGoForward = false
  readonly pending = new Map<number, Pending>()
  ownership = ''
  lastState = ''
  private sequence = 0
  private readonly listeners = new Set<CdpMessageListener>()

  constructor(
    readonly bridge: BrowserBridge,
    readonly row: number,
    readonly generation: number,
    public session: string,
    public shared: boolean,
  ) {
    this.openedByAgent = shared
  }

  get id() {
    return 'webview-' + this.generation
  }
  getURL() {
    return this.url
  }
  getTitle() {
    return this.title
  }
  isDestroyed() {
    return this.closed
  }
  isCrashed() {
    return this.closed
  }

  emit(op: string, data: Data = {}): void {
    if (!this.closed)
      this.bridge.emit(this.row, {
        event: 'builtinBrowser',
        generation: this.generation,
        op,
        ...data,
      })
  }

  request(op: string, data: Data = {}): Promise<unknown> {
    if (this.closed || this.bridge.rowForSession(this.session, !this.shared) !== this.row)
      return Promise.reject(unavailable())
    const seq = ++this.sequence
    return new Promise((resolve, reject) => {
      const timeout = setTimeout(
        () => {
          this.pending.delete(seq)
          reject(rendererFailure('timeout'))
        },
        op === 'cdp' ? 9_000 : 25_000,
      )
      this.pending.set(seq, {
        op,
        resolve(value) {
          clearTimeout(timeout)
          resolve(value)
        },
        reject(error) {
          clearTimeout(timeout)
          reject(error)
        },
      })
      this.emit(op, { ...data, seq })
    })
  }

  async sendCommand<T>(method: string, params: Data = {}): Promise<T> {
    if (!this.shared || !this.watching) throw restricted()
    const value = await this.request('cdp', { method, params })
    if (!this.shared || !this.watching || this.closed) throw restricted()
    if (method === 'Accessibility.getFullAXTree') {
      const nodes = (value as Data | null)?.nodes
      if (!Array.isArray(nodes) || !nodes.length) throw rendererFailure('invalid_result')
    }
    return value as T
  }

  stopWatching(): void {
    this.watching = false
    for (const [seq, pending] of this.pending) {
      if (pending.op !== 'cdp') continue
      this.pending.delete(seq)
      pending.reject(restricted())
    }
  }

  onMessage(fn: CdpMessageListener): () => void {
    this.listeners.add(fn)
    return () => this.listeners.delete(fn)
  }

  receive(data: Data): void {
    const { seq, value, method } = data
    if (
      typeof method === 'string' &&
      this.watching &&
      value &&
      typeof value === 'object' &&
      !Array.isArray(value)
    ) {
      for (const listener of this.listeners) listener(method, value as Data)
    }
    if (typeof seq !== 'number') return
    const pending = this.pending.get(seq)
    if (!pending) return
    this.pending.delete(seq)
    if (data.error) pending.reject(rendererFailure(data.error))
    else pending.resolve(value)
  }
}

export class BuiltinBrowser {
  private readonly tabs = new Map<string, Page[]>()
  // Only the agent's current tab is attached to CDP.
  private readonly pages = new Map<string, Page>()
  private readonly byId = new Map<string, Page>()
  private readonly busy = new Map<string, symbol>()
  private readonly cdp: BrowserCdp

  constructor(
    private readonly bridge: BrowserBridge,
    private readonly controls: SurfaceControls,
    private readonly origins: BrowserOrigins,
    private readonly isBuiltin: (session: string) => boolean,
    log: (level: 'warn' | 'error', message: string) => void,
    private readonly nextGeneration: () => number,
  ) {
    this.cdp = new BrowserCdp({
      controls,
      log,
      tab: (session) => this.pages.get(session)?.id ?? null,
      tabContents: (id) => this.byId.get(id) ?? null,
      load: (session, url) => this.navigate(this.page(session), 'navigate', address(url)),
      back: (session) => this.navigate(this.page(session), 'back'),
      reload: (session) => this.navigate(this.page(session), 'reload'),
      resize: async () => {
        throw unavailable()
      },
      tabs: (session, args) => this.manageTabs(session, args),
      verifyInput: true,
      verifyOrigin: async (session, _tool, _phase, expected) => {
        const page = this.page(session)
        const origin = originOf(page.url)
        if (
          !page.shared ||
          !origin ||
          (expected && expected !== origin) ||
          this.origins.needsAsking(session, page.url)
        )
          throw restricted()
        return origin
      },
    })
  }

  available(session: string): boolean {
    return this.bridge.rowForSession(session) !== undefined
  }

  /** The first message binds the same row. Its private pages stay outside the agent's tabs. */
  transferDraft(draft: string, session: string): void {
    const tabs = this.tabs.get(draft)
    if (!tabs || draft === session) return
    const row = this.bridge.rowForSession(session)
    const existing = this.tabs.get(session) ?? []
    if (
      tabs.some((tab) => tab.shared || tab.row !== row) ||
      existing.length + tabs.length > MAX_SESSION_TABS
    ) {
      this.close(draft)
      return
    }
    this.tabs.delete(draft)
    for (const tab of tabs) tab.session = session
    this.tabs.set(session, [...tabs, ...existing])
  }

  private page(session: string): Page {
    const page = this.pages.get(session)
    if (!page || page.closed || page.row !== this.bridge.rowForSession(session)) throw unavailable()
    return page
  }

  private select(session: string, next?: Page): void {
    const previous = this.pages.get(session)
    if (previous !== next) {
      if (next) this.pages.set(session, next)
      else this.pages.delete(session)
      if (previous && !previous.closed) this.sync(previous)
      if (next) this.sync(next)
    }
  }

  private async manageTabs(session: string, args: Data): Promise<BrowserCallResult> {
    const shared = () => this.tabs.get(session)?.filter((tab) => tab.shared) ?? []
    const current = this.pages.get(session)
    const target =
      args.index === undefined && args.action === 'close'
        ? current
        : typeof args.index === 'number' && Number.isInteger(args.index)
          ? shared()[args.index]
          : undefined
    switch (args.action) {
      case 'new':
        await this.create(session, true)
        break
      case 'select':
        if (!target || target.loading) throw unavailable()
        this.select(session, target)
        target.emit('select', { reveal: true })
        break
      case 'close':
        if (!target?.openedByAgent) throw unavailable()
        this.remove(target, false, true)
        break
      case 'list':
        break
      default:
        throw unavailable()
    }
    const tabs = shared().map((tab, index) => {
      const approved = !tab.url || !this.origins.needsAsking(session, tab.url)
      return {
        index,
        title: approved ? tab.title : '',
        url: approved ? tab.url || 'about:blank' : '',
        current: this.pages.get(session) === tab,
        released: false,
        yours: tab.openedByAgent,
        usable: approved,
      }
    })
    return { text: `Built-in tabs: ${tabs.length}.`, value: { tabs } }
  }

  private state(page: Page, control = this.controls.state(page.session)): void {
    const current = page === this.pages.get(page.session)
    const state = {
      title: page.title,
      url: page.url,
      loading: page.loading || page.documentLoading,
      error: page.error,
      canGoBack: page.canGoBack,
      canGoForward: page.canGoForward,
      control: !page.shared ? 'private' : current ? control.kind : 'idle',
      reason: current && control.kind === 'asks' ? control.ask.reason.slice(0, 240) : '',
      reveal: current && control.kind === 'asks',
    }
    const key = JSON.stringify(state)
    if (page.lastState === key) return
    page.lastState = key
    page.emit('state', state)
  }

  controlChanged(session: string, control: SurfaceControl): void {
    const page = this.pages.get(session)
    if (page) this.sync(page, control)
  }

  private sync(page: Page, control = this.controls.state(page.session)): void {
    const active = page === this.pages.get(page.session) && this.isBuiltin(page.session)
    const paused = control.kind === 'you' || control.kind === 'asks'
    const ownership = active && !paused ? control.kind : 'off'
    if (ownership !== page.ownership) {
      page.ownership = ownership
      page.emit('ownership', {
        agent: active && control.kind === 'agent',
        shared: active && !paused,
      })
    }
    if (!active || paused) this.unwatch(page)
    this.state(page, control)
  }

  private unwatch(page: Page): void {
    if (!page.watching) return
    page.stopWatching()
    this.cdp.forget(page.id)
  }

  private async watch(page: Page): Promise<void> {
    if (page.watching) return
    if (!page.shared || !this.isBuiltin(page.session)) throw restricted()
    page.watching = true
    try {
      await page.sendCommand('Page.enable')
      if (!page.watching) throw restricted()
      this.cdp.watch(page.id, page)
    } catch (error) {
      this.unwatch(page)
      throw error
    }
  }

  private reserve(session: string, shared: boolean): Page {
    const row = this.bridge.rowForSession(session, !shared)
    if (row === undefined) throw unavailable()
    const page = new Page(this.bridge, row, this.nextGeneration(), session, shared)
    const tabs = this.tabs.get(session) ?? []
    if (tabs.length >= MAX_SESSION_TABS)
      throw new ToolFailure('unavailable', 'Close a tab before opening another.')
    tabs.push(page)
    this.tabs.set(session, tabs)
    this.byId.set(page.id, page)
    return page
  }

  private async create(session: string, shared: boolean, blank?: Page): Promise<Page> {
    const page = blank ?? this.reserve(session, shared)
    if (page.loading || page.closed || page.created) throw unavailable()
    page.loading = true
    try {
      const owner = this.busy.get(session)
      await page.request('create', { reveal: !blank, private: !shared })
      if (shared && (!owner || this.busy.get(session) !== owner || !this.isBuiltin(session)))
        throw new ToolFailure('stopped', 'The browser action ended while opening the tab.')
      page.loading = false
      if (page.closed) throw unavailable()
      page.created = true
      if (shared) this.select(session, page)
      else this.sync(page)
      return page
    } catch (error) {
      if (!page.closed) this.remove(page, true)
      throw error
    }
  }

  private async navigate(page: Page, op: string, url?: string): Promise<LoadOutcome> {
    if (page.loading || page.documentLoading) throw unavailable()
    if ((op === 'back' && !page.canGoBack) || (op === 'forward' && !page.canGoForward)) {
      throw new ToolFailure('navigation_failed', 'No history entry in that direction.')
    }
    page.loading = true
    if (url) page.allowedOrigin = originOf(url)
    page.error = false
    this.state(page)
    try {
      await page.request(op, url ? { url } : {})
      if (!originOf(page.url) || (url && originOf(url) !== originOf(page.url))) throw restricted()
      return { url: page.url, title: page.title }
    } catch (error) {
      page.allowedOrigin = originOf(page.url)
      page.error = true
      if (error instanceof ToolFailure && error.code === 'timeout') this.remove(page, true)
      throw error
    } finally {
      page.loading = false
      this.state(page)
    }
  }

  receive(row: number, data: Data): void {
    if (!Number.isSafeInteger(data.generation)) return
    const page = this.byId.get('webview-' + String(data.generation))
    if (!page || page.row !== row || this.bridge.rowForSession(page.session, !page.shared) !== row)
      return
    if (data.seq === 0 && data.error === 'unavailable') {
      this.remove(page, true)
      return
    }
    if (
      data.seq !== undefined &&
      data.seq !== 0 &&
      (typeof data.seq !== 'number' || !page.pending.has(data.seq))
    )
      return
    if (typeof data.loading === 'boolean') {
      page.documentLoading = data.loading
      this.state(page)
    }
    const initial = !page.url && (data.url === '' || data.url === 'about:blank')
    if (!initial && typeof data.url === 'string' && data.error !== 'navigation_failed') {
      const url = data.url.length <= 8192 ? URL.parse(data.url) : null
      const committedOrigin = url ? originOf(url.href) : null
      if (!url || url.username || url.password || !committedOrigin || !page.allowedOrigin) {
        this.remove(page, true)
        return
      }
      if (committedOrigin !== page.allowedOrigin) {
        // Ignore queued events from the previous approved page while a new navigation is in flight.
        if (page.loading && data.seq === undefined && committedOrigin === originOf(page.url)) return
        this.remove(page, true)
        return
      }
      page.canGoBack = data.canGoBack === true
      page.canGoForward = data.canGoForward === true
      page.url = url.href
      page.title = typeof data.title === 'string' ? data.title.slice(0, 512) : ''
      this.state(page)
    }
    if (data.blocked || data.error === 'navigation_failed') {
      page.error = true
      this.state(page)
    }
    page.receive(data)
  }

  async user(session: string, data: Data): Promise<void> {
    if (this.bridge.rowForSession(session, true) === undefined) throw unavailable()
    const op = data.op
    if (op === 'new') {
      // An unused address field needs neither a controller nor a browser process.
      this.reserve(session, false).emit('blank', { reveal: true, private: true })
      return
    }
    const selected = this.tabs.get(session)?.find((tab) => tab.generation === data.generation)
    const openPrivateTab =
      op === 'navigate' &&
      data.generation === 0 &&
      (data.newTab === true || !this.tabs.has(session))
    if (!selected && !openPrivateTab) throw unavailable()
    const current = this.pages.get(session)
    if (op === 'close' && selected) {
      this.remove(selected)
      return
    }
    const control = this.controls.state(session)
    if (
      (op === 'takeOver' || op === 'handBack' || op === 'done') &&
      (!this.isBuiltin(session) || selected !== current)
    )
      throw restricted()
    if (op === 'takeOver' && this.controls.takeOver(session)) {
      this.cdp.pageClosed(session)
      return
    }
    if (op === 'handBack' && this.controls.handBack(session)) return
    if (op === 'done' && control.kind === 'asks') {
      const page = this.page(session)
      page.ownership = 'agent'
      page.emit('ownership', { shared: true, agent: true })
      try {
        await this.watch(page)
        this.controls.answer(session, 'done')
      } catch (error) {
        this.sync(page)
        throw error
      }
      return
    }
    if (op === 'share' && control.kind !== 'idle') throw restricted()
    if (
      ((selected && selected === current) || op === 'share') &&
      (control.kind === 'agent' || this.busy.has(session))
    )
      throw restricted()
    const url =
      op === 'navigate'
        ? address(
            typeof data.url === 'string' ? normalizeBrowserAddress(data.url, selected?.url) : null,
          )
        : undefined
    if (selected && !selected.created) {
      if (op !== 'navigate' && op !== 'share') throw restricted()
      await this.create(session, false, selected)
      // Creation yields to tab removal, draft transfer and changes in control.
      if (selected.closed || selected.session !== session) throw unavailable()
      if (
        op === 'share' &&
        (this.controls.state(session).kind !== 'idle' || this.busy.has(session))
      )
        throw restricted()
    }
    const page = selected ?? (await this.create(session, false))
    if (op === 'share' || op === 'private') {
      if (control.kind !== 'idle' && current === page) throw restricted()
      page.shared = op === 'share'
      if (page.shared) this.select(session, page)
      else {
        page.openedByAgent = false
        if (current === page) this.select(session)
      }
      this.sync(page)
      return
    }
    if (op !== 'navigate' && op !== 'reload' && op !== 'back' && op !== 'forward')
      throw restricted()
    if (op === 'navigate' && (page !== current || control.kind === 'idle')) {
      page.shared = false
      page.openedByAgent = false
      if (page === current) this.select(session)
      this.sync(page)
    }
    await this.navigate(page, op, url)
  }

  async call(
    session: string,
    tool: BrowserToolName,
    args: Data,
    waiting: (on: boolean) => void,
  ): Promise<BrowserCallResult> {
    if (!this.available(session) || !this.isBuiltin(session)) throw unavailable()
    if (tool === 'browser_upload_file' || tool === 'browser_resize')
      throw new ToolFailure(
        'unavailable',
        'File uploads and viewport emulation are unavailable in the built-in browser.',
      )
    if (this.busy.has(session))
      throw new ToolFailure('unavailable', 'Another browser action is in progress.')
    const call = Symbol()
    this.busy.set(session, call)
    const assertCurrent = () => {
      if (this.busy.get(session) !== call) throw new ToolFailure('stopped', 'The turn ended.')
      const control = this.controls.state(session)
      if (control.kind === 'you' || (control.kind === 'asks' && tool !== 'browser_ask_user'))
        throw new ToolFailure('user_has_control', 'The user is controlling this page.')
    }
    try {
      assertCurrent()
      let page = this.pages.get(session)
      if (!page && this.tabs.has(session) && tool !== 'browser_tabs' && tool !== 'browser_navigate')
        throw restricted()
      if (!page && tool !== 'browser_navigate' && tool !== 'browser_tabs')
        throw new ToolFailure('no_page', 'Open a page with browser_navigate first.')
      const url =
        tool === 'browser_navigate'
          ? address(args.url)
          : tool === 'browser_tabs'
            ? undefined
            : page?.url
      if (url && this.origins.needsAsking(session, url)) {
        waiting(true)
        try {
          const answer = await this.origins.ask(session, originOf(url)!, page?.id)
          if (answer !== 'session' && answer !== 'project') throw restricted()
        } finally {
          waiting(false)
        }
      }
      assertCurrent()
      if (page !== this.pages.get(session) || !this.isBuiltin(session)) throw unavailable()
      if (!page && tool === 'browser_navigate') page = await this.create(session, true)
      if (page && tool !== 'browser_tabs') {
        assertCurrent()
        const control = this.controls.state(session)
        if (!page.shared) throw restricted()
        if (page.loading || page.documentLoading)
          throw new ToolFailure(
            'unavailable',
            'The page is still loading. Try again when it finishes.',
          )
        if (control.kind !== 'asks') await this.watch(page)
      }
      assertCurrent()
      return await this.cdp.call(session, tool, args, {
        deadline: Date.now() + CONTROL_WAIT_MS,
        waiting,
      })
    } finally {
      if (this.busy.get(session) === call) this.busy.delete(session)
    }
  }

  turnEnded(session: string): void {
    if (!this.busy.delete(session)) return
    const pending = this.origins.requestOf(session)
    if (pending && pending.decision === null) this.origins.answer(session, pending.id, 'deny')
    this.cdp.pageClosed(session)
  }

  private remove(page: Page, error = false, byAgent = false): void {
    if (page.closed) return
    const { session } = page
    const tabs = this.tabs.get(session)!
    const index = tabs.indexOf(page)
    tabs.splice(index, 1)
    if (!tabs.length) this.tabs.delete(session)
    this.byId.delete(page.id)
    page.emit('close', { error })
    page.closed = true
    this.unwatch(page)
    if (page === this.pages.get(session)) {
      if (!byAgent) {
        this.cdp.pageClosed(session)
        if (this.isBuiltin(session)) this.controls.forget(session)
      }
      const next = tabs.findLast((tab) => tab.shared)
      this.select(session, next)
      if (byAgent && !next) this.controls.forget(session)
      if (byAgent) next?.emit('select')
    }
    this.origins.cancelTab(session, page.id)
    for (const pending of page.pending.values()) pending.reject(unavailable())
    page.pending.clear()
  }

  close(session: string): void {
    for (const page of [...(this.tabs.get(session) ?? [])]) this.remove(page)
  }

  canSleep(): boolean {
    return !this.byId.size && !this.busy.size
  }

  shutdown(): void {
    for (const session of this.tabs.keys()) this.close(session)
  }
}
