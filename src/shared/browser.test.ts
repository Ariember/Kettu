import { describe, expect, it } from 'vitest'
import enArtifacts from './locales/en/artifacts.json'
import zhArtifacts from './locales/zh-CN/artifacts.json'
import enBrowser from './locales/en/browser.json'
import zhBrowser from './locales/zh-CN/browser.json'
import enSettings from './locales/en/settings.json'
import zhSettings from './locales/zh-CN/settings.json'
import enShell from './locales/en/shell.json'
import zhShell from './locales/zh-CN/shell.json'
import {
  BROWSER_EXTENSION_DOCS_URL,
  BROWSER_EXTENSION_DOCS_URL_ZH,
  BROWSER_EXTENSION_DOWNLOAD_URL,
  BROWSER_EXTENSION_DOWNLOAD_URL_ZH,
  browserExtensionDocsUrl,
  browserExtensionDownloadUrl,
  canonicalBrowserUrl,
  canonicalExternalBrowserName,
  classifyExternalChromeError,
  EXTERNAL_CHROME_ERROR_CODES,
  extensionInstanceMatchesBrowser,
  filterRemainingInstalledBrowsers,
  inferExternalBrowserIdFromName,
  isGenericChromeBrowserName,
  normalizeExternalExtensionBrowserId,
  PAGE_SIZES,
  pageSizeOf,
  parseSessionBrowserTabs,
  resolveExtensionBrowserIdentity,
  sameBrowserUrl,
  sameSessionBrowserTabs,
  type DetectedDesktopBrowser,
} from './browser'

describe('pageSizeOf', () => {
  it('keeps browser_resize pageSizeOf validation backward-compatible', () => {
    expect(pageSizeOf({ size: 'desktop' })).toEqual(PAGE_SIZES.desktop)
    expect(pageSizeOf({ size: 'tablet' })).toEqual(PAGE_SIZES.tablet)
    expect(pageSizeOf({ size: 'phone' })).toEqual(PAGE_SIZES.phone)
    expect(pageSizeOf({ width: 1024, height: 768 })).toEqual({
      name: 'custom',
      width: 1024,
      height: 768,
      mobile: false,
    })
    expect(pageSizeOf({ size: 'phone', width: null, height: null })).toEqual(PAGE_SIZES.phone)
    expect(pageSizeOf({ size: null, width: 1024, height: 768 })).toEqual({
      name: 'custom',
      width: 1024,
      height: 768,
      mobile: false,
    })
    expect('error' in pageSizeOf({ size: null, width: null, height: null })).toBe(true)
    expect('error' in pageSizeOf({ size: 'fit' })).toBe(true)
  })
})

describe('canonicalBrowserUrl & sameBrowserUrl (#2858)', () => {
  it('normalizes scheme/host casing, default ports, trailing slashes, and empty fragments', () => {
    expect(canonicalBrowserUrl('HTTPS://Example.COM:443')).toBe('https://example.com/')
    expect(canonicalBrowserUrl('http://EXAMPLE.com:80/docs/')).toBe('http://example.com/docs')
    expect(canonicalBrowserUrl('https://example.com/docs///#')).toBe('https://example.com/docs')
    expect(sameBrowserUrl('https://example.com', 'https://example.com/')).toBe(true)
    expect(sameBrowserUrl('https://example.com:443/guide', 'https://example.com/guide/')).toBe(true)
    expect(sameBrowserUrl('http://localhost:80/app#', 'http://localhost/app')).toBe(true)
    expect(
      sameBrowserUrl('https://example.com/guide/#install', 'https://example.com/guide#install'),
    ).toBe(true)
  })

  it('keeps distinct queries, non-empty hashes, ports, and paths separate', () => {
    expect(sameBrowserUrl('https://example.com/search?q=a', 'https://example.com/search?q=b')).toBe(
      false,
    )
    expect(sameBrowserUrl('https://example.com/docs#a', 'https://example.com/docs#b')).toBe(false)
    expect(sameBrowserUrl('https://example.com/docs', 'https://example.com/docs#a')).toBe(false)
    expect(sameBrowserUrl('http://localhost:5173/#/a', 'http://localhost:5173/#/b')).toBe(false)
    expect(sameBrowserUrl('http://localhost:3000/', 'http://localhost:5173/')).toBe(false)
    expect(sameBrowserUrl('https://a@example.com/', 'https://b@example.com/')).toBe(false)
  })

  it('returns null / false for empty, blank, or non-http(s) URLs', () => {
    expect(canonicalBrowserUrl(null)).toBeNull()
    expect(canonicalBrowserUrl(undefined)).toBeNull()
    expect(canonicalBrowserUrl('')).toBeNull()
    expect(canonicalBrowserUrl('about:blank')).toBeNull()
    expect(canonicalBrowserUrl('file:///tmp/index.html')).toBeNull()
    expect(sameBrowserUrl('about:blank', 'about:blank')).toBe(false)
    expect(sameBrowserUrl(null, 'https://example.com')).toBe(false)
  })
})

