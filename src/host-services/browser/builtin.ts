// One WebView2 page per local desktop session. The native side owns COM and
// window layout. Only a session-bound, explicitly shared page is a CDP target.
import { normalizeBrowserAddress } from '@shared/browser-address'
import type { BrowserCallResult, BrowserToolName } from '@shared/browser'
import { CONTROL_WAIT_MS, SurfaceControls, type SurfaceControl } from '@shared/control'
import { BrowserCdp, ToolFailure, type LoadOutcome } from './cdp'
import { originOf, type BrowserOrigins } from './origins'
import type { CdpMessageListener, CdpTarget } from './transport'

export interface BrowserBridge {
  rowForSession(sessionId: string): number | undefined
  emit(row: number, data: unknown): void
}

type Data = Record<string, unknown>
type Pending = { resolve(value: unknown): void; reject(error: ToolFailure): void }
const unavailable = () => new ToolFailure('unavailable', 'The built-in browser is unavailable.')
const restricted = () =>
  new ToolFailure('not_allowed', 'The page is private or its origin was not approved.')

function address(value: unknown): string {
  const url = typeof value === 'string' && value.length <= 8192 ? URL.parse(value) : null
  if (!url || !originOf(url.href) || url.username || url.password) throw restricted()
  return url.href
}

class Page implements CdpTarget {
  url = ''
  title = ''
  closed = false
  loading = false
  error = false
  watching = false
  openedByAgent: boolean
  canGoBack = false
  canGoForward = false
  readonly pending = new Map<number, Pending>()
  private sequence = 0
  private readonly listeners = new Set<CdpMessageListener>()

