// Self-contained full-page HTML views served by the local MCP OAuth loopback callback
// (`http://127.0.0.1:<port>/callback`). Zero external requests, strict CSP with a per-response
// nonce, automatic light/dark Snowfield palette, and immediate URL query stripping.

import { randomBytes } from 'node:crypto'
import { currentLocale, t } from '../i18n'

export type OAuthLandingKind = 'success' | 'cancelled' | 'failed' | 'expired'

export interface OAuthLandingOptions {
  kind: OAuthLandingKind
  /** Display name of the MCP server, e.g. "Notion". */
  serverTitle?: string
  /** Hostname of the MCP server endpoint, e.g. "mcp.notion.com". */
  serverHost?: string
  /** Optional sanitized technical detail shown for failed callbacks. */
  detail?: string
}

export interface OAuthLandingResponse {
  html: string
  headers: Record<string, string>
}

// Oinas's obsidian geometric ram emblem (same geometry as tools/brand/oinas.mjs, kept
// self-contained so both the desktop host and headless daemon render identically offline).
const FOX_SVG =
  '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100">' +
  '<defs>' +
  '<linearGradient id="bg" x1="50" y1="0" x2="50" y2="100" gradientUnits="userSpaceOnUse"><stop offset="0" stop-color="#272526"/><stop offset=".48" stop-color="#1A1818"/><stop offset="1" stop-color="#121011"/></linearGradient>' +
  '<linearGradient id="rb" x1="50" y1="22" x2="50" y2="82" gradientUnits="userSpaceOnUse"><stop offset="0" stop-color="#FFFFFF"/><stop offset="1" stop-color="#F2F4F7"/></linearGradient>' +
  '<linearGradient id="bl" x1="30" y1="32.5" x2="12" y2="53" gradientUnits="userSpaceOnUse"><stop offset="0" stop-color="#C8CDD6"/><stop offset=".6" stop-color="#E4E7EC"/><stop offset="1" stop-color="#FFFFFF" stop-opacity="0"/></linearGradient>' +
  '<linearGradient id="br" x1="70" y1="32.5" x2="88" y2="53" gradientUnits="userSpaceOnUse"><stop offset="0" stop-color="#C8CDD6"/><stop offset=".6" stop-color="#E4E7EC"/><stop offset="1" stop-color="#FFFFFF" stop-opacity="0"/></linearGradient>' +
  '</defs>' +
  '<rect x="1.5" y="1.5" width="97" height="97" rx="22" fill="url(#bg)" stroke="rgba(255,255,255,0.14)" stroke-width="1.6"/>' +
  '<g>' +
  '<path d="M50 38.6C48.2 38.6 46.8 34.4 43.8 29.8 39.6 24.4 34.4 22 28 22 14.6 22 7.2 32.8 7.2 46 7.2 58.2 14.2 65.4 23 65.4 27.6 65.4 30.8 62.6 31.6 58.8 29.6 60 27.8 60.5 26.4 60.4 19.8 60 15.6 55.2 15.6 48.6 15.6 41.8 20.6 37.6 26.6 37.6 32.2 37.6 36.2 41.8 37.2 49L36.4 52.2 47.4 78.8C48.2 81 49 81.8 50 81.8 51 81.8 51.8 81 52.6 78.8L63.6 52.2 62.8 49C63.8 41.8 67.8 37.6 73.4 37.6 79.4 37.6 84.4 41.8 84.4 48.6 84.4 55.2 80.2 60 73.6 60.4 72.2 60.5 70.4 60 68.4 58.8 69.2 62.6 72.4 65.4 77 65.4 85.8 65.4 92.8 58.2 92.8 46 92.8 32.8 85.4 22 72 22 65.6 22 60.4 24.4 56.2 29.8 53.2 34.4 51.8 38.6 50 38.6Z" fill="url(#rb)"/>' +
  '<path d="M11.4 54C10.2 41.8 18 32.3 29.8 32.3L33.8 41.6C31.6 38.8 29.2 37.6 26.6 37.6 20.6 37.6 15.6 41.8 15.6 48.6 15.6 52 16.8 54.8 18.6 57 14.4 56.6 11.8 55.4 11.4 54Z" fill="url(#bl)"/>' +
  '<path d="M88.6 54C89.8 41.8 82 32.3 70.2 32.3L66.2 41.6C68.4 38.8 70.8 37.6 73.4 37.6 79.4 37.6 84.4 41.8 84.4 48.6 84.4 52 83.2 54.8 81.4 57 85.6 56.6 88.2 55.4 88.6 54Z" fill="url(#br)"/>' +
  '<path d="M29.8 32.3L42.4 45.2 37.2 49C36.6 45.8 35.4 43.4 33.8 41.6Z" fill="#C4C9D2"/>' +
  '<path d="M70.2 32.3L57.6 45.2 62.8 49C63.4 45.8 64.6 43.4 66.2 41.6Z" fill="#C4C9D2"/>' +
  '<path d="M37.2 49L42.8 55.6 48.4 80.2 47.4 78.8 36.4 52.2Z" fill="#CFD4DC"/>' +
  '<path d="M62.8 49L57.2 55.6 51.6 80.2 52.6 78.8 63.6 52.2Z" fill="#CFD4DC"/>' +
  '<path d="M25.4 53.6C27 55.8 27.2 58.2 26.4 60.4 28 60.5 29.8 60 31.6 58.8 30.8 56.2 28.4 54.4 25.4 53.6Z" fill="#FA5615"/>' +
  '<path d="M74.6 53.6C73 55.8 72.8 58.2 73.6 60.4 72 60.5 70.2 60 68.4 58.8 69.2 56.2 71.6 54.4 74.6 53.6Z" fill="#FA5615"/>' +
  '</g></svg>'