describe('session browser tab validation (#2260)', () => {
  it('compares the active selection of reported browser tabs', () => {
    const projected = parseSessionBrowserTabs([
      {
        id: 't1',
        url: 'https://example.com/docs',
        title: 'Docs',
        active: false,
        by: 'user',
        allowed: false,
      },
      { id: 't2', url: null, title: '', active: true, by: 'agent', allowed: true },
    ])!
    expect(projected[1]!.title).toBeNull()
    expect(sameSessionBrowserTabs(projected, [...projected])).toBe(true)
    expect(
      sameSessionBrowserTabs(projected, [{ ...projected[0]!, active: true }, projected[1]!]),
    ).toBe(false)
  })

  it('validates reported tab payloads and rejects non-http URLs or duplicate ids', () => {
    expect(
      parseSessionBrowserTabs([
        {
          id: 't1',
          url: 'http://localhost:3000/',
          title: 'App',
          active: true,
          by: 'user',
          allowed: false,
        },
      ]),
    ).toEqual([
      {
        id: 't1',
        url: 'http://localhost:3000/',
        title: 'App',
        active: true,
        by: 'user',
        allowed: false,
      },
    ])
    expect(
      parseSessionBrowserTabs([
        {
          id: 't1',
          url: 'javascript:alert(1)',
          title: null,
          active: true,
          by: 'user',
          allowed: false,
        },
      ]),
    ).toBeNull()
    expect(
      parseSessionBrowserTabs([
        { id: 't1', url: null, title: null, active: true, by: 'user', allowed: false },
        { id: 't1', url: null, title: null, active: false, by: 'agent', allowed: true },
      ]),
    ).toBeNull()
  })
})

describe('browserExtensionDownloadUrl & browserExtensionDocsUrl', () => {
  it('按界面语言返回对应的中英文官网扩展下载页与安装指南地址', () => {
    expect(browserExtensionDownloadUrl('zh-CN')).toBe(BROWSER_EXTENSION_DOWNLOAD_URL_ZH)
    expect(browserExtensionDownloadUrl('ZH')).toBe(BROWSER_EXTENSION_DOWNLOAD_URL_ZH)
    expect(browserExtensionDownloadUrl('en')).toBe(BROWSER_EXTENSION_DOWNLOAD_URL)
    expect(browserExtensionDownloadUrl('en-US')).toBe(BROWSER_EXTENSION_DOWNLOAD_URL)

    expect(browserExtensionDocsUrl('zh-CN')).toBe(BROWSER_EXTENSION_DOCS_URL_ZH)
    expect(browserExtensionDocsUrl('zh-Hans')).toBe(BROWSER_EXTENSION_DOCS_URL_ZH)
    expect(browserExtensionDocsUrl('en')).toBe(BROWSER_EXTENSION_DOCS_URL)
  })
})

