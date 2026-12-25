// @ts-check
// Generates uniform dual-theme EN/ZH SVG sponsor cards for README.md and README.zh-CN.md.
// Each drawn card is 260x84 inside a 270x94 canvas (5px transparent outer margin on all sides)
// so adjacent cards always keep clean horizontal and vertical breathing room and 3 cards fit
// cleanly per row inside GitHub's ~830px README column (3x3 9-slot max without shrinking cards).
// A sponsor with a strip gets one across the whole row instead: a wide one and one for phones, the
// same in both themes.
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'

const ROOT = fileURLToPath(new URL('../../', import.meta.url))
const OUT_DIR = join(ROOT, 'assets', 'sponsors')
const CARD_W = 260
const CARD_H = 84
const PAD = 5
const OUTER_W = CARD_W + PAD * 2
const OUTER_H = CARD_H + PAD * 2

/**
 * @typedef {'light' | 'dark'} Theme
 * @typedef {'zh' | 'en'} Locale
 * @typedef {{
 *   slug: string
 *   name: Record<Locale, string>
 *   tag: Record<Locale, string>
 *   line1: Record<Locale, string>
 *   line2: Record<Locale, string>
 *   icon: (idSuffix: string) => string
 * }} SponsorCardSpec
 */

/** @type {readonly SponsorCardSpec[]} */
const SPONSORS = [
  {
    slug: 'yuyu-api',
    name: { zh: '鱼鱼API', en: 'YUYU.API' },
    tag: { zh: '双线 · 内置', en: 'Dual-route' },
    line1: {
      zh: 'Claude / GPT / Gemini 全协议统一 API',
      en: 'Unified Claude, GPT & Gemini API',
    },
    line2: {
      zh: '国内 & CF 双线切换 · 桌面一键预设',
      en: 'China & CF routes · one-click preset',
    },
    icon: () =>
      [
        '  <svg x="12" y="12" width="24" height="24" viewBox="0 0 64 64">',
        '    <rect width="64" height="64" rx="16" fill="#3662e3"/>',
        '    <path d="M17 44L27 18h10l10 26h-8l-2-6H27l-2 6h-8zm12-13h6l-3-9-3 9z" fill="#ffffff"/>',
        '    <path d="M48 18h-7v26h7V18z" fill="#c4d4fb"/>',
        '  </svg>',
      ].join('\n'),
  },
  {
    slug: 'infistar',
    name: { zh: '无限星河AI', en: 'Infistar.cc' },
    tag: { zh: '0.1 折 · 送 ¥5', en: '99% off · ¥5' },
    line1: {
      zh: 'Claude / GPT / Gemini 等 200+ 官方模型',
      en: '200+ official Claude, GPT & Gemini APIs',
    },
    line2: {
      zh: '官方纯血可验真 · 上千线路自动切换',
      en: 'Verifiable · 1,000+ routes · ¥5 credit',
    },
    icon: (idSuffix) =>
      [
        '  <svg x="12" y="12" width="24" height="24" viewBox="0 0 64 64">',
        '    <defs>',
        `      <linearGradient id="infi_${idSuffix}" x1="0%" y1="0%" x2="100%" y2="100%">`,
        '        <stop offset="0%" stop-color="#2e68ff"/>',
        '        <stop offset="52%" stop-color="#5b62fb"/>',
        '        <stop offset="100%" stop-color="#8055ff"/>',
        '      </linearGradient>',
        '    </defs>',
        `    <rect width="64" height="64" rx="16" fill="url(#infi_${idSuffix})"/>`,
        '    <circle cx="32" cy="32" r="11.1" fill="none" stroke="#ffffff" stroke-width="5.2"/>',
        '    <path d="M22.5 26.2A19.5 6.6 0 1 0 41.5 26.2" transform="rotate(-26 32 32)" fill="none" stroke="#ffffff" stroke-width="4.6" stroke-linecap="round"/>',
        '  </svg>',
      ].join('\n'),
  },
]

/** @param {string} value */
function escapeXml(value) {
  return value
    .replaceAll('&', '&amp;')
    .replaceAll('<', '&lt;')
    .replaceAll('>', '&gt;')
    .replaceAll('"', '&quot;')
}

/** @param {string} text */
function estimatePillWidth(text) {
  let width = 0
  for (const ch of text) {
    width += ch.charCodeAt(0) > 127 ? 10.6 : 5.9
  }
  return Math.round(width + 14)
}

/**
 * @param {SponsorCardSpec} sponsor
 * @param {Locale} locale
 * @param {Theme} theme
 */