const FOX_DATA_URI = `data:image/svg+xml;base64,${Buffer.from(FOX_SVG, 'utf8').toString('base64')}`

const NINE_LIT: Record<OAuthLandingKind, readonly number[]> = {
  // Checkmark pattern matching Kettu's NineDots `done`
  success: [2, 3, 5, 7],
  // Cross pattern matching Kettu's NineDots `cancel` / `error`
  cancelled: [0, 2, 4, 6, 8],
  failed: [0, 2, 4, 6, 8],
  // Vertical bar pattern for expired/attention
  expired: [1, 4],
}

export function escapeHtml(value: string): string {
  return value
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&#39;')
}

function nineDotsSvg(kind: OAuthLandingKind): string {
  const lit = new Set(NINE_LIT[kind])
  const circles = Array.from({ length: 9 }, (_, i) => {
    const cx = 2 + (i % 3) * 4
    const cy = 2 + Math.floor(i / 3) * 4
    return `<circle cx="${cx}" cy="${cy}" r="1.4"${lit.has(i) ? ' data-lit=""' : ''}/>`
  }).join('')
  return `<svg class="k-nine" data-mode="${kind}" viewBox="0 0 12 12" width="30" height="30" aria-hidden="true">${circles}</svg>`
}

const STYLE = `
:root{
  color-scheme:light dark;
  --snow-bg:linear-gradient(180deg,#dde7f4 0%,#ecf2fa 38%,#f8fafd 72%,#ffffff 100%);
  --snow-glow:radial-gradient(760px 360px at 50% -40px,rgba(60,133,233,.13),transparent 72%);
  --snow-dots:radial-gradient(rgba(255,255,255,.9) 1px,transparent 1.2px);
  --bezel-rim:rgba(20,26,51,.04);
  --bezel-line:rgba(20,26,51,.075);
  --bezel-card:#ffffff;
  --bezel-shadow:0 1px 2px rgba(20,26,51,.05),0 0 0 .5px rgba(20,26,51,.08);
  --border:rgba(0,0,0,.09);
  --border-subtle:rgba(0,0,0,.06);
  --border-strong:rgba(0,0,0,.16);
  --ink:#14171f;
  --text:#343842;
  --muted:#5d6370;
  --faint:#7b8190;
  --fox:#fa5615;
  --blue-bg:rgba(60,133,233,.11);
  --blue-bg-hover:rgba(60,133,233,.17);
  --blue-ink:#1759b8;
  --blue-ring:rgba(60,133,233,.3);
  --success:#237a52;
  --success-bg:rgba(35,122,82,.09);
  --success-border:rgba(35,122,82,.22);
  --attention:#c2410c;
  --attention-bg:rgba(250,86,21,.09);
  --attention-border:rgba(194,65,12,.2);
  --danger:#b43228;
  --danger-bg:rgba(180,50,40,.085);
  --danger-border:rgba(180,50,40,.2);
  --hover:rgba(15,23,42,.04);
  --font:-apple-system,BlinkMacSystemFont,"SF Pro Display","SF Pro Text","Segoe UI","PingFang SC","Hiragino Sans GB","Microsoft YaHei",sans-serif;
  --mono:"JetBrains Mono",ui-monospace,SFMono-Regular,Menlo,Monaco,Consolas,monospace;
}
@media (prefers-color-scheme:dark){
  :root{
    --snow-bg:linear-gradient(180deg,#0b1024 0%,#111834 40%,#13151c 76%,#141416 100%);
    --snow-glow:radial-gradient(760px 360px at 50% -40px,rgba(77,141,255,.16),transparent 72%);
    --snow-dots:radial-gradient(rgba(255,255,255,.2) 1px,transparent 1.2px);
    --bezel-rim:rgba(255,255,255,.035);
    --bezel-line:rgba(255,255,255,.09);
    --bezel-card:#1a1b22;
    --bezel-shadow:0 1px 2px rgba(0,0,0,.45),0 0 0 .5px rgba(255,255,255,.09);
    --border:rgba(255,255,255,.1);
    --border-subtle:rgba(255,255,255,.07);
    --border-strong:rgba(255,255,255,.16);
    --ink:rgba(255,255,255,.93);
    --text:rgba(255,255,255,.8);
    --muted:rgba(255,255,255,.56);
    --faint:rgba(255,255,255,.4);
    --blue-bg:rgba(77,141,255,.18);
    --blue-bg-hover:rgba(77,141,255,.26);
    --blue-ink:#92beff;
    --blue-ring:rgba(77,141,255,.36);
    --success:#3fbf86;
    --success-bg:rgba(63,191,134,.13);
    --success-border:rgba(63,191,134,.26);
    --attention:#f29d63;
    --attention-bg:rgba(250,86,21,.15);
    --attention-border:rgba(242,157,99,.28);
    --danger:#f87171;
    --danger-bg:rgba(248,113,113,.14);
    --danger-border:rgba(248,113,113,.28);
    --hover:rgba(255,255,255,.06);
  }
}
*,*::before,*::after{box-sizing:border-box}
html,body{margin:0;padding:0;min-height:100%}
body{
  min-height:100dvh;
  display:grid;
  grid-template-rows:auto 1fr auto;
  background:var(--snow-bg);
  color:var(--text);
  font:14.5px/1.6 var(--font);
  -webkit-font-smoothing:antialiased;
  position:relative;
  overflow-x:hidden;
}
body::before{content:"";position:fixed;inset:0;background:var(--snow-glow);pointer-events:none}
body::after{
  content:"";position:fixed;inset:0;background-image:var(--snow-dots);background-size:46px 46px;
  opacity:.55;-webkit-mask-image:linear-gradient(180deg,rgba(0,0,0,.65) 0%,transparent 65%);
  mask-image:linear-gradient(180deg,rgba(0,0,0,.65) 0%,transparent 65%);pointer-events:none;
}
header,main,footer{position:relative;z-index:2}
header{
  width:min(880px,100% - 48px);margin:0 auto;height:68px;
  display:flex;align-items:center;justify-content:space-between;gap:12px;
}
.brand{display:inline-flex;align-items:center;gap:9px;font-size:16.5px;font-weight:650;letter-spacing:-.02em;color:var(--ink)}
.brand img{width:26px;height:26px;display:block}
.pill{
  display:inline-flex;align-items:center;gap:6px;height:24px;padding:0 10px;border-radius:999px;
  font-size:12px;font-weight:500;border:1px solid var(--border);background:var(--bezel-card);color:var(--muted);white-space:nowrap;
}
.pill.success{background:var(--success-bg);border-color:var(--success-border);color:var(--success)}
.pill.failed{background:var(--danger-bg);border-color:var(--danger-border);color:var(--danger)}
.pill.expired{background:var(--attention-bg);border-color:var(--attention-border);color:var(--attention)}
main{display:grid;place-items:center;padding:16px 24px 36px}
.col{width:min(472px,100%);display:flex;flex-direction:column;gap:22px}
.head{display:flex;flex-direction:column;align-items:flex-start;gap:12px}
.status-row{display:flex;align-items:center;gap:12px;flex-wrap:wrap}
.svc{
  display:inline-flex;align-items:center;gap:6px;height:26px;padding:0 11px;border-radius:999px;
  background:var(--bezel-card);box-shadow:var(--bezel-shadow);font-size:12.5px;font-weight:500;color:var(--ink);
}
.svc span.host{font-family:var(--mono);font-size:11.5px;font-weight:400;color:var(--faint)}
h1{margin:0;font-size:28px;font-weight:620;line-height:1.22;letter-spacing:-.028em;color:var(--ink);text-wrap:balance}
p.lede{margin:0;font-size:14.5px;line-height:1.65;color:var(--muted);text-wrap:pretty}
.k-nine{display:block;flex:none}
.k-nine circle{fill:currentColor;opacity:.16}
.k-nine circle[data-lit]{opacity:1}
.k-nine[data-mode="success"]{color:var(--success)}
.k-nine[data-mode="cancelled"]{color:var(--faint)}
.k-nine[data-mode="failed"]{color:var(--danger)}
.k-nine[data-mode="expired"]{color:var(--fox)}
.bezel{padding:5px;border-radius:19px;background:var(--bezel-rim);box-shadow:inset 0 0 0 1px var(--bezel-line)}
.bezel-in{border-radius:14px;background:var(--bezel-card);box-shadow:var(--bezel-shadow);overflow:hidden}
dl.facts{margin:0;display:grid}
dl.facts>div{display:grid;grid-template-columns:108px minmax(0,1fr);gap:12px;align-items:center;padding:11px 16px;font-size:13.5px}
dl.facts>div+div{box-shadow:inset 0 1px 0 var(--border-subtle)}
dl.facts dt{color:var(--faint);font-weight:450}
dl.facts dd{margin:0;color:var(--ink);font-weight:500;min-width:0;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}
dl.facts dd.mono{font-family:var(--mono);font-size:12.5px;font-weight:450}
dl.facts dd.warn{color:var(--attention)}
.detail{padding:12px 15px;font:12px/1.55 var(--mono);color:var(--muted);word-break:break-word}
.actions{display:flex;align-items:center;gap:10px;flex-wrap:wrap}
button.btn{
  display:inline-flex;align-items:center;justify-content:center;gap:6px;height:38px;padding:0 16px;
  border-radius:9px;border:1px solid transparent;font:500 13.5px/1 var(--font);cursor:pointer;
  transition:background-color 140ms ease,border-color 140ms ease,color 140ms ease;white-space:nowrap;
}
button.btn:focus-visible{outline:2px solid var(--blue-ring);outline-offset:2px}
button.btn.primary{background:var(--blue-bg);color:var(--blue-ink)}
button.btn.primary:hover{background:var(--blue-bg-hover)}
button.btn.secondary{background:var(--bezel-card);border-color:var(--border);color:var(--ink)}
button.btn.secondary:hover{background:var(--hover);border-color:var(--border-strong)}
button.btn.ghost{background:transparent;color:var(--muted)}
button.btn.ghost:hover{background:var(--hover);color:var(--ink)}
.shortcut{font-size:12.5px;color:var(--faint)}
.hint{margin:-10px 0 0;font-size:12.5px;color:var(--muted);display:none}
.hint.show{display:block}
footer{
  padding:18px 24px 24px;display:flex;align-items:center;justify-content:center;gap:10px;
  font-size:12px;color:var(--faint);
}
.dot{width:3px;height:3px;border-radius:50%;background:var(--border-strong)}
.mono-foot{font-family:var(--mono)}
@media (max-width:560px){
  header{width:calc(100% - 32px)}
  h1{font-size:24px}
  dl.facts>div{grid-template-columns:1fr;gap:2px}
}
`.trim()