describe('external browser extension identity resolution & dedupe (#4265)', () => {
  const detected = (
    id: DetectedDesktopBrowser['id'],
    name: string,
    installed = true,
  ): DetectedDesktopBrowser => ({
    id,
    name,
    installed,
    userDataDir: installed ? `/mock/${id}` : null,
    devToolsActivePortFound: false,
    supportsAutoConnect: id !== 'arc',
  })

  it('仅接受白名单规范 browserId，过滤非法值与路径字符串', () => {
    expect(normalizeExternalExtensionBrowserId('Vivaldi')).toBe('vivaldi')
    expect(normalizeExternalExtensionBrowserId(' chrome-beta ')).toBe('chrome-beta')
    expect(normalizeExternalExtensionBrowserId('unknown')).toBe('unknown')
    expect(normalizeExternalExtensionBrowserId('/Applications/Vivaldi.app')).toBeNull()
    expect(normalizeExternalExtensionBrowserId('')).toBeNull()
    expect(normalizeExternalExtensionBrowserId(null)).toBeNull()
    expect(canonicalExternalBrowserName('vivaldi')).toBe('Vivaldi')
    expect(canonicalExternalBrowserName('chrome-canary')).toBe('Google Chrome Canary')
  })

  it('宿主识别的已知 browserId 优先覆盖旧版扩展泛化错报的 Google Chrome', () => {
    expect(
      resolveExtensionBrowserIdentity({
        hostBrowserId: 'vivaldi',
        reportedBrowserName: 'Google Chrome',
      }),
    ).toEqual({
      browserId: 'vivaldi',
      browserName: 'Vivaldi',
    })

    expect(
      resolveExtensionBrowserIdentity({
        hostBrowserId: 'arc',
        reportedBrowserName: 'Google Chrome',
      }),
    ).toEqual({
      browserId: 'arc',
      browserName: 'Arc',
    })

    expect(
      resolveExtensionBrowserIdentity({
        hostBrowserId: 'dia',
        reportedBrowserName: 'Google Chrome',
      }),
    ).toEqual({
      browserId: 'dia',
      browserName: 'Dia',
    })

    expect(
      resolveExtensionBrowserIdentity({
        hostBrowserId: 'chrome-beta',
        reportedBrowserId: 'chrome',
        reportedBrowserName: 'Google Chrome',
      }),
    ).toEqual({
      browserId: 'chrome-beta',
      browserName: 'Google Chrome Beta',
    })

    expect(
      resolveExtensionBrowserIdentity({
        hostBrowserId: 'opera',
        reportedBrowserName: 'Google Chrome',
      }),
    ).toEqual({
      browserId: 'opera',
      browserName: 'Opera',
    })
  })

  it('宿主明确识别为 unknown 时避免误标 Google Chrome，并保留扩展非泛化品牌', () => {
    expect(
      resolveExtensionBrowserIdentity({
        hostBrowserId: 'unknown',
        reportedBrowserName: 'Google Chrome',
      }),
    ).toEqual({
      browserId: 'unknown',
      browserName: 'Chromium',
    })

    expect(
      resolveExtensionBrowserIdentity({
        hostBrowserId: 'unknown',
        reportedBrowserName: 'Chrome',
      }),
    ).toEqual({
      browserId: 'unknown',
      browserName: 'Chromium',
    })

    // 若扩展自报非泛化品牌名，保留显示名且不将其误归为 chrome/chromium。
    expect(
      resolveExtensionBrowserIdentity({
        hostBrowserId: 'unknown',
        reportedBrowserName: 'Yandex Browser',
      }),
    ).toEqual({
      browserId: 'unknown',
      browserName: 'Yandex Browser',
    })

    expect(
      resolveExtensionBrowserIdentity({
        hostBrowserId: 'unknown',
        reportedBrowserId: 'opera',
        reportedBrowserName: 'Opera',
      }),
    ).toEqual({
      browserId: 'opera',
      browserName: 'Opera',
    })
  })

  it('无 hostBrowserId 时向后兼容旧版宿主，并按名称或扩展 browserId 推断', () => {
    expect(
      resolveExtensionBrowserIdentity({
        reportedBrowserName: 'Microsoft Edge',
      }),
    ).toEqual({
      browserId: 'edge',
      browserName: 'Microsoft Edge',
    })

    expect(
      resolveExtensionBrowserIdentity({
        reportedBrowserId: 'vivaldi',
        reportedBrowserName: 'Google Chrome',
      }),
    ).toEqual({
      browserId: 'vivaldi',
      browserName: 'Vivaldi',
    })

    expect(inferExternalBrowserIdFromName('SearchBrowser')).toBeNull()
    expect(inferExternalBrowserIdFromName('MediaBrowser')).toBeNull()
    expect(inferExternalBrowserIdFromName('Obsidian')).toBeNull()
    expect(inferExternalBrowserIdFromName('Arc')).toBe('arc')
    expect(inferExternalBrowserIdFromName('Dia')).toBe('dia')
    expect(inferExternalBrowserIdFromName('Google Chrome Beta')).toBe('chrome-beta')
    expect(inferExternalBrowserIdFromName('Google Chrome')).toBe('chrome')
    expect(isGenericChromeBrowserName('Google Chrome')).toBe(true)
    expect(isGenericChromeBrowserName('Vivaldi')).toBe(false)
  })

  it('已安装列表去重优先使用结构化 browserId，支持多 Profile 且不误吞未知浏览器', () => {
    const installed = [
      detected('chrome', 'Google Chrome', true),
      detected('chrome-beta', 'Google Chrome Beta', true),
      detected('dia', 'Dia', true),
      detected('vivaldi', 'Vivaldi', true),
      detected('chromium', 'Chromium', true),
      detected('edge', 'Microsoft Edge', false),
    ]

    // 单个或多个 Vivaldi Profile 连接时，均仅隐藏下方 Vivaldi「未连接」行，保留未连接的 Chrome / Beta / Dia / Chromium。
    const remainingAfterVivaldi = filterRemainingInstalledBrowsers(
      installed,
      [
        { browserId: 'vivaldi', browserName: 'Vivaldi' },
        { browserId: 'vivaldi', browserName: 'Vivaldi' },
      ],
      true,
    )
    expect(remainingAfterVivaldi.map((b) => b.id)).toEqual([
      'chrome',
      'chrome-beta',
      'dia',
      'chromium',
    ])

    // 多个 Dia Profile 连接时仅隐藏 Dia「未连接」行，不影响其他浏览器。
    const remainingAfterDia = filterRemainingInstalledBrowsers(
      installed,
      [
        { browserId: 'dia', browserName: 'Dia' },
        { browserId: 'dia', browserName: 'Dia' },
      ],
      true,
    )
    expect(remainingAfterDia.map((b) => b.id)).toEqual([
      'chrome',
      'chrome-beta',
      'vivaldi',
      'chromium',
    ])

    // 未知浏览器（browserId: 'unknown', browserName: 'Chromium'）不会错误去重已安装的 Chromium 或 Chrome。
    const remainingAfterUnknown = filterRemainingInstalledBrowsers(
      installed,
      [{ browserId: 'unknown', browserName: 'Chromium' }],
      true,
    )
    expect(remainingAfterUnknown.map((b) => b.id)).toEqual([
      'chrome',
      'chrome-beta',
      'dia',
      'vivaldi',
      'chromium',
    ])

    // 旧版无结构化 browserId 的实例继续回退名称匹配。
    expect(
      extensionInstanceMatchesBrowser({ browserName: 'Google Chrome Beta' }, 'chrome-beta'),
    ).toBe(true)
    expect(extensionInstanceMatchesBrowser({ browserName: 'Google Chrome Beta' }, 'chrome')).toBe(
      false,
    )

    // autoconnect 模式下不按扩展实例去重。
    const remainingAutoconnect = filterRemainingInstalledBrowsers(
      installed,
      [{ browserId: 'vivaldi', browserName: 'Vivaldi' }],
      false,
    )
    expect(remainingAutoconnect.map((b) => b.id)).toEqual([
      'chrome',
      'chrome-beta',
      'dia',
      'vivaldi',
      'chromium',
    ])
  })
})

