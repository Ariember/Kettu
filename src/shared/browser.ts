import type { SurfaceControl } from './control'

/** The size a page lays out at, in its own CSS pixels. */
export interface BrowserViewport {
  width: number
  height: number
}

/** The sizes a page can be given by name, by an agent's `browser_resize`. */
export const PAGE_SIZE_NAMES = ['desktop', 'tablet', 'phone'] as const
export type PageSizeName = (typeof PAGE_SIZE_NAMES)[number]

/** A size a page keeps, and whether it lays out there as a phone or a tablet does. */
export interface PageSize extends BrowserViewport {
  /** Which named size it is; custom for a width and height an agent gave. */
  name: PageSizeName | 'custom'
  /** Touch, a mobile browser's user agent and the page's own viewport tag. */
  mobile: boolean
}

export const PAGE_SIZES: Record<PageSizeName, PageSize> = {
  desktop: { name: 'desktop', width: 1280, height: 800, mobile: false },
  tablet: { name: 'tablet', width: 768, height: 1024, mobile: true },
  phone: { name: 'phone', width: 390, height: 844, mobile: true },
}

/** The sides of a size an agent gives itself, in CSS pixels. */
export const MIN_PAGE_SIDE = 320
export const MAX_PAGE_SIDE = 2560

/** The size `browser_resize`'s arguments ask for, or what is wrong with them. */
export function pageSizeOf(args: Record<string, unknown>): PageSize | { error: string } {
  const size = args.size === null ? undefined : args.size
  const width = args.width === null ? undefined : args.width
  const height = args.height === null ? undefined : args.height
  if (size !== undefined) {
    if (width !== undefined || height !== undefined) {
      return { error: 'Give size, or width and height, not both.' }
    }
    if (!(PAGE_SIZE_NAMES as readonly unknown[]).includes(size)) {
      return { error: 'size must be desktop, tablet or phone.' }
    }
    return PAGE_SIZES[size as PageSizeName]
  }
  const side = (value: unknown): value is number =>
    typeof value === 'number' &&
    Number.isInteger(value) &&
    value >= MIN_PAGE_SIDE &&
    value <= MAX_PAGE_SIDE
  if (width === undefined && height === undefined) {
    return { error: 'Give size (desktop, tablet or phone), or width and height.' }
  }
  if (!side(width) || !side(height)) {
    return {
      error: `width and height must both be whole numbers from ${MIN_PAGE_SIDE} to ${MAX_PAGE_SIDE}.`,
    }
  }
  return { name: 'custom', width, height, mobile: false }
}

/** What the user answered a request to open a new origin. */
export type BrowserOriginDecision = 'session' | 'project' | 'deny'

export function isOriginDecision(value: unknown): value is BrowserOriginDecision {
  return value === 'session' || value === 'project' || value === 'deny'
}

/** The answer to a request to open a new origin; `timeout` when the user did not answer. */
export type BrowserOriginAnswer = BrowserOriginDecision | 'timeout'

/** How long a call waits for the user to answer a new origin before it fails. */
export const ORIGIN_WAIT_MS = 120_000

/** An origin an agent's page wanted to open, waiting for the user or answered. */
export interface BrowserOriginRequest {
  id: number
  origin: string
  /** null while it waits. */
  decision: BrowserOriginAnswer | null
}

/** The site a page shows, as a step asked for there names it: an http(s) address's host. */
export function siteOf(url: unknown): string | null {
  if (typeof url !== 'string') return null
  const parsed = URL.parse(url)
  if (!parsed || (parsed.protocol !== 'http:' && parsed.protocol !== 'https:')) return null
  return parsed.host || null
}

/**
 * Canonical form of an http(s) URL for matching an already-open session browser tab:
 * lowercases scheme and host and strips default ports via `URL`, trims redundant trailing slashes
 * on non-root paths, and drops an empty trailing `#` while preserving query strings and non-empty
 * fragments so hash-routed pages and distinct anchors remain separate.
 */