/** Renders a self-contained full-page Snowfield OAuth callback document with strict headers. */
export function renderOAuthLanding(options: OAuthLandingOptions): OAuthLandingResponse {
  const locale = currentLocale().startsWith('zh') ? 'zh-CN' : 'en'
  const nonce = randomBytes(16).toString('base64')
  const name = options.serverTitle?.trim() || ''
  const host = options.serverHost?.trim() || ''
  const detail = options.detail?.trim() ? options.detail.trim().slice(0, 320) : ''

  const serviceChip =
    name || host
      ? `<span class="svc">${escapeHtml(name || host)}${
          name && host && name.toLowerCase() !== host.toLowerCase()
            ? `<span class="host">${escapeHtml(host)}</span>`
            : ''
        }</span>`
      : ''

  let badge = ''
  let pageTitle = ''
  let heading = ''
  let lede = ''
  let bezelBody = ''
  let primaryClose = false

  switch (options.kind) {
    case 'success': {
      badge = t('marketConnect.landing.badgeSuccess')
      pageTitle = name
        ? t('marketConnect.landing.titleSuccessNamed', { name })
        : t('marketConnect.landing.titleSuccess')
      heading = name
        ? t('marketConnect.landing.headingSuccessNamed', { name })
        : t('marketConnect.landing.headingSuccess')
      lede = t('marketConnect.landing.done')
      primaryClose = true
      const rows = [
        name || host
          ? `<div><dt>${escapeHtml(t('marketConnect.landing.factServer'))}</dt><dd>${escapeHtml(
              name && host && name.toLowerCase() !== host.toLowerCase()
                ? `${name} · ${host}`
                : name || host,
            )}</dd></div>`
          : '',
        `<div><dt>${escapeHtml(t('marketConnect.landing.factStorage'))}</dt><dd>${escapeHtml(
          t('marketConnect.landing.factStorageValue'),
        )}</dd></div>`,
        `<div><dt>${escapeHtml(t('marketConnect.landing.factProtocol'))}</dt><dd class="mono">OAuth 2.1 · PKCE S256</dd></div>`,
      ]
        .filter(Boolean)
        .join('')
      bezelBody = `<dl class="facts">${rows}</dl>`
      break
    }
    case 'cancelled': {
      badge = t('marketConnect.landing.badgeCancelled')
      pageTitle = t('marketConnect.landing.titleCancelled')
      heading = name
        ? t('marketConnect.landing.headingCancelledNamed', { name })
        : t('marketConnect.landing.headingCancelled')
      lede = t('marketConnect.landing.cancelled')
      const rows = [
        name || host
          ? `<div><dt>${escapeHtml(t('marketConnect.landing.factServer'))}</dt><dd>${escapeHtml(
              name && host && name.toLowerCase() !== host.toLowerCase()
                ? `${name} · ${host}`
                : name || host,
            )}</dd></div>`
          : '',
        `<div><dt>${escapeHtml(t('marketConnect.landing.factStatus'))}</dt><dd class="mono">access_denied</dd></div>`,
      ]
        .filter(Boolean)
        .join('')
      bezelBody = `<dl class="facts">${rows}</dl>`
      break
    }
    case 'failed': {
      badge = t('marketConnect.landing.badgeFailed')
      pageTitle = t('marketConnect.landing.titleFailed')
      heading = name
        ? t('marketConnect.landing.headingFailedNamed', { name })
        : t('marketConnect.landing.headingFailed')
      lede = t('marketConnect.landing.failed')
      if (detail) {
        bezelBody = `<div class="detail" id="err-detail">${escapeHtml(detail)}</div>`
      }
      break
    }
    case 'expired': {
      badge = t('marketConnect.landing.badgeExpired')
      pageTitle = t('marketConnect.landing.titleExpired')
      heading = t('marketConnect.landing.headingExpired')
      lede = t('marketConnect.landing.expired')
      bezelBody =
        `<dl class="facts">` +
        `<div><dt>${escapeHtml(t('marketConnect.landing.factReason'))}</dt><dd class="warn">${escapeHtml(
          t('marketConnect.landing.expiredReason'),
        )}</dd></div>` +
        `<div><dt>${escapeHtml(t('marketConnect.landing.factNext'))}</dt><dd>${escapeHtml(
          t('marketConnect.landing.expiredNext'),
        )}</dd></div>` +
        `</dl>`
      break
    }
  }

  const copyLabel = escapeHtml(t('marketConnect.landing.copyError'))
  const copiedLabel = escapeHtml(t('marketConnect.landing.copied'))
  const closeLabel = escapeHtml(t('marketConnect.landing.closeTab'))
  const closeHint = escapeHtml(t('marketConnect.landing.closeHint'))
  const shortcutLabel = escapeHtml(t('marketConnect.landing.shortcutHint'))
  const footerNote = escapeHtml(t('marketConnect.landing.footerNote'))

  const script = [
    `try{if(location.search&&history.replaceState){history.replaceState(null,'',location.pathname);}}catch(_){}`,
    `var cb=document.getElementById('close-btn');`,
    `if(cb){cb.addEventListener('click',function(){try{window.close();}catch(_){}setTimeout(function(){var h=document.getElementById('close-hint');if(h)h.classList.add('show');},180);});}`,
    `var cp=document.getElementById('copy-btn');`,
    `if(cp){cp.addEventListener('click',function(){var d=document.getElementById('err-detail');if(!d||!navigator.clipboard)return;navigator.clipboard.writeText(d.textContent||'').then(function(){var old=cp.textContent;cp.textContent=${JSON.stringify(
      t('marketConnect.landing.copied'),
    )};setTimeout(function(){cp.textContent=old;},1600);}).catch(function(){});});}`,
  ].join('')

  const html = [
    `<!doctype html><html lang="${locale}"><head><meta charset="utf-8">`,
    '<meta name="viewport" content="width=device-width,initial-scale=1">',
    '<meta name="color-scheme" content="light dark">',
    '<meta name="robots" content="noindex">',
    `<link rel="icon" type="image/svg+xml" href="${FOX_DATA_URI}">`,
    `<title>${escapeHtml(pageTitle)}</title>`,
    `<style>${STYLE}</style></head><body>`,
    `<header><div class="brand"><img src="${FOX_DATA_URI}" alt=""><span>Oinas</span></div>`,
    `<span class="pill ${options.kind}">${escapeHtml(badge)}</span></header>`,
    `<main><div class="col"><div class="head">`,
    `<div class="status-row">${nineDotsSvg(options.kind)}${serviceChip}</div>`,
    `<h1>${escapeHtml(heading)}</h1>`,
    `<p class="lede">${escapeHtml(lede)}</p>`,
    `</div>`,
    bezelBody ? `<div class="bezel"><div class="bezel-in">${bezelBody}</div></div>` : '',
    `<div class="actions">`,
    `<button type="button" id="close-btn" class="btn ${primaryClose ? 'primary' : 'secondary'}">${closeLabel}</button>`,
    options.kind === 'failed' && detail
      ? `<button type="button" id="copy-btn" class="btn ghost" data-copied="${copiedLabel}">${copyLabel}</button>`
      : '',
    primaryClose ? `<span class="shortcut">${shortcutLabel}</span>` : '',
    `</div>`,
    `<p id="close-hint" class="hint">${closeHint}</p>`,
    `</div></main>`,
    `<footer><span>Oinas</span><span class="dot"></span><span class="mono-foot">127.0.0.1</span><span class="dot"></span><span>${footerNote}</span></footer>`,
    `<script nonce="${nonce}">${script}</script>`,
    '</body></html>',
  ].join('')

  return {
    html,
    headers: {
      'Content-Type': 'text/html; charset=utf-8',
      'Cache-Control': 'no-store',
      Pragma: 'no-cache',
      'Referrer-Policy': 'no-referrer',
      'X-Content-Type-Options': 'nosniff',
      'X-Frame-Options': 'DENY',
      'Content-Security-Policy': `default-src 'none'; style-src 'unsafe-inline'; img-src data:; script-src 'nonce-${nonce}'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'`,
      Connection: 'close',
    },
  }
}