describe('browser and proxy settings translations', () => {
  it('browser.json 的 viewport.disabledAgent 在 en 与 zh-CN 中非空且 {{agent}} 占位符对齐', () => {
    const placeholdersOf = (text: string) =>
      [...new Set([...text.matchAll(/\{\{\s*([A-Za-z0-9_.-]+)\s*\}\}/g)].map((m) => m[1]!))].sort()

    expect(enBrowser.viewport.disabledAgent.trim().length).toBeGreaterThan(0)
    expect(zhBrowser.viewport.disabledAgent.trim().length).toBeGreaterThan(0)
    expect(placeholdersOf(enBrowser.viewport.disabledAgent)).toEqual(['agent'])
    expect(placeholdersOf(zhBrowser.viewport.disabledAgent)).toEqual(['agent'])
    expect(Object.keys(zhBrowser.viewport).sort()).toEqual(Object.keys(enBrowser.viewport).sort())
  })

  it('settings.json 的浏览器独立代理与高级代理联动文案在 en 与 zh-CN 中完整对齐 (#4579)', () => {
    expect(Object.keys(zhSettings.browser.proxy).sort()).toEqual(
      Object.keys(enSettings.browser.proxy).sort(),
    )
    expect(Object.keys(zhSettings.advanced.proxy).sort()).toEqual(
      Object.keys(enSettings.advanced.proxy).sort(),
    )
    expect(Object.keys(zhSettings.advanced.proxy.applyToBrowser).sort()).toEqual(
      Object.keys(enSettings.advanced.proxy.applyToBrowser).sort(),
    )
    for (const locale of [enSettings, zhSettings]) {
      expect(locale.browser.groups.network.trim().length).toBeGreaterThan(0)
      expect(locale.browser.proxy.catalogDescription).toContain('follow')
      expect(locale.browser.proxy.catalogDescription).toContain('direct')
      expect(locale.browser.proxy.followGlobalCustomNote).toContain('{{url}}')
      expect(locale.browser.proxy.followGlobalCustomNote).toContain('<link>')
      expect(locale.browser.proxy.followSystemNote).toContain('<link>')
      expect(locale.advanced.proxy.applyToBrowser.description).toContain('<link>')
      expect(locale.advanced.proxy.applyToBrowser.overriddenDirect).toContain('<link>')
      expect(locale.advanced.proxy.applyToBrowser.overriddenCustom).toContain('{{url}}')
      expect(locale.advanced.proxy.applyToBrowser.overriddenCustom).toContain('<link>')
      expect(locale.advanced.proxy.browserFollowNote).toContain('<link>')
      expect(locale.advanced.proxy.browserOverriddenDirectNote).toContain('<link>')
      expect(locale.advanced.proxy.browserOverriddenCustomNote).toContain('{{url}}')
      expect(locale.advanced.proxy.browserOverriddenCustomNote).toContain('<link>')
      expect(locale.agentSettings.warning.browserProxy.trim().length).toBeGreaterThan(0)
    }
  })

  it('keeps New session side-panel empty and unavailable copy aligned in en and zh-CN (#5047)', () => {
    expect(Object.keys(zhShell.surfaces.list.off).sort()).toEqual(
      Object.keys(enShell.surfaces.list.off).sort(),
    )
    expect(Object.keys(zhShell.surfaces.unavailable).sort()).toEqual(
      Object.keys(enShell.surfaces.unavailable).sort(),
    )
    expect(Object.keys(zhArtifacts.sideList.empty).sort()).toEqual(
      Object.keys(enArtifacts.sideList.empty).sort(),
    )
    for (const locale of [enShell, zhShell]) {
      expect(locale.surfaces.list.off.noProject.trim().length).toBeGreaterThan(0)
      expect(locale.surfaces.unavailable.noProjectTitle.trim().length).toBeGreaterThan(0)
      expect(locale.surfaces.unavailable.noProjectText.trim().length).toBeGreaterThan(0)
      expect(locale.surfaces.unavailable.firstMessageTitle.trim().length).toBeGreaterThan(0)
      expect(locale.surfaces.unavailable.firstMessageText.trim().length).toBeGreaterThan(0)
    }
    for (const locale of [enArtifacts, zhArtifacts]) {
      expect(locale.sideList.empty.noSession.title.trim().length).toBeGreaterThan(0)
      expect(locale.sideList.empty.noSession.body.trim().length).toBeGreaterThan(0)
      expect(locale.sideList.empty.noProject.title.trim().length).toBeGreaterThan(0)
      expect(locale.sideList.empty.noProject.body.trim().length).toBeGreaterThan(0)
    }
  })
})