export function canonicalBrowserUrl(url: string | null | undefined): string | null {
  if (!url) return null
  const parsed = URL.parse(url)
  if (!parsed || (parsed.protocol !== 'http:' && parsed.protocol !== 'https:')) return null
  const pathname =
    parsed.pathname.length > 1 ? parsed.pathname.replace(/\/+$/, '') || '/' : parsed.pathname
  const auth =
    parsed.username || parsed.password
      ? `${parsed.username}${parsed.password ? `:${parsed.password}` : ''}@`
      : ''
  return `${parsed.protocol}//${auth}${parsed.host}${pathname}${parsed.search}${parsed.hash}`
}

/** Whether two http(s) URLs match the same session browser tab destination. */
export function sameBrowserUrl(
  a: string | null | undefined,
  b: string | null | undefined,
): boolean {
  const left = canonicalBrowserUrl(a)
  if (left === null) return false
  return left === canonicalBrowserUrl(b)
}

/** An origin without its scheme, as the pane and the thread name it to the user. */
export function originLabel(origin: string): string {
  return origin.replace(/^[a-z]+:\/\//, '') || origin
}

/** The most tabs one session's browser holds. */
export const MAX_SESSION_TABS = 50

/** Character limits for a session browser tab reported to the agent host. */
export const SESSION_BROWSER_TAB_LIMITS = {
  id: 64,
  url: 2_048,
  title: 512,
} as const

/** A session's browser tab reported to the agent host so any client can list and reference it. */
export interface SessionBrowserTab {
  id: string
  url: string | null
  title: string | null
  /** Whether this tab is currently selected in the desktop browser pane. */
  active: boolean
  /** Who opened the tab: the agent or the user. */
  by: 'agent' | 'user'
  /** For a user-opened tab, whether the session's agent is allowed to use it. */
  allowed: boolean
}

/** Whether two reported browser tab lists are identical in order and content. */
export function sameSessionBrowserTabs(
  a: readonly SessionBrowserTab[],
  b: readonly SessionBrowserTab[],
): boolean {
  if (a.length !== b.length) return false
  for (let i = 0; i < a.length; i++) {
    const left = a[i]!
    const right = b[i]!
    if (
      left.id !== right.id ||
      left.url !== right.url ||
      left.title !== right.title ||
      left.active !== right.active ||
      left.by !== right.by ||
      left.allowed !== right.allowed
    ) {
      return false
    }
  }
  return true
}

const isRecord = (value: unknown): value is Record<string, unknown> =>
  typeof value === 'object' && value !== null && !Array.isArray(value)

/** Validates one reported browser tab from IPC or a remote desktop app; null when malformed. */
export function parseSessionBrowserTab(value: unknown): SessionBrowserTab | null {
  if (!isRecord(value)) return null
  const { id, url, title, active, by, allowed } = value
  if (typeof id !== 'string' || id.length === 0 || id.length > SESSION_BROWSER_TAB_LIMITS.id) {
    return null
  }
  if (url !== null) {
    if (
      typeof url !== 'string' ||
      url.length === 0 ||
      url.length > SESSION_BROWSER_TAB_LIMITS.url
    ) {
      return null
    }
    const parsed = URL.parse(url)
    if (!parsed || (parsed.protocol !== 'http:' && parsed.protocol !== 'https:')) return null
  }
  if (
    title !== null &&
    (typeof title !== 'string' || title.length > SESSION_BROWSER_TAB_LIMITS.title)
  ) {
    return null
  }
  if (typeof active !== 'boolean') return null
  if (by !== 'agent' && by !== 'user') return null
  if (typeof allowed !== 'boolean') return null
  return {
    id,
    url,
    title: title && title.length > 0 ? title : null,
    active,
    by,
    allowed,
  }
}

/** Validates a list of reported browser tabs; null when malformed or exceeding the tab limit. */
export function parseSessionBrowserTabs(value: unknown): SessionBrowserTab[] | null {
  if (!Array.isArray(value) || value.length > MAX_SESSION_TABS) return null
  const out: SessionBrowserTab[] = []
  const seen = new Set<string>()
  for (const item of value) {
    const tab = parseSessionBrowserTab(item)
    if (!tab || seen.has(tab.id)) return null
    seen.add(tab.id)
    out.push(tab)
  }
  return out
}

/** The browser tools the `kettu` MCP server can route to a connected device. */
export const BROWSER_TOOL_NAMES = [
  'browser_targets',
  'browser_select_target',
  'browser_navigate',
  'browser_navigate_back',
  'browser_reload',
  'browser_snapshot',
  'browser_click',
  'browser_type',
  'browser_press_key',
  'browser_scroll',
  'browser_select_option',
  'browser_upload_file',
  'browser_take_screenshot',
  'browser_wait_for',
  'browser_console_messages',
  'browser_network_requests',
  'browser_evaluate',
  'browser_ask_user',
  'browser_tabs',
  'browser_resize',
] as const

/** What `browser_tabs` does. */
export const BROWSER_TAB_ACTIONS = ['list', 'new', 'select', 'close'] as const
export type BrowserTabAction = (typeof BROWSER_TAB_ACTIONS)[number]

export type BrowserToolName = (typeof BROWSER_TOOL_NAMES)[number]

export type BrowserToolErrorCode =
  | 'user_has_control'
  // The turn ended, or the user stopped it, while the call waited on them.
  | 'stopped'
  | 'not_allowed'
  // The call would act on a tab the user opened, which the agent may use once they allow it.
  | 'needs_allow'
  | 'stale_ref'
  | 'timeout'
  | 'navigation_failed'
  | 'no_page'
  | 'invalid'
  // Nobody on a desktop app sent the turn, so no browser can open for it.
  | 'unavailable'

/** A client without a browser surface still answers the agent's request. */
export const BROWSER_UNAVAILABLE =
  'The browser is unavailable in this client. Continue without it or ask the user to check the page.'

/** 单次 `browser_upload_file` 允许上传的最大本地文件数。 */
export const MAX_UPLOAD_FILES = 20

/** 单个本地上传文件路径的最大字符数。 */
export const MAX_UPLOAD_PATH_CHARS = 4_096

/** `browser_upload_file` CSS 选择器的最大字符数。 */
export const MAX_UPLOAD_SELECTOR_CHARS = 500

/** 经本机校验后的单个待上传文件元数据，用于安全审批卡展示与结构化返回。 */
export interface BrowserUploadFileInfo {
  /** 规范化后的本机绝对路径（已解析符号链接真实目标）。 */
  path: string
  /** 文件名（basename）。 */
  name: string
  /** 文件大小（字节）。 */
  size: number
}

/** 待用户确认的浏览器本地文件上传审批载荷。 */
export interface BrowserUploadApprovalRequest {
  /** 单次上传审批唯一标识（单次有效，不跨调用复用）。 */
  id: string
  /** 目标页面站点域名（如 `gemini.google.com` 或 `localhost:3000`）。 */
  site: string
  /** 目标页面完整 URL。 */
  url: string
  /** 经本机存在性、非目录、可读性与路径安全校验后的文件清单。 */
  files: BrowserUploadFileInfo[]
}

/** A refused browser call, whose message says what to do next. */
export interface BrowserToolError {
  code: BrowserToolErrorCode
  message: string
  /** With `needs_allow`, the user's tab the call would act on. */
  tab?: { id: string; title: string }
  /** 携带 `needs_allow` 时，待用户确认切换的外部浏览器目标（Profile）信息。 */
  target?: { id: string; name: string }
  /** 携带 `needs_allow` 时，待用户确认上传的本机文件与目标站点清单。 */
  upload?: BrowserUploadApprovalRequest
}

/** Supported MIME types for `browser_take_screenshot` image payloads. */
export type BrowserScreenshotMimeType = 'image/jpeg' | 'image/png'

export function isBrowserScreenshotMimeType(value: unknown): value is BrowserScreenshotMimeType {
  return value === 'image/jpeg' || value === 'image/png'
}

/** What main answers for a browser call: the tool's result, or its error. */
export interface BrowserCallResult {
  /** One line of text saying what happened. */
  text: string
  /** The tool's structured value, as its output schema says. */
  value: Record<string, unknown>
  /** Base64-encoded screenshot image (JPEG by default, PNG for older hosts), for browser_take_screenshot. */
  image?: string
  /** MIME type of `image` when known; omitted by older hosts. */
  imageMimeType?: BrowserScreenshotMimeType
}

export type BrowserCallAnswer = { result: BrowserCallResult } | { error: BrowserToolError }

/** A tool call forwarded from the agent host to main, answered by its id. */
export interface BrowserCallRequest {
  callId: number
  sessionId: string
  tool: BrowserToolName
  args: Record<string, unknown>
  /** The calling session's project, whose always-allowed sites the page reads. */
  projectPath: string
  /** A tab of the user's they just allowed the agent, which the call may then act on. */
  allowTab?: string
  /** 用户刚刚批准本会话切换到的外部浏览器目标 ID（扩展 instanceId 或 'autoconnect'）。 */
  allowTarget?: string
  /** 用户刚刚批准的单次本地文件上传审批令牌（仅匹配同一审批请求，不跨调用复用）。 */
  allowUpload?: string
  /** 是否为隔离 Bot 工作会话（强制锁定内置浏览器，禁止切换或操控外部桌面浏览器）。 */
  isolated?: boolean
  /** Whether external `http(s)` origins require per-site confirmation cards for this session. */
  strictOrigins?: boolean
}

/** A dev server on the agent's own host, which another computer's page reaches through a forward. */
export interface BrowserForward {
  /** What the host connects to; `localhost` tries both of its loopback addresses. */
  host: 'localhost' | '127.0.0.1' | '::1'
  port: number
}

/** The lowest port a client forward tries to bind directly on loopback; privileged ports stay ephemeral. */
export const MIN_PREFERRED_FORWARD_PORT = 1024

/** The most companion dev server ports one `browser_navigate` call may request alongside its page. */
export const MAX_COMPANION_FORWARDS = 8

/** Whether a value is a valid TCP port number for a dev server forward. */
export function isBrowserForwardPort(value: unknown): value is number {
  return typeof value === 'number' && Number.isSafeInteger(value) && value > 0 && value < 65_536
}

/**
 * A call for the desktop app that sent the turn, on another host than the agent's: a navigation to
 * a dev server there names the forward it needs, which the host grants that app's session.
 */
export interface BrowserDeviceCall extends BrowserCallRequest {
  forward?: BrowserForward
  /** Additional local dev server ports on the host explicitly requested alongside `forward`. */
  forwards?: BrowserForward[]
}

/** The forward an address needs to reach a dev server on the agent's host; null for others. */
export function loopbackForward(url: string): BrowserForward | null {
  let parsed: URL
  try {
    parsed = new URL(url)
  } catch {
    return null
  }
  if (parsed.protocol !== 'http:' && parsed.protocol !== 'https:') return null
  const name = parsed.hostname.toLowerCase()
  const host =
    name === '127.0.0.1'
      ? '127.0.0.1'
      : name === '[::1]'
        ? '::1'
        : name === 'localhost' || name.endsWith('.localhost')
          ? 'localhost'
          : null
  if (!host) return null
  const port = parsed.port === '' ? (parsed.protocol === 'https:' ? 443 : 80) : Number(parsed.port)
  return { host, port }
}

/** Whether a value is a forward a host may grant. */
export function isBrowserForward(value: unknown): value is BrowserForward {
  if (typeof value !== 'object' || value === null) return false
  const { host, port } = value as Record<string, unknown>
  return (
    (host === 'localhost' || host === '127.0.0.1' || host === '::1') && isBrowserForwardPort(port)
  )
}

/** Browser automation backends supported by Kettu. */
export const BROWSER_ENGINE_MODES = ['builtin', 'autoconnect', 'extension'] as const
export type BrowserEngineMode = (typeof BROWSER_ENGINE_MODES)[number]

/** Active session-level engine choices executable in desktop main. */
export const SESSION_BROWSER_ENGINES = ['builtin', 'extension', 'autoconnect'] as const
export type SessionBrowserEngine = (typeof SESSION_BROWSER_ENGINES)[number]

/** When external browser CDP debugging detaches after a turn goes idle. */
export const BROWSER_IDLE_DETACH_MODES = ['immediate', '60s', '5m', 'manual'] as const
export type BrowserIdleDetachMode = (typeof BROWSER_IDLE_DETACH_MODES)[number]

/** Resolves an idle-detach setting to milliseconds, or null when manual-only. */
export function idleDetachMs(mode: BrowserIdleDetachMode): number | null {
  if (mode === 'immediate') return 0
  if (mode === '60s') return 60_000
  if (mode === '5m') return 300_000
  return null
}

export type ExternalDesktopBrowserId =
  | 'chrome'
  | 'chrome-beta'
  | 'chrome-canary'
  | 'edge'
  | 'brave'
  | 'arc'
  | 'dia'
  | 'vivaldi'
  | 'chromium'

/** 宿主进程或浏览器扩展可上报的已知规范化外部浏览器标识集合。 */
export const KNOWN_EXTERNAL_EXTENSION_BROWSER_IDS = [
  'chrome',
  'chrome-beta',
  'chrome-canary',
  'chrome-dev',
  'edge',
  'brave',
  'arc',
  'dia',
  'vivaldi',
  'chromium',
  'opera',
] as const

export type KnownExternalExtensionBrowserId = (typeof KNOWN_EXTERNAL_EXTENSION_BROWSER_IDS)[number]

/** 规范化外部浏览器标识；`'unknown'` 表示宿主已检查父进程并确认不属于已知品牌。 */
export type ExternalExtensionBrowserId = KnownExternalExtensionBrowserId | 'unknown'

const KNOWN_EXTENSION_BROWSER_ID_SET = new Set<string>(KNOWN_EXTERNAL_EXTENSION_BROWSER_IDS)

/** 规范化外部浏览器标识对应的标准显示名。 */
export const EXTERNAL_EXTENSION_BROWSER_NAMES: Record<KnownExternalExtensionBrowserId, string> = {
  chrome: 'Google Chrome',
  'chrome-beta': 'Google Chrome Beta',
  'chrome-canary': 'Google Chrome Canary',
  'chrome-dev': 'Google Chrome Dev',
  edge: 'Microsoft Edge',
  brave: 'Brave',
  arc: 'Arc',
  dia: 'Dia',
  vivaldi: 'Vivaldi',
  chromium: 'Chromium',
  opera: 'Opera',
}

/** 仅接受白名单内的规范化浏览器标识（防脏字符串或路径混入）；无效值返回 null。 */
export function normalizeExternalExtensionBrowserId(
  value: unknown,
): ExternalExtensionBrowserId | null {
  if (typeof value !== 'string') return null
  const normalized = value.trim().toLowerCase()
  if (normalized === 'unknown') return 'unknown'
  if (KNOWN_EXTENSION_BROWSER_ID_SET.has(normalized)) {
    return normalized as KnownExternalExtensionBrowserId
  }
  return null
}

/** 返回已知外部浏览器标识对应的规范显示名。 */
export function canonicalExternalBrowserName(id: KnownExternalExtensionBrowserId): string {
  return EXTERNAL_EXTENSION_BROWSER_NAMES[id]
}

/** 从浏览器显示名称推断规范标识（用于旧版宿主回退匹配）。 */
export function inferExternalBrowserIdFromName(
  name: string | null | undefined,
): KnownExternalExtensionBrowserId | null {
  if (!name) return null
  const lower = name.trim().toLowerCase()
  if (!lower) return null
  if (lower.includes('vivaldi')) return 'vivaldi'
  if (lower.includes('edge')) return 'edge'
  if (lower.includes('brave')) return 'brave'
  if (/\barc\b/.test(lower)) return 'arc'
  if (/\bdia\b/.test(lower)) return 'dia'
  if (lower.includes('opera')) return 'opera'
  if (lower.includes('chromium')) return 'chromium'
  if (lower.includes('chrome')) {
    if (lower.includes('canary')) return 'chrome-canary'
    if (lower.includes('beta')) return 'chrome-beta'
    if (/\bdev\b/.test(lower)) return 'chrome-dev'
    return 'chrome'
  }
  return null
}

/** 判断扩展自报的浏览器名是否属于泛化回落的 Chrome 名称（如 Vivaldi/Arc 隐藏 UA 品牌时的误报）。 */
export function isGenericChromeBrowserName(name: string | null | undefined): boolean {
  if (!name) return true
  const lower = name.trim().toLowerCase()
  return lower.length === 0 || lower === 'google chrome' || lower === 'chrome'
}

/**
 * 综合宿主进程识别结果（`hostBrowserId`）与扩展握手自报信息，解析最终的规范浏览器标识与显示名。
 *
 * 优先级：
 * 1. 宿主识别的已知 `hostBrowserId`（即使运行旧版扩展也能准确校正 Vivaldi / Arc / Beta 等）；
 * 2. 宿主明确确认非已知品牌（`hostBrowserId === 'unknown'`）时，保留扩展自报的非泛化品牌，
 *    拒绝把泛化回落的 `Google Chrome` 强行标成 Google Chrome；
 * 3. 无 `hostBrowserId`（向后兼容旧版 `kettu-browser-host`）时，优先采信扩展自报的 `reportedBrowserId`，
 *    否则回退至原有的 `reportedBrowserName` 识别逻辑。
 */
export function resolveExtensionBrowserIdentity(input: {
  hostBrowserId?: unknown
  reportedBrowserId?: unknown
  reportedBrowserName?: unknown
}): { browserId: ExternalExtensionBrowserId | null; browserName: string } {
  const hostId = normalizeExternalExtensionBrowserId(input.hostBrowserId)
  const reportedId = normalizeExternalExtensionBrowserId(input.reportedBrowserId)
  const rawName =
    typeof input.reportedBrowserName === 'string' ? input.reportedBrowserName.trim() : ''
  const inferredFromName = inferExternalBrowserIdFromName(rawName)

  if (hostId && hostId !== 'unknown') {
    return {
      browserId: hostId,
      browserName: canonicalExternalBrowserName(hostId),
    }
  }

  if (hostId === 'unknown') {
    if (
      reportedId &&
      reportedId !== 'unknown' &&
      reportedId !== 'chrome' &&
      reportedId !== 'chromium'
    ) {
      return {
        browserId: reportedId,
        browserName: canonicalExternalBrowserName(reportedId),
      }
    }
    if (rawName && !isGenericChromeBrowserName(rawName)) {
      const nonGenericInferred =
        inferredFromName && inferredFromName !== 'chrome' && inferredFromName !== 'chromium'
          ? inferredFromName
          : 'unknown'
      return {
        browserId: nonGenericInferred,
        browserName: rawName,
      }
    }
    return {
      browserId: 'unknown',
      browserName: 'Chromium',
    }
  }

  if (reportedId && reportedId !== 'unknown') {
    return {
      browserId: reportedId,
      browserName: canonicalExternalBrowserName(reportedId),
    }
  }
  if (rawName) {
    return {
      browserId: inferredFromName,
      browserName: rawName,
    }
  }
  return {
    browserId: null,
    browserName: 'Chromium',
  }
}

export interface DetectedDesktopBrowser {
  id: ExternalDesktopBrowserId
  name: string
  installed: boolean
  userDataDir: string | null
  devToolsActivePortFound: boolean
  supportsAutoConnect: boolean
}

export interface ExternalExtensionInstance {
  instanceId: string
  profileName: string
  /** 宿主或扩展规范化识别出的浏览器标识；旧版协议未提供时可为 undefined/null。 */
  browserId?: ExternalExtensionBrowserId | null
  browserName: string
  browserVersion: string
  extensionVersion: string
  extensionId: string
  activeTabs: number
  isDefault: boolean
}

/** 当前会话实际绑定的浏览器目标摘要（供 `browser_targets` 与 `browser_select_target` 返回）。 */
export interface BrowserCurrentTarget {
  id: string | null
  engine: SessionBrowserEngine
  name: string
  profileName: string | null
  browserId: ExternalExtensionBrowserId | null
  browserName: string | null
  mode: SessionBrowserEngine
  online: boolean
}

/** 单个已连接（或已发现直连端口）的外部浏览器目标 / Profile 运行态信息。 */
export interface ExternalBrowserTargetInfo {
  id: string
  name: string
  profileName: string | null
  browserId: ExternalExtensionBrowserId | null
  browserName: string
  browserVersion: string | null
  mode: 'extension' | 'autoconnect'
  extensionVersion: string | null
  online: boolean
  isDefault: boolean
  activeTabs: number
  current: boolean
}

/** 判断活跃扩展实例是否对应指定已安装浏览器：优先用结构化 `browserId`，缺失时回退名称推断。 */
export function extensionInstanceMatchesBrowser(
  inst: Pick<ExternalExtensionInstance, 'browserId' | 'browserName'>,
  browserId: ExternalDesktopBrowserId,
): boolean {
  const structuredId = normalizeExternalExtensionBrowserId(inst.browserId)
  if (structuredId !== null) {
    return structuredId === browserId
  }
  return inferExternalBrowserIdFromName(inst.browserName) === browserId
}

/** 过滤尚未被活跃扩展实例代表的已安装浏览器列表（同浏览器的多个已连接 Profile 各自保留独立行）。 */
export function filterRemainingInstalledBrowsers(
  detectedBrowsers: readonly DetectedDesktopBrowser[],
  extensionInstances: readonly Pick<ExternalExtensionInstance, 'browserId' | 'browserName'>[],
  dedupeWithExtensions: boolean,
): DetectedDesktopBrowser[] {
  return detectedBrowsers.filter((browser) => {
    if (!browser.installed) return false
    if (
      dedupeWithExtensions &&
      extensionInstances.some((inst) => extensionInstanceMatchesBrowser(inst, browser.id))
    ) {
      return false
    }
    return true
  })
}

export interface ExternalExtensionPingResult {
  ok: boolean
  latencyMs?: number
  error?: string
}

export interface ExternalBrowserStatus {
  connected: boolean
  browserName: string | null
  browserVersion: string | null
  port: number | null
  portPath: string | null
  error: string | null
  detectedBrowsers: DetectedDesktopBrowser[]
  extensionConnected: boolean
  extensionInstances: ExternalExtensionInstance[]
  nativeHostRegistered: boolean
  nativeHostBrowsers: string[]
  nativeHostPath: string | null
  ipcPath: string | null
}

/** Known Chrome direct-connection error categories mapped to localized UI copy. */
export const EXTERNAL_CHROME_ERROR_CODES = [
  'notConnected',
  'authTimeout',
  'connectionClosed',
  'connectFailed',
  'timeout',
  'protocolError',
] as const

export type ExternalChromeErrorCode = (typeof EXTERNAL_CHROME_ERROR_CODES)[number]

/**
 * Classifies a raw Chrome direct-connection error string from main/CDP into a stable localization
 * key, or null when the message does not match a known category.
 */
export function classifyExternalChromeError(
  rawError: string | null | undefined,
): ExternalChromeErrorCode | null {
  if (typeof rawError !== 'string') return null
  const msg = rawError.trim()
  if (!msg) return null
  const lower = msg.toLowerCase()

  if (lower.includes('external chrome is not connected') || lower.includes('devtoolsactiveport')) {
    return 'notConnected'
  }
  if (
    lower.includes('timed out waiting for chrome remote debugging authorization') ||
    (lower.includes('authorization') && lower.includes('timed out'))
  ) {
    return 'authTimeout'
  }
  if (
    lower.includes('chrome closed the remote debugging connection') ||
    lower.includes('external chrome connection closed') ||
    /unexpected server response:\s*40[13]\b/.test(lower) ||
    lower.includes('remote debugging authorization denied')
  ) {
    return 'connectionClosed'
  }
  if (
    lower.includes('could not connect to chrome remote debugging') ||
    /\b(?:econnrefused|econnreset|ehostunreach|eaddrnotavail)\b/.test(lower)
  ) {
    return 'connectFailed'
  }
  if (lower.includes('timed out') || /\betimedout\b/.test(lower)) {
    return 'timeout'
  }
  if (lower.startsWith('cdp error') || lower.includes('protocol error')) {
    return 'protocolError'
  }
  return null
}

/** A user Chrome tab listed strictly for the user's own "share tab" picker UI (never for agents). */
export interface ExternalChromeTabChoice {
  targetId: string
  title: string
  url: string
  alreadyShared: boolean
  ownedByKettu: boolean
  inKettuGroup?: boolean
}

export interface ExternalBrowserTabInfo {
  id: string
  title: string
  url: string
  owner: 'agent' | 'user'
  shared: boolean
  attached: boolean
  inKettuGroup?: boolean
}

export interface ExternalBrowserSessionState {
  sessionId: string
  engine: SessionBrowserEngine
  connected: boolean
  browserName: string | null
  browserVersion: string | null
  profileName: string | null
  instanceId: string | null
  control: SurfaceControl
  agentTab: string | null
  tabs: ExternalBrowserTabInfo[]
  /** Count of other open desktop browser tabs hidden from agents under tab isolation. */
  privateTabCount: number
  error: string | null
}

/** Where `browser:open-link` opened a session link so the renderer knows whether to reveal the built-in pane. */
export type BrowserOpenLinkResult = 'builtin' | 'external' | 'system' | 'ignored'

/** 渲染进程当前聚焦的会话摘要，用于桌面浏览器扩展定位默认共享目标并展示会话标题。 */
export interface ExternalActiveSession {
  sessionId: string
  title: string | null
  agentName: string | null
  readOnly: boolean
}

/** 桌面端回传给浏览器扩展的操作反馈（用于在扩展弹窗中即时提示成功或拒绝原因）。 */
export interface ExternalActionFeedback {
  seq: number
  kind: 'ok' | 'error'
  code: string
  message: string
}

/** 浏览器扩展触发共享、暂存、收回或被拒绝后，推送给桌面端用于展示轻提示的通知事件。 */
export interface ExternalBrowserNotice {
  kind: 'shared' | 'pending-shared' | 'revoked' | 'rejected'
  sessionId: string | null
  tabTitle: string
  reason?: 'bot-isolated' | 'protected-page' | 'tab-gone'
}

/** 官方浏览器扩展下载页地址（英文 / 简体中文）。 */
export const BROWSER_EXTENSION_DOWNLOAD_URL = 'https://www.kettu.sh/download/#extension'
export const BROWSER_EXTENSION_DOWNLOAD_URL_ZH = 'https://www.kettu.sh/zh-CN/download/#extension'

/** 官方浏览器扩展安装与使用指南地址（英文 / 简体中文）。 */
export const BROWSER_EXTENSION_DOCS_URL = 'https://www.kettu.sh/docs/workbench/browser-extension/'
export const BROWSER_EXTENSION_DOCS_URL_ZH =
  'https://www.kettu.sh/zh-CN/docs/workbench/browser-extension/'

/** 按当前界面语言返回对应的官网浏览器扩展下载页地址。 */
export function browserExtensionDownloadUrl(language: string): string {
  return language.toLowerCase().startsWith('zh')
    ? BROWSER_EXTENSION_DOWNLOAD_URL_ZH
    : BROWSER_EXTENSION_DOWNLOAD_URL
}

/** 按当前界面语言返回对应的官网浏览器扩展安装指南地址。 */
export function browserExtensionDocsUrl(language: string): string {
  return language.toLowerCase().startsWith('zh')
    ? BROWSER_EXTENSION_DOCS_URL_ZH
    : BROWSER_EXTENSION_DOCS_URL
}
