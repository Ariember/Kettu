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

// Kettu's leaping origami fox mark (same geometry as native/desktop/assets/kettu-fox.svg, kept
// self-contained so both the desktop host and headless daemon render identically offline).
const FOX_SVG =
  '<svg xmlns="http://www.w3.org/2000/svg" viewBox="6 4 88 88">' +
  '<defs>' +
  '<linearGradient id="tol" x1="12" y1="50" x2="24" y2="64" gradientUnits="userSpaceOnUse"><stop offset="0" stop-color="#FFA754"/><stop offset="1" stop-color="#FA7A26"/></linearGradient>' +
  '<linearGradient id="tor" x1="20" y1="53" x2="36" y2="62" gradientUnits="userSpaceOnUse"><stop offset="0" stop-color="#FA5B08"/><stop offset="1" stop-color="#DF3801"/></linearGradient>' +
  '<linearGradient id="twl" x1="14" y1="38" x2="19" y2="52" gradientUnits="userSpaceOnUse"><stop offset="0" stop-color="#FFFFFF"/><stop offset="1" stop-color="#F7F1F0"/></linearGradient>' +
  '<linearGradient id="twr" x1="25" y1="38" x2="22" y2="54" gradientUnits="userSpaceOnUse"><stop offset="0" stop-color="#DBC4BE"/><stop offset="1" stop-color="#F5EEEC"/></linearGradient>' +
  '<linearGradient id="hch" x1="56" y1="43" x2="38" y2="68" gradientUnits="userSpaceOnUse"><stop offset="0" stop-color="#FC6105"/><stop offset="1" stop-color="#FE953D"/></linearGradient>' +
  '<linearGradient id="bly" x1="47" y1="61" x2="66" y2="50" gradientUnits="userSpaceOnUse"><stop offset="0" stop-color="#F7802E"/><stop offset="1" stop-color="#FFB263"/></linearGradient>' +
  '<linearGradient id="trs" x1="65" y1="38" x2="55" y2="53" gradientUnits="userSpaceOnUse"><stop offset="0" stop-color="#EA4002"/><stop offset=".55" stop-color="#FA5904"/><stop offset="1" stop-color="#EB4602"/></linearGradient>' +
  '<linearGradient id="hcr" x1="65" y1="28" x2="81" y2="27" gradientUnits="userSpaceOnUse"><stop offset="0" stop-color="#FA5B05"/><stop offset="1" stop-color="#FE8022"/></linearGradient>' +
  '<linearGradient id="chw" x1="71" y1="35.5" x2="68" y2="51.5" gradientUnits="userSpaceOnUse"><stop offset="0" stop-color="#C8AAA4"/><stop offset=".3" stop-color="#EAE0DF"/><stop offset="1" stop-color="#FFFFFF"/></linearGradient>' +
  '</defs>' +
  '<g>' +
  '<path d="M26.2 49L37.5 56.8 30.6 55.5Z" fill="#FC6E08"/>' +
  '<path d="M11.4 50.6C14.4 56.2 19 61.6 24.4 63.7L18.7 53Z" fill="url(#tol)"/>' +
  '<path d="M18.7 53L24.4 63.7C25.5 64.2 27.6 64 34.4 62.6L37.5 56.8 30.6 55.5Z" fill="url(#tor)"/>' +
  '<path d="M11.4 50.6C12.6 45.2 14.8 40.6 18.2 38.6 22 36.5 26.6 36.4 30.5 36.6 25.1 38.4 20.9 42.8 17.7 52.8Z" fill="url(#twl)" stroke="rgba(229,158,112,0.45)" stroke-width="0.48" stroke-linejoin="round"/>' +
  '<path d="M17.7 52.8C20.9 42.8 25.1 38.4 30.5 36.6 25.5 40.4 24.3 45 26.4 49.2L30.6 55.5Z" fill="url(#twr)" stroke="rgba(229,158,112,0.45)" stroke-width="0.48" stroke-linejoin="round"/>' +
  '<path d="M69.5 48.2L78 42.6 83.2 45 88.6 47.1 83 46.2 78.4 46.8 73.2 50.6Z" fill="#F04E03"/>' +
  '<path d="M78 42.6Q84.8 43.3 88.6 47.1L83.2 45.1Z" fill="#FF8429"/>' +
  '<path d="M68.9 14.5L65.5 23.8 67.8 25.6 69.8 24.6Z" fill="#FA5F0C"/>' +
  '<path d="M68.9 14.5L74.2 25.4 69.8 24.6Z" fill="#F2E9E8" stroke="rgba(229,158,112,0.45)" stroke-width="0.48" stroke-linejoin="round"/>' +
  '<path d="M33.8 70.6L43.8 68 50.6 61 45.4 60.8 36.4 68.2Z" fill="#D53703"/>' +
  '<path d="M24.6 80.5L28 72.1 34.1 70.4Z" fill="#FA5504"/>' +
  '<path d="M28 72.1L29.8 68.5 38 62.6 36.7 68.8 34.1 70.4Z" fill="#FF731C"/>' +
  '<path d="M32.6 66.4L40 51.6 41.2 50 38 62.6Z" fill="#F55102"/>' +
  '<path d="M74 53.7L78.4 53.3 83.1 57.9 78.5 55.2Z" fill="#BD2A01"/>' +
  '<path d="M62.3 56.6L68 49.3 74.4 50.3 78.4 53.6 74.6 53.9Z" fill="#F75B07"/>' +
  '<path d="M74.4 50.3L80.7 52.3Q82.4 55 83.1 57.9L78.2 53.6Z" fill="#FF721D"/>' +
  '<path d="M50.7 55L59.6 42.1 63.6 37.6 67.8 36.8 68 49.3Z" fill="url(#trs)"/>' +
  '<path d="M45.5 62.3L50.7 55 68 49.3 60.6 58.2Z" fill="url(#bly)"/>' +
  '<path d="M41.2 50L59.6 42.1 45.5 62.3 36.7 68.8Z" fill="url(#hch)"/>' +
  '<path d="M73.6 35.6L74.8 34.8 73.4 44.2 70 51.5Z" fill="#DFCBC5" stroke="rgba(229,158,112,0.45)" stroke-width="0.48" stroke-linejoin="round"/>' +
  '<path d="M66.4 37.2L74.4 35.2 70 51.5 69.6 51.8 64.4 44.2Z" fill="url(#chw)" stroke="rgba(229,158,112,0.45)" stroke-width="0.48" stroke-linejoin="round"/>' +
  '<path d="M57.5 17.4L57.1 30.8 60 36.6 67.8 25.5Z" fill="#FA5A08"/>' +
  '<path d="M58.5 18.7L66.9 26 61.8 32.9Z" fill="#F6EEED" stroke="rgba(229,158,112,0.45)" stroke-width="0.48" stroke-linejoin="round"/>' +
  '<path d="M62.5 32.1Q67.2 25 70.2 24.4L77.8 26.8 83.5 26.5 72.6 29.7Z" fill="url(#hcr)"/>' +
  '<path d="M58.8 39.2L62.5 32.1 72.6 29.7 61.2 38.4Z" fill="#F24F04"/>' +
  '<path d="M72.6 29.7L83.5 26.5 82.1 29.2 82 27.6Z" fill="#C42800"/>' +
  '<path d="M61.2 38.4L72.6 29.7 82.1 27.6 82 29.2 73.7 35.7Z" fill="#F4ECEB" stroke="rgba(229,158,112,0.45)" stroke-width="0.48" stroke-linejoin="round"/>' +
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
    `<header><div class="brand"><img src="${FOX_DATA_URI}" alt=""><span>Kettu</span></div>`,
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
    `<footer><span>Kettu</span><span class="dot"></span><span class="mono-foot">127.0.0.1</span><span class="dot"></span><span>${footerNote}</span></footer>`,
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