describe('classifyExternalChromeError (#4212)', () => {
  it('classifies common Chrome direct-connection errors into stable locale keys', () => {
    expect(
      classifyExternalChromeError(
        'External Chrome is not connected. Open Chrome 144+, enable remote debugging at chrome://inspect/#remote-debugging, or switch this session back to Oinas built-in browser.',
      ),
    ).toBe('notConnected')
    expect(classifyExternalChromeError('External Chrome is not connected.')).toBe('notConnected')
    expect(
      classifyExternalChromeError(
        'Timed out waiting for Chrome remote debugging authorization. Click Allow in Chrome and try again.',
      ),
    ).toBe('authTimeout')
    expect(
      classifyExternalChromeError('Chrome closed the remote debugging connection (code 1006).'),
    ).toBe('connectionClosed')
    expect(classifyExternalChromeError('External Chrome connection closed: closed (1006)')).toBe(
      'connectionClosed',
    )
    expect(
      classifyExternalChromeError(
        'Could not connect to Chrome remote debugging: Unexpected server response: 403',
      ),
    ).toBe('connectionClosed')
    expect(
      classifyExternalChromeError(
        'Could not connect to Chrome remote debugging: connect ECONNREFUSED 127.0.0.1:9222',
      ),
    ).toBe('connectFailed')
    expect(
      classifyExternalChromeError('CDP command Browser.getVersion timed out after 20000 ms.'),
    ).toBe('timeout')
    expect(classifyExternalChromeError('CDP error -32601')).toBe('protocolError')
    expect(classifyExternalChromeError('Unexpected custom failure')).toBeNull()
    expect(classifyExternalChromeError('')).toBeNull()
    expect(classifyExternalChromeError('   ')).toBeNull()
    expect(classifyExternalChromeError(null)).toBeNull()
    expect(classifyExternalChromeError(undefined)).toBeNull()
  })

  it('keeps browser.engine.errors aligned in en and zh-CN settings catalogs', () => {
    const expectedKeys = [...EXTERNAL_CHROME_ERROR_CODES, 'unknown'].sort()
    expect(Object.keys(enSettings.browser.engine.errors).sort()).toEqual(expectedKeys)
    expect(Object.keys(zhSettings.browser.engine.errors).sort()).toEqual(expectedKeys)
    for (const locale of [enSettings, zhSettings]) {
      for (const code of EXTERNAL_CHROME_ERROR_CODES) {
        expect(locale.browser.engine.errors[code].trim().length).toBeGreaterThan(0)
      }
      expect(locale.browser.engine.errors.unknown).toContain('{{detail}}')
    }
  })
})

