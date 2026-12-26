// Run alone with `node native/desktop/preview/live-market-views-frame.test.mjs`.
import assert from 'node:assert/strict'
import console from 'node:console'
import path from 'node:path'

async function run() {
  const { runnerImport } = await import('vite')
  const { module } = await runnerImport(
    path.join(import.meta.dirname, 'live-market-views-frame.ts'),
    {
      resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
      logLevel: 'silent',
    },
  )
  const { buildPluginFrameWindow, PLUGIN_FRAME_WINDOW_MAX_BYTES } = module

  // 1. Reload button sends host `{ t: 'reload' }` instead of replaying stale INNER_DOC locally,
  //    and shell handles `reloadFailed` + `trouble` + localized stopped messages.
  const builtEn = buildPluginFrameWindow({
    html: '<main><button id="go">Ping</button></main>',
    pluginTitle: 'Demo Plugin',
    viewTitle: 'Dashboard',
    view: 'dash',
    params: { tab: 'a' },
    locale: 'en',
    theme: 'light',
  })
  const parentHead = builtEn.document.split('</head>')[0]
  assert.ok(parentHead.includes('--text-primary:#383838'))
  assert.ok(parentHead.includes('--font-mono:&quot;JetBrains Mono&quot;'))
  assert.ok(parentHead.includes("script-src 'unsafe-inline' data:;"))
  assert.ok(parentHead.includes("connect-src 'none'"))
  assert.match(builtEn.frameId, /^[0-9a-f]{32}$/)
  assert.match(builtEn.bridgeToken, /^[0-9a-f]{64}$/)
  assert.ok(builtEn.document.includes("sendHost({t:'reload'})"))
  assert.ok(
    !builtEn.document.includes("btnReload.addEventListener('click',function(){mountFrame();})"),
  )
  assert.ok(builtEn.document.includes("told.t==='reloadFailed'"))
  assert.ok(builtEn.document.includes("told.t==='trouble'"))
  assert.ok(builtEn.document.includes('Click Reload to try again.'))

  const builtZh = buildPluginFrameWindow({
    html: '<p>你好</p>',
    pluginTitle: '演示插件',
    viewTitle: '仪表盘',
    view: 'dash',
    params: {},
    locale: 'zh-CN',
    theme: 'dark',
    fit: true,
  })
  assert.ok(builtZh.document.includes('正在重新加载…'))
  assert.ok(builtZh.document.includes('点击“重新加载”重试。'))
  assert.ok(builtZh.document.includes('var FIT_MODE=true;'))
  assert.ok(builtZh.document.includes('--bg-sidebar:#0e0e10'))
  assert.ok(builtZh.document.includes('--bg-selected:rgb(255 255 255 / 8%)'))
  assert.ok(builtZh.document.includes('ResizeObserver'))

  // 2. Large >= 3.5 MiB plugin HTML builds cleanly without hitting the old 2 MiB NavigateToString limit,
  //    while > 8 MiB raw plugin HTML is still rejected per PLUGIN_FRAME_LIMITS.html.
  const largeHtml = `<div>${'A'.repeat(3_500_000)}</div>`
  const builtLarge = buildPluginFrameWindow({
    html: largeHtml,
    pluginTitle: 'Large Plugin',
    viewTitle: 'Big View',
    view: 'big',
    params: {},
    locale: 'en',
    theme: 'light',
  })
  assert.ok(builtLarge.document.length > 3_500_000)
  assert.ok(builtLarge.document.length <= PLUGIN_FRAME_WINDOW_MAX_BYTES)

  assert.throws(
    () =>
      buildPluginFrameWindow({
        html: 'B'.repeat(8 * 1024 * 1024 + 1),
        pluginTitle: 'Too Large',
        viewTitle: 'Overflow',
        view: 'big',
        params: {},
        locale: 'en',
        theme: 'light',
      }),
    { name: 'PreviewError', code: 'text_too_long' },
  )

  console.log('Live market views frame checks passed.')
}

await run()