  constructor(
    readonly bridge: BrowserBridge,
    readonly row: number,
    readonly generation: number,
    readonly session: string,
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
    if (this.closed || this.bridge.rowForSession(this.session) !== this.row)
      return Promise.reject(unavailable())
    const seq = ++this.sequence
    return new Promise((resolve, reject) => {
      const timeout = setTimeout(
        () => {
          this.pending.delete(seq)
          reject(new ToolFailure('timeout', 'The WebView2 request timed out.'))
        },
        op === 'cdp' ? 9_000 : 25_000,
      )
      this.pending.set(seq, {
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

  sendCommand<T>(method: string, params: Data = {}): Promise<T> {
    if (!this.shared || !this.watching) return Promise.reject(restricted())
    return this.request('cdp', { method, params }) as Promise<T>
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
    if (data.error)
      pending.reject(
        data.error === 'navigation_failed'
          ? new ToolFailure('navigation_failed', 'Page navigation failed or was blocked.')
          : unavailable(),
      )
    else pending.resolve(value)
  }
}

export class BuiltinBrowser {
  private readonly pages = new Map<string, Page>()
  private readonly byId = new Map<string, Page>()
  private readonly busy = new Map<string, symbol>()
  private generation = 0
  private readonly cdp: BrowserCdp

  constructor(
    private readonly bridge: BrowserBridge,
    private readonly controls: SurfaceControls,
    private readonly origins: BrowserOrigins,
    private readonly isBuiltin: (session: string) => boolean,
    log: (level: 'warn' | 'error', message: string) => void,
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
      tabs: async (session, args) => {
        const page = this.pages.get(session)
        if (
          args.action === 'close' &&
          page?.openedByAgent &&
          (args.index === undefined || args.index === 0)
        ) {
          return { text: 'Closed the built-in tab.', value: { tabs: [] } }
        }
        if (args.action !== 'list')
          throw new ToolFailure(
            'unavailable',
            'Only one built-in tab is supported. Use browser_navigate to reuse it.',
          )
        return {
          text: page ? 'One built-in tab.' : 'No open tab.',
          value: {
            tabs: page
              ? [
                  {
                    index: 0,
                    title: page.title,
                    url: page.url,
                    current: true,
                    released: false,
                    yours: page.openedByAgent,
                    usable: page.shared,
                  },
                ]
              : [],
          },
        }
      },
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

  private page(session: string): Page {
    const page = this.pages.get(session)
    if (!page || page.closed || page.row !== this.bridge.rowForSession(session)) throw unavailable()
    return page
  }

  private state(page: Page, control = this.controls.state(page.session)): void {
    page.emit('state', {
      url: page.url,
      loading: page.loading,
      error: page.error,
      canGoBack: page.canGoBack,
      canGoForward: page.canGoForward,
      control: page.shared ? control.kind : 'private',
      reason: page.shared && control.kind === 'asks' ? control.ask.reason.slice(0, 240) : '',
      reveal: page.shared && control.kind === 'asks',
    })
  }

  controlChanged(session: string, control: SurfaceControl): void {
    const page = this.pages.get(session)
    if (!page) return
    const active = page.shared && this.isBuiltin(session)
    const paused = control.kind === 'you' || control.kind === 'asks'
    page.emit('ownership', { agent: active && control.kind === 'agent', shared: active && !paused })
    if (!active || paused) this.unwatch(page)
    this.state(page, control)
  }

  private unwatch(page: Page): void {
    if (!page.watching) return
    page.watching = false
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

  private async create(session: string, shared: boolean): Promise<Page> {
    const row = this.bridge.rowForSession(session)
    if (row === undefined) throw unavailable()
    const page = new Page(this.bridge, row, ++this.generation, session, shared)
    this.pages.set(session, page)
    this.byId.set(page.id, page)
    page.loading = true
    try {
      await page.request('create', { reveal: true, private: !shared })
      page.loading = false
      this.controlChanged(session, this.controls.state(session))
      return page
    } catch (error) {
      if (!page.closed) this.close(session, true)
      throw error
    }
  }

  private async navigate(page: Page, op: string, url?: string): Promise<LoadOutcome> {
    if (page.loading) throw unavailable()
    if ((op === 'back' && !page.canGoBack) || (op === 'forward' && !page.canGoForward)) {
      throw new ToolFailure('navigation_failed', 'No history entry in that direction.')
    }
    page.loading = true
    page.error = false
    this.state(page)
    try {
      await page.request(op, url ? { url } : {})
      if (!originOf(page.url) || (url && originOf(url) !== originOf(page.url))) throw restricted()
      return { url: page.url, title: page.title }
    } catch (error) {
      page.error = true
      if (error instanceof ToolFailure && error.code === 'timeout') this.close(page.session, true)
      throw error
    } finally {
      page.loading = false
      this.state(page)
    }
  }

  receive(row: number, data: Data): void {
    const page = this.byId.get('webview-' + String(data.generation))
    if (!page || page.row !== row || this.bridge.rowForSession(page.session) !== row) return
    if (data.seq === 0 && data.error === 'unavailable') {
      this.close(page.session, true)
      return
    }
    if (typeof data.url === 'string' && originOf(data.url)) {
      page.canGoBack = data.canGoBack === true
      page.canGoForward = data.canGoForward === true
      page.url = data.url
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
    if (!this.available(session)) throw unavailable()
    const op = data.op
    if (op === 'close') {
      this.close(session)
      return
    }
    const control = this.controls.state(session)
    if (
      (op === 'takeOver' || op === 'handBack' || op === 'done') &&
      (!this.isBuiltin(session) || !this.page(session).shared)
    )
      throw restricted()
    if (op === 'takeOver' && this.controls.takeOver(session)) {
      this.cdp.pageClosed(session)
      return
    }
    if (op === 'handBack' && this.controls.handBack(session)) return
    if (op === 'done' && control.kind === 'asks') {
      const page = this.page(session)
      page.emit('ownership', { shared: true, agent: true })
      await this.watch(page)
      this.controls.answer(session, 'done')
      return
    }
    if (control.kind === 'agent' || this.busy.has(session)) throw restricted()
    const url =
      op === 'navigate'
        ? address(
            typeof data.url === 'string'
              ? normalizeBrowserAddress(data.url, this.pages.get(session)?.url)
              : null,
          )
        : undefined
    const page =
      this.pages.get(session) ?? (url ? await this.create(session, false) : this.page(session))
    if (op === 'share' || op === 'private') {
      page.shared = op === 'share'
      this.controlChanged(session, control)
      return
    }
    if (op !== 'navigate' && op !== 'reload' && op !== 'back' && op !== 'forward')
      throw restricted()
    if (op === 'navigate' && control.kind === 'idle') {
      page.shared = false
      page.openedByAgent = false
      this.controlChanged(session, control)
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
      if (page && !page.shared) throw restricted()
      if (!page && tool !== 'browser_navigate' && tool !== 'browser_tabs')
        throw new ToolFailure('no_page', 'Open a page with browser_navigate first.')
      const url = tool === 'browser_navigate' ? address(args.url) : page?.url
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
      if (page) {
        assertCurrent()
        const control = this.controls.state(session)
        if (!page.shared || page.loading) throw restricted()
        if (control.kind !== 'asks') await this.watch(page)
      }
      assertCurrent()
      const result = await this.cdp.call(session, tool, args, {
        deadline: Date.now() + CONTROL_WAIT_MS,
        waiting,
      })
      if (tool === 'browser_tabs' && args.action === 'close' && page === this.pages.get(session))
        this.close(session)
      return result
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

  close(session: string, error = false): void {
    const page = this.pages.get(session)
    if (!page) return
    this.pages.delete(session)
    this.byId.delete(page.id)
    page.emit('close', { error })
    page.closed = true
    this.unwatch(page)
    this.cdp.pageClosed(session)
    this.origins.cancelTab(session, page.id)
    if (this.isBuiltin(session)) this.controls.forget(session)
    for (const pending of page.pending.values()) pending.reject(unavailable())
    page.pending.clear()
  }

  shutdown(): void {
    for (const session of this.pages.keys()) this.close(session)
  }
}