function renderCardSvg(sponsor, locale, theme) {
  const dark = theme === 'dark'
  const bg = dark ? '#161b22' : '#ffffff'
  const border = dark ? '#30363d' : '#d1d9e0'
  const ink = dark ? '#f0f6fc' : '#1f2328'
  const body = dark ? '#c9d1d9' : '#3d444d'
  const muted = dark ? '#8b949e' : '#59636e'
  const pillBg = dark ? '#1b2d47' : '#edf4fe'
  const pillInk = dark ? '#79b3ff' : '#1b5ec2'
  const arrowInk = dark ? '#6e7681' : '#8c959f'

  const font = fontOf(locale)

  const name = sponsor.name[locale]
  const tag = sponsor.tag[locale]
  const line1 = sponsor.line1[locale]
  const line2 = sponsor.line2[locale]
  const pillW = estimatePillWidth(tag)
  const pillX = CARD_W - 12 - pillW
  const pillCenterX = pillX + pillW / 2
  const arrowX = CARD_W - 20
  const iconMarkup = sponsor
    .icon(`${locale}_${theme}`)
    .split('\n')
    .map((line) => `  ${line}`)
    .join('\n')

  return [
    `<svg xmlns="http://www.w3.org/2000/svg" width="${OUTER_W}" height="${OUTER_H}" viewBox="0 0 ${OUTER_W} ${OUTER_H}" role="img" aria-label="${escapeXml(`${name} — ${line1}`)}">`,
    `  <g transform="translate(${PAD} ${PAD})">`,
    `    <rect x="0.5" y="0.5" width="${CARD_W - 1}" height="${CARD_H - 1}" rx="10" fill="${bg}" stroke="${border}"/>`,
    iconMarkup,
    `    <text x="43" y="24.5" fill="${ink}" font-family="${font}" font-size="13" font-weight="700" dominant-baseline="central">${escapeXml(name)}</text>`,
    `    <rect x="${pillX}" y="14" width="${pillW}" height="20" rx="5" fill="${pillBg}"/>`,
    `    <text x="${pillCenterX}" y="24.5" text-anchor="middle" fill="${pillInk}" font-family="${font}" font-size="10.2" font-weight="600" dominant-baseline="central">${escapeXml(tag)}</text>`,
    `    <text x="12" y="51" fill="${body}" font-family="${font}" font-size="10.9" font-weight="500" dominant-baseline="central">${escapeXml(line1)}</text>`,
    `    <text x="12" y="68" fill="${muted}" font-family="${font}" font-size="10.3" font-weight="400" dominant-baseline="central">${escapeXml(line2)}</text>`,
    `    <path d="M${arrowX} 64 L${arrowX + 4} 68 L${arrowX} 72" fill="none" stroke="${arrowInk}" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>`,
    '  </g>',
    '</svg>',
    '',
  ].join('\n')
}

/**
 * @typedef {{
 *   slug: string
 *   name: string
 *   lockup: string
 *   text: Record<Locale, string>
 *   note: Record<Locale, string>
 *   facts: readonly { value: string, label: Record<Locale, string> }[]
 *   offer: Record<Locale, [string, string]>
 * }} SponsorStripSpec
 */

const PROVIDER_ASSETS = join(ROOT, 'src', 'renderer', 'src', 'assets', 'providers')
/** The strips' night sky, 1404x118. */
const SKY = readFileSync(join(PROVIDER_ASSETS, 'aurora.webp')).toString('base64')

/** @type {readonly SponsorStripSpec[]} */
const STRIPS = [
  {
    slug: 'packycode',
    name: 'PackyCode',
    lockup: 'packycode-lockup.svg',
    text: {
      zh: '一站接入主流大模型，智能容灾切换',
      en: 'Leading models in one place, with automatic failover',
    },
    note: {
      zh: 'Codex、Claude Code 专属高速通道 · 新用户送 $1 体验额度',
      en: 'Fast Codex and Claude Code routes · $1 in free credits',
    },
    facts: [
      { value: '97%', label: { zh: '可用性', en: 'Uptime' } },
      { value: '1:1', label: { zh: '人民币充值', en: 'RMB top-up' } },
    ],
    offer: { zh: ['最高省', '80%'], en: ['Save up to', '80%'] },
  },
]

/** @param {Locale} locale */
const fontOf = (locale) =>
  locale === 'zh'
    ? "-apple-system,BlinkMacSystemFont,'Segoe UI','PingFang SC','Noto Sans CJK SC',Helvetica,Arial,sans-serif"
    : "-apple-system,BlinkMacSystemFont,'Segoe UI',Helvetica,Arial,sans-serif"

/**
 * @param {SponsorStripSpec} sponsor
 * @param {Locale} locale
 * @param {boolean} narrow
 */