describe('browser dialog and certificate translations', () => {
  it('defines matching en/zh-CN dialog locales (#7241)', () => {
    const enKeys = Object.keys(enBrowser.dialog).sort()
    const zhKeys = Object.keys(zhBrowser.dialog).sort()
    expect(enKeys).toEqual(zhKeys)
    for (const key of enKeys) {
      expect((enBrowser.dialog as Record<string, string>)[key]!.trim().length).toBeGreaterThan(0)
      expect((zhBrowser.dialog as Record<string, string>)[key]!.trim().length).toBeGreaterThan(0)
    }
  })

  it('defines aligned en and zh-CN copy for certificate exceptions and HTTP fallback (#3536)', () => {
    const placeholdersOf = (text: string) =>
      [...new Set([...text.matchAll(/\{\{\s*([A-Za-z0-9_.-]+)\s*\}\}/g)].map((m) => m[1]!))].sort()

    expect(Object.keys(zhBrowser.notice).sort()).toEqual(Object.keys(enBrowser.notice).sort())
    expect(enBrowser.notice.openWithHttp.trim().length).toBeGreaterThan(0)
    expect(zhBrowser.notice.openWithHttp.trim().length).toBeGreaterThan(0)

    const enCertKeys = Object.keys(enBrowser.cert).sort()
    const zhCertKeys = Object.keys(zhBrowser.cert).sort()
    expect(zhCertKeys).toEqual(enCertKeys)
    for (const key of enCertKeys) {
      const enVal = (enBrowser.cert as Record<string, string>)[key]!
      const zhVal = (zhBrowser.cert as Record<string, string>)[key]!
      expect(enVal.trim().length).toBeGreaterThan(0)
      expect(zhVal.trim().length).toBeGreaterThan(0)
      expect(placeholdersOf(zhVal), key).toEqual(placeholdersOf(enVal))
    }
  })
})