function renderStripSvg(sponsor, locale, narrow) {
  const font = fontOf(locale)
  const w = narrow ? 360 : 808
  const h = narrow ? 92 : 68
  const skyW = Math.round((h * 1404) / 118)
  const lockup = readFileSync(join(PROVIDER_ASSETS, sponsor.lockup), 'utf8').trim()
  const lockupH = narrow ? 22 : 24
  const lockupW = Math.round((lockupH * 501) / 116.29)
  const lockupX = narrow ? 16 : 24
  const lockupY = narrow ? 14 : (h - lockupH) / 2
  const ticketW = locale === 'zh' ? 104 : 124
  const ticketX = w - ticketW - (narrow ? 14 : 20)
  const ticketY = narrow ? 12 : (h - 26) / 2
  const textX = narrow ? 16 : lockupX + lockupW + 41
  const lines = narrow ? [57, 76] : [25, 45]
  /** @param {number} x @param {number} y @param {number} size @param {string} body @param {string} [more] */
  const text = (x, y, size, body, more = '') =>
    `    <text x="${x}" y="${y}" fill="#ffffff" font-family="${font}" font-size="${size}" dominant-baseline="central"${more}>${body}</text>`
  const [before, figure] = sponsor.offer[locale]

  return [
    `<svg xmlns="http://www.w3.org/2000/svg" width="${w + PAD * 2}" height="${h + PAD * 2}" viewBox="0 0 ${w + PAD * 2} ${h + PAD * 2}" role="img" aria-label="${escapeXml(`${sponsor.name} — ${sponsor.text[locale]}`)}">`,
    `  <defs><clipPath id="c"><rect width="${w}" height="${h}" rx="10"/></clipPath></defs>`,
    `  <g transform="translate(${PAD} ${PAD})">`,
    '    <g clip-path="url(#c)">',
    `      <rect width="${w}" height="${h}" fill="#04161d"/>`,
    `      <image x="${w - skyW}" width="${skyW}" height="${h}" href="data:image/webp;base64,${SKY}"/>`,
    '    </g>',
    `    ${lockup.replace('<svg ', `<svg x="${lockupX}" y="${lockupY}" width="${lockupW}" height="${lockupH}" `)}`,
    ...(narrow
      ? []
      : [`    <rect x="${textX - 21}" y="16" width="1" height="36" fill="#ffffff" opacity=".2"/>`]),
    text(textX, lines[0], narrow ? 13 : 13.5, escapeXml(sponsor.text[locale])),
    text(textX, lines[1], narrow ? 11.5 : 12, escapeXml(sponsor.note[locale]), ' opacity=".76"'),
    ...(narrow
      ? []
      : sponsor.facts.flatMap((fact, index) => {
          const x = ticketX - 46 - (sponsor.facts.length - 1 - index) * 72
          return [
            text(x, 25, 15, escapeXml(fact.value), ' font-weight="700" text-anchor="middle"'),
            text(x, 45, 11, escapeXml(fact.label[locale]), ' opacity=".9" text-anchor="middle"'),
          ]
        })),
    // A ticket: the notches are cut out of its two sides.
    `    <path transform="translate(${ticketX} ${ticketY})" d="M5 0H${ticketW - 5}a5 5 0 0 1 5 5V9a4 4 0 0 0 0 8v4a5 5 0 0 1-5 5H5a5 5 0 0 1-5-5V17a4 4 0 0 0 0-8V5a5 5 0 0 1 5-5Z" fill="#00cc77"/>`,
    `    <text x="${ticketX + ticketW / 2}" y="${ticketY + 13.5}" text-anchor="middle" fill="#04150d" font-family="${font}" font-size="12.5" font-weight="700" dominant-baseline="central">${escapeXml(before)} <tspan font-size="14.5" font-weight="800">${escapeXml(figure)}</tspan></text>`,
    '  </g>',
    '</svg>',
    '',
  ].join('\n')
}

mkdirSync(OUT_DIR, { recursive: true })

/** @type {readonly Locale[]} */
const LOCALES = ['zh', 'en']
/** @type {readonly Theme[]} */
const THEMES = ['light', 'dark']

let count = 0
for (const sponsor of SPONSORS) {
  for (const locale of LOCALES) {
    for (const theme of THEMES) {
      const filename = `${sponsor.slug}-card-${locale}-${theme}.svg`
      writeFileSync(join(OUT_DIR, filename), renderCardSvg(sponsor, locale, theme), 'utf8')
      count += 1
    }
  }
}
for (const sponsor of STRIPS) {
  for (const locale of LOCALES) {
    for (const narrow of [false, true]) {
      const filename = `${sponsor.slug}-strip-${locale}${narrow ? '-narrow' : ''}.svg`
      writeFileSync(join(OUT_DIR, filename), renderStripSvg(sponsor, locale, narrow), 'utf8')
      count += 1
    }
  }
}

console.log(`Generated ${count} sponsor cards and strips in ${OUT_DIR}`)
