// The Oinas icon: a symmetrical geometric white ram emblem with curled horns and vermilion tips
// on an obsidian continuous-corner tile, as one SVG template.
// Coordinates use a 0..100 unit tile mapped onto the 974 px continuous-corner badge on a 1024 px canvas.

const TILE = { x: 136.5, y: 139.75, size: 974 }
const CANVAS = 1024
// The shipped in-app vector tile is 960 px on the 1024 px canvas.
const TILE_INSET = 32
// Packaged desktop PNGs/ICOs use the 824 px Apple/macOS icon grid with drop shadow room.
const PACKAGED_INSET = 100
// Continuous corners: each side leaves the corner 221 px away, with 122 px handles.
const CORNER = { length: 221, handle: 122 }

// Bounds of the symmetrical ram emblem in 0..100 tile space.
export const RAM_BOUNDS = { x0: 7.2, x1: 92.8, y0: 22.0, y1: 81.8 }

function mirrorX(d) {
  const tokens = d.trim().split(/\s+/)
  const out = []
  let i = 0
  let cmd = ''
  const flip = (v) => String(Math.round((100 - Number(v)) * 100) / 100)
  while (i < tokens.length) {
    if (/^[MLCQZ]$/.test(tokens[i])) {
      cmd = tokens[i++]
      out.push(cmd)
      if (cmd === 'Z') continue
    }
    if (cmd === 'M' || cmd === 'L') {
      out.push(flip(tokens[i++]), tokens[i++])
    } else if (cmd === 'Q') {
      out.push(flip(tokens[i++]), tokens[i++], flip(tokens[i++]), tokens[i++])
    } else if (cmd === 'C') {
      out.push(
        flip(tokens[i++]),
        tokens[i++],
        flip(tokens[i++]),
        tokens[i++],
        flip(tokens[i++]),
        tokens[i++],
      )
    }
  }
  return out.join(' ')
}

// Unified seamless silhouette of twin swept spiral horns and the central ram head shield.
const BASE_SILHOUETTE = [
  'M 50.0 38.6',
  'C 48.2 38.6 46.8 34.4 43.8 29.8',
  'C 39.6 24.4 34.4 22.0 28.0 22.0',
  'C 14.6 22.0 7.2 32.8 7.2 46.0',
  'C 7.2 58.2 14.2 65.4 23.0 65.4',
  'C 27.6 65.4 30.8 62.6 31.6 58.8',
  'C 29.6 60.0 27.8 60.5 26.4 60.4',
  'C 19.8 60.0 15.6 55.2 15.6 48.6',
  'C 15.6 41.8 20.6 37.6 26.6 37.6',
  'C 32.2 37.6 36.2 41.8 37.2 49.0',
  'L 36.4 52.2',
  'L 47.4 78.8',
  'C 48.2 81.0 49.0 81.8 50.0 81.8',
  'C 51.0 81.8 51.8 81.0 52.6 78.8',
  'L 63.6 52.2',
  'L 62.8 49.0',
  'C 63.8 41.8 67.8 37.6 73.4 37.6',
  'C 79.4 37.6 84.4 41.8 84.4 48.6',
  'C 84.4 55.2 80.2 60.0 73.6 60.4',
  'C 72.2 60.5 70.4 60.0 68.4 58.8',
  'C 69.2 62.6 72.4 65.4 77.0 65.4',
  'C 85.8 65.4 92.8 58.2 92.8 46.0',
  'C 92.8 32.8 85.4 22.0 72.0 22.0',
  'C 65.6 22.0 60.4 24.4 56.2 29.8',
  'C 53.2 34.4 51.8 38.6 50.0 38.6 Z',
].join(' ')

const HORN_BEVEL_L = [
  'M 11.4 54.0',
  'C 10.2 41.8 18.0 32.3 29.8 32.3',
  'L 33.8 41.6',
  'C 31.6 38.8 29.2 37.6 26.6 37.6',
  'C 20.6 37.6 15.6 41.8 15.6 48.6',
  'C 15.6 52.0 16.8 54.8 18.6 57.0',
  'C 14.4 56.6 11.8 55.4 11.4 54.0 Z',
].join(' ')

const TEMPLE_FOLD_L = [
  'M 29.8 32.3',
  'L 42.4 45.2',
  'L 37.2 49.0',
  'C 36.6 45.8 35.4 43.4 33.8 41.6 Z',
].join(' ')

const CHEEK_BEVEL_L = [
  'M 37.2 49.0',
  'L 42.8 55.6',
  'L 48.4 80.2',
  'L 47.4 78.8',
  'L 36.4 52.2 Z',
].join(' ')

const HORN_TIP_L = [
  'M 25.4 53.6',
  'C 27.0 55.8 27.2 58.2 26.4 60.4',
  'C 28.0 60.5 29.8 60.0 31.6 58.8',
  'C 30.8 56.2 28.4 54.4 25.4 53.6 Z',
].join(' ')

// Central raised face bridge used by two-tone origami and brand tray palettes.
const HEAD_SHIELD = [
  'M 50.0 38.6',
  'L 42.4 45.2',
  'L 37.2 49.0',
  'L 42.8 55.6',
  'L 48.4 80.2',
  'C 49.0 81.4 49.5 81.8 50.0 81.8',
  'C 50.5 81.8 51.0 81.4 51.6 80.2',
  'L 57.2 55.6',
  'L 62.8 49.0',
  'L 57.6 45.2 Z',
].join(' ')

export const RAM_PATHS = {
  base: BASE_SILHOUETTE,
  hornBevelL: HORN_BEVEL_L,
  hornBevelR: mirrorX(HORN_BEVEL_L),
  templeFoldL: TEMPLE_FOLD_L,
  templeFoldR: mirrorX(TEMPLE_FOLD_L),
  cheekBevelL: CHEEK_BEVEL_L,
  cheekBevelR: mirrorX(CHEEK_BEVEL_L),
  hornTipL: HORN_TIP_L,
  hornTipR: mirrorX(HORN_TIP_L),
  headShield: HEAD_SHIELD,
}

const FLAGSHIP_BG_DEFS = `
  <linearGradient id="bgObsidian" x1="50" y1="0" x2="50" y2="100" gradientUnits="userSpaceOnUse">
    <stop offset="0" stop-color="#272526"/><stop offset=".48" stop-color="#1A1818"/><stop offset="1" stop-color="#121011"/>
  </linearGradient>
  <radialGradient id="bgAura" cx="50" cy="36" r="54" gradientUnits="userSpaceOnUse">
    <stop offset="0" stop-color="#353130" stop-opacity=".42"/><stop offset="1" stop-color="#121011" stop-opacity="0"/>
  </radialGradient>
`

const FLAGSHIP_RAM_DEFS = `
  <linearGradient id="gBase" x1="50" y1="22" x2="50" y2="82" gradientUnits="userSpaceOnUse">
    <stop offset="0" stop-color="#FFFFFF"/><stop offset=".72" stop-color="#FBFBFD"/><stop offset="1" stop-color="#F2F4F7"/>
  </linearGradient>
  <linearGradient id="gBevelL" x1="30" y1="32.5" x2="12" y2="53" gradientUnits="userSpaceOnUse">
    <stop offset="0" stop-color="#C8CDD6"/><stop offset=".48" stop-color="#DFE3E9"/><stop offset=".86" stop-color="#F4F5F8"/><stop offset="1" stop-color="#FFFFFF" stop-opacity="0"/>
  </linearGradient>
  <linearGradient id="gBevelR" x1="70" y1="32.5" x2="88" y2="53" gradientUnits="userSpaceOnUse">
    <stop offset="0" stop-color="#C8CDD6"/><stop offset=".48" stop-color="#DFE3E9"/><stop offset=".86" stop-color="#F4F5F8"/><stop offset="1" stop-color="#FFFFFF" stop-opacity="0"/>
  </linearGradient>
  <linearGradient id="gTempleL" x1="30" y1="33" x2="42" y2="48" gradientUnits="userSpaceOnUse">
    <stop offset="0" stop-color="#B9C0CA"/><stop offset="1" stop-color="#D2D7DF"/>
  </linearGradient>
  <linearGradient id="gTempleR" x1="70" y1="33" x2="58" y2="48" gradientUnits="userSpaceOnUse">
    <stop offset="0" stop-color="#B9C0CA"/><stop offset="1" stop-color="#D2D7DF"/>
  </linearGradient>
  <linearGradient id="gCheekL" x1="37" y1="50" x2="48" y2="80" gradientUnits="userSpaceOnUse">
    <stop offset="0" stop-color="#BFC5CF"/><stop offset=".52" stop-color="#D6DBE2"/><stop offset="1" stop-color="#E7EAEF"/>
  </linearGradient>
  <linearGradient id="gCheekR" x1="63" y1="50" x2="52" y2="80" gradientUnits="userSpaceOnUse">
    <stop offset="0" stop-color="#BFC5CF"/><stop offset=".52" stop-color="#D6DBE2"/><stop offset="1" stop-color="#E7EAEF"/>
  </linearGradient>
  <linearGradient id="gTipL" x1="25.5" y1="53.6" x2="31.5" y2="60.4" gradientUnits="userSpaceOnUse">
    <stop offset="0" stop-color="#FF6A1A"/><stop offset=".55" stop-color="#FA5615"/><stop offset="1" stop-color="#DE3D04"/>
  </linearGradient>
  <linearGradient id="gTipR" x1="74.5" y1="53.6" x2="68.5" y2="60.4" gradientUnits="userSpaceOnUse">
    <stop offset="0" stop-color="#FF6A1A"/><stop offset=".55" stop-color="#FA5615"/><stop offset="1" stop-color="#DE3D04"/>
  </linearGradient>
`

const MARK_DEFS = `
  <linearGradient id="mHorns" x1="50" y1="22" x2="50" y2="66" gradientUnits="userSpaceOnUse">
    <stop offset="0" stop-color="#FF7828"/><stop offset=".55" stop-color="#FA5615"/><stop offset="1" stop-color="#DF3F06"/>
  </linearGradient>
  <linearGradient id="mBevelL" x1="30" y1="32.5" x2="12" y2="53" gradientUnits="userSpaceOnUse">
    <stop offset="0" stop-color="#C63203"/><stop offset=".6" stop-color="#E24308"/><stop offset="1" stop-color="#FA5615" stop-opacity="0"/>
  </linearGradient>
  <linearGradient id="mBevelR" x1="70" y1="32.5" x2="88" y2="53" gradientUnits="userSpaceOnUse">
    <stop offset="0" stop-color="#C63203"/><stop offset=".6" stop-color="#E24308"/><stop offset="1" stop-color="#FA5615" stop-opacity="0"/>
  </linearGradient>
  <linearGradient id="mShield" x1="50" y1="38" x2="50" y2="82" gradientUnits="userSpaceOnUse">
    <stop offset="0" stop-color="#FFFFFF"/><stop offset=".7" stop-color="#FFF7F2"/><stop offset="1" stop-color="#FBE9DE"/>
  </linearGradient>
  <linearGradient id="mCheekL" x1="37" y1="50" x2="48" y2="80" gradientUnits="userSpaceOnUse">
    <stop offset="0" stop-color="#E24308"/><stop offset="1" stop-color="#FA6722"/>
  </linearGradient>
  <linearGradient id="mCheekR" x1="63" y1="50" x2="52" y2="80" gradientUnits="userSpaceOnUse">
    <stop offset="0" stop-color="#E24308"/><stop offset="1" stop-color="#FA6722"/>
  </linearGradient>
`

const n = (v) => String(Math.round(v * 100) / 100)
const round3 = (v) => +v.toFixed(3)

function badge(corners) {
  const { x: x0, y: y0, size } = TILE
  const x1 = x0 + size
  const y1 = y0 + size
  if (!corners) return `M ${n(x0)} ${n(y0)} H ${n(x1)} V ${n(y1)} H ${n(x0)} Z`
  const { length: l, handle: h } = CORNER
  return [
    `M ${n(x0 + l)} ${n(y0)} L ${n(x1 - l)} ${n(y0)}`,
    `C ${n(x1 - l + h)} ${n(y0)} ${n(x1)} ${n(y0 + l - h)} ${n(x1)} ${n(y0 + l)} L ${n(x1)} ${n(y1 - l)}`,
    `C ${n(x1)} ${n(y1 - l + h)} ${n(x1 - l + h)} ${n(y1)} ${n(x1 - l)} ${n(y1)} L ${n(x0 + l)} ${n(y1)}`,
    `C ${n(x0 + l - h)} ${n(y1)} ${n(x0)} ${n(y1 - l + h)} ${n(x0)} ${n(y1 - l)} L ${n(x0)} ${n(y0 + l)}`,
    `C ${n(x0)} ${n(y0 + l - h)} ${n(x0 + l - h)} ${n(y0)} ${n(x0 + l)} ${n(y0)} Z`,
  ].join(' ')
}

function renderFlagshipRam() {
  return [
    `<path id="ram-base" d="${RAM_PATHS.base}" fill="url(#gBase)"/>`,
    `<path id="horn-bevel-l" d="${RAM_PATHS.hornBevelL}" fill="url(#gBevelL)"/>`,
    `<path id="horn-bevel-r" d="${RAM_PATHS.hornBevelR}" fill="url(#gBevelR)"/>`,
    `<path id="temple-fold-l" d="${RAM_PATHS.templeFoldL}" fill="url(#gTempleL)"/>`,
    `<path id="temple-fold-r" d="${RAM_PATHS.templeFoldR}" fill="url(#gTempleR)"/>`,
    `<path id="cheek-bevel-l" d="${RAM_PATHS.cheekBevelL}" fill="url(#gCheekL)"/>`,
    `<path id="cheek-bevel-r" d="${RAM_PATHS.cheekBevelR}" fill="url(#gCheekR)"/>`,
    `<path id="horn-tip-l" d="${RAM_PATHS.hornTipL}" fill="url(#gTipL)"/>`,
    `<path id="horn-tip-r" d="${RAM_PATHS.hornTipR}" fill="url(#gTipR)"/>`,
  ].join('\n  ')
}

function tileWrapper(framing, clipId, defs, body) {
  const isPackaged = framing === 'packaged'
  const tile = framing === 'tile' || isPackaged
  const inset = isPackaged ? PACKAGED_INSET : tile ? TILE_INSET : 0
  const scale = (CANVAS - 2 * inset) / TILE.size
  const unitScale = round3(TILE.size / 100)
  const shadowDef = isPackaged
    ? `<filter id="${clipId}-shadow" x="-16%" y="-14%" width="132%" height="136%"><feDropShadow dx="0" dy="10" stdDeviation="12" flood-color="#000000" flood-opacity="0.22"/></filter>`
    : ''
  const outerOpen = isPackaged ? `<g filter="url(#${clipId}-shadow)">\n` : ''
  const outerClose = isPackaged ? '</g>\n' : ''
  return (
    `<svg xmlns="http://www.w3.org/2000/svg" width="${CANVAS}" height="${CANVAS}" viewBox="0 0 ${CANVAS} ${CANVAS}">\n` +
    `<defs><clipPath id="${clipId}"><path d="${badge(tile)}"/></clipPath>${shadowDef}${defs}</defs>\n` +
    outerOpen +
    `<g transform="translate(${inset} ${inset}) scale(${+scale.toFixed(6)}) translate(${-TILE.x} ${-TILE.y})">\n` +
    `<g clip-path="url(#${clipId})">\n` +
    `<g transform="translate(${TILE.x} ${TILE.y}) scale(${unitScale})">\n` +
    `${body}\n` +
    '</g>\n</g>\n</g>\n' +
    outerClose +
    '</svg>\n'
  )
}

/**
 * The framings: `tile` (in-app 960 px squircle), `packaged` (824 px macOS/Windows squircle with
 * outer drop shadow), `square` (full-bleed 1024 px square), `background`, and `ram`.
 */
export const FRAMINGS = ['tile', 'packaged', 'square', 'background', 'ram']

/**
 * The flagship Oinas obsidian ram emblem icon as SVG text on a 1024 px canvas.
 */
export function oinasSvg(framing = 'tile', { colors } = {}) {
  if (!FRAMINGS.includes(framing)) throw new Error(`Unknown framing: ${framing}`)
  const bg =
    '<rect width="100" height="100" fill="url(#bgObsidian)"/>\n' +
    '<rect width="100" height="100" fill="url(#bgAura)"/>'
  const ram = `<g id="ram">\n  ${renderFlagshipRam()}\n</g>`
  const parts = [framing !== 'ram' ? bg : '', framing !== 'background' ? ram : '']
  const defs = `${framing !== 'ram' ? FLAGSHIP_BG_DEFS : ''}${framing !== 'background' ? FLAGSHIP_RAM_DEFS : ''}`
  const svg = tileWrapper(framing, 'oinasBadgeClip', defs, parts.filter(Boolean).join('\n'))
  if (!colors) return svg
  const map = new Map(Object.entries(colors).map(([from, to]) => [from.toUpperCase(), to]))
  return svg.replace(/#[0-9A-Fa-f]{6}\b/g, (c) => map.get(c.toUpperCase()) ?? c)
}

const INK = '#1c1b18'
const PAPER = '#f4f3ee'

// The five plain app icon variants: crisp monochrome faceted ram emblem on flat or folded-paper grounds.
export const PLAIN_APP_ICONS = {
  ink: {
    ground: INK,
    base: '#ffffff',
    bevel: '#dddbd5',
    temple: '#c8c5be',
    cheek: '#d4d2cb',
    tip: '#ece9e2',
  },
  paper: {
    ground: PAPER,
    base: INK,
    bevel: '#3a3833',
    temple: '#4e4b45',
    cheek: '#34322d',
    tip: '#292722',
  },
  'orange-flat': {
    ground: '#fa5615',
    base: '#ffffff',
    bevel: '#ffe2ce',
    temple: '#f8c9aa',
    cheek: '#fcd6bc',
    tip: '#fff4eb',
  },
  'ink-sheets': {
    ground: '#1c1b18',
    sheets: ['#292722', '#12110f'],
    base: '#ffffff',
    bevel: '#dcdad4',
    temple: '#c5c2bb',
    cheek: '#d2d0c9',
    tip: '#ece9e2',
  },
  'paper-sheets': {
    ground: '#f3f1eb',
    sheets: ['#fbfaf7', '#e5e2d9'],
    base: INK,
    bevel: '#3a3833',
    temple: '#4e4b45',
    cheek: '#34322d',
    tip: '#292722',
  },
}

// Nine curated origami app icon variants sharing the symmetrical ram emblem across brand,
// monochrome, dark, and botanical/jewel palettes.
export const ORIGAMI_APP_ICONS = {
  'origami-kettu': {
    ground: '#fa5615',
    sheets: ['#ff7d3b', '#e03e06'],
    palette: {
      base: '#ffffff',
      bevel: '#ffe0ca',
      temple: '#f5be9a',
      cheek: '#fbd2b5',
      tip: '#b82d00',
    },
  },
  'origami-warm': {
    ground: '#fff0e8',
    palette: {
      base: '#fa5a14',
      bevel: '#e04206',
      temple: '#bc2f00',
      cheek: '#e5470a',
      headShield: '#ffffff',
      tip: '#ff9044',
    },
  },
  'origami-orange': {
    ground: '#fa5615',
    palette: {
      base: '#ffffff',
      bevel: '#fce3d2',
      temple: '#f2c4a6',
      cheek: '#f8d4bc',
      tip: '#ff8a3d',
    },
  },
  'origami-ink': {
    ground: INK,
    palette: {
      base: '#fa5a14',
      bevel: '#dc4006',
      temple: '#b32a00',
      cheek: '#e4480b',
      headShield: '#ffffff',
      tip: '#ffa352',
    },
  },
  'origami-paper': {
    ground: '#f2f0ea',
    palette: {
      base: '#3b3a36',
      bevel: '#56544e',
      temple: '#252420',
      cheek: '#4d4b46',
      tip: '#fa5615',
    },
  },
  'origami-night': {
    ground: '#1d253e',
    palette: {
      base: '#f0f5ff',
      bevel: '#c8d7f2',
      temple: '#9db5e0',
      cheek: '#b9cce9',
      tip: '#e8c17a',
    },
  },
  'origami-sage': {
    ground: '#eaf4ee',
    palette: {
      base: '#2e9e64',
      bevel: '#1f7f4d',
      temple: '#145c36',
      cheek: '#228954',
      headShield: '#ffffff',
      tip: '#69d99f',
    },
  },
  'origami-indigo': {
    ground: '#eef0ff',
    palette: {
      base: '#515ee6',
      bevel: '#3c47c7',
      temple: '#283199',
      cheek: '#404cd1',
      headShield: '#ffffff',
      tip: '#949eff',
    },
  },
  'origami-rose': {
    ground: '#fdeef2',
    palette: {
      base: '#e8457a',
      bevel: '#c92e62',
      temple: '#961a44',
      cheek: '#d13368',
      headShield: '#ffffff',
      tip: '#ff89b0',
    },
  },
}

export const APP_ICON_VARIANTS = [
  'kettu',
  ...Object.keys(PLAIN_APP_ICONS),
  ...Object.keys(ORIGAMI_APP_ICONS),
]

function foldedSheetsMarkup(sheets) {
  if (!sheets) return ''
  return (
    `<polygon points="0,0 100,0 100,24 0,36" fill="${sheets[0]}" opacity="0.52"/>` +
    `<polygon points="0,78 100,66 100,100 0,100" fill="${sheets[1]}" opacity="0.52"/>`
  )
}

function renderPaletteRam(p) {
  const parts = [
    `<path d="${RAM_PATHS.base}" fill="${p.base}"/>`,
    `<path d="${RAM_PATHS.hornBevelL}" fill="${p.bevel}"/>`,
    `<path d="${RAM_PATHS.hornBevelR}" fill="${p.bevel}"/>`,
    `<path d="${RAM_PATHS.templeFoldL}" fill="${p.temple}"/>`,
    `<path d="${RAM_PATHS.templeFoldR}" fill="${p.temple}"/>`,
  ]
  if (p.headShield) {
    parts.push(`<path d="${RAM_PATHS.headShield}" fill="${p.headShield}"/>`)
  }
  parts.push(
    `<path d="${RAM_PATHS.cheekBevelL}" fill="${p.cheek}"/>`,
    `<path d="${RAM_PATHS.cheekBevelR}" fill="${p.cheek}"/>`,
    `<path d="${RAM_PATHS.hornTipL}" fill="${p.tip}"/>`,
    `<path d="${RAM_PATHS.hornTipR}" fill="${p.tip}"/>`,
  )
  return parts.join('')
}

/** One of the five plain app icons on the 1024 px canvas. */
export function plainRamSvg(variant, framing = 'tile') {
  const spec = PLAIN_APP_ICONS[variant]
  if (!spec) throw new Error(`Unknown plain app icon variant: ${variant}`)
  if (!['tile', 'packaged', 'square'].includes(framing)) {
    throw new Error(`Unknown framing: ${framing}`)
  }
  const body =
    `<rect width="100" height="100" fill="${spec.ground}"/>` +
    foldedSheetsMarkup(spec.sheets) +
    renderPaletteRam(spec)
  return tileWrapper(framing, `plainBadgeClip-${variant}`, '', body)
}

/** One of the nine origami app icons on the 1024 px canvas. */
export function origamiRamSvg(variant, framing = 'tile') {
  const spec = ORIGAMI_APP_ICONS[variant]
  if (!spec) throw new Error(`Unknown origami app icon variant: ${variant}`)
  if (!['tile', 'packaged', 'square'].includes(framing)) {
    throw new Error(`Unknown framing: ${framing}`)
  }
  const body =
    `<rect width="100" height="100" fill="${spec.ground}"/>` +
    foldedSheetsMarkup(spec.sheets) +
    renderPaletteRam(spec.palette)
  return tileWrapper(framing, `origamiBadgeClip-${variant}`, '', body)
}

/** Any of the selectable vector app icons (`kettu`, plain, or origami) on the 1024 px canvas. */
export function appIconSvg(variant = 'kettu', framing = 'tile') {
  if (variant === 'kettu') return oinasSvg(framing)
  if (Object.hasOwn(ORIGAMI_APP_ICONS, variant)) return origamiRamSvg(variant, framing)
  return plainRamSvg(variant, framing)
}

/**
 * The unboxed Oinas ram mark in high-contrast brand vermilion and luminous ivory so it stays crisp
 * over both light and dark UI surfaces (startup animation, onboarding cards, and favicons).
 */
export function ramMarkSvg() {
  return (
    `<svg xmlns="http://www.w3.org/2000/svg" width="648" height="648" viewBox="4 6 92 92">\n` +
    `<defs>${MARK_DEFS}</defs>\n` +
    `<g id="ram">\n` +
    `  <path d="${RAM_PATHS.base}" fill="url(#mHorns)"/>\n` +
    `  <path d="${RAM_PATHS.hornBevelL}" fill="url(#mBevelL)"/>\n` +
    `  <path d="${RAM_PATHS.hornBevelR}" fill="url(#mBevelR)"/>\n` +
    `  <path d="${RAM_PATHS.templeFoldL}" fill="#BA2D02"/>\n` +
    `  <path d="${RAM_PATHS.templeFoldR}" fill="#BA2D02"/>\n` +
    `  <path d="${RAM_PATHS.headShield}" fill="url(#mShield)" stroke="rgba(222,67,8,0.28)" stroke-width="0.45" stroke-linejoin="round"/>\n` +
    `  <path d="${RAM_PATHS.cheekBevelL}" fill="url(#mCheekL)"/>\n` +
    `  <path d="${RAM_PATHS.cheekBevelR}" fill="url(#mCheekR)"/>\n` +
    `  <path d="${RAM_PATHS.hornTipL}" fill="#FF9E44"/>\n` +
    `  <path d="${RAM_PATHS.hornTipR}" fill="#FF9E44"/>\n` +
    `</g>\n</svg>\n`
  )
}

/**
 * Flagship Obsidian badge cropped tightly for browser favicons and compact brand headers where
 * matching the desktop app icon directly matters.
 */
export function ramBadgeMarkSvg() {
  const inset = 24
  const scale = (CANVAS - 2 * inset) / TILE.size
  const unitScale = round3(TILE.size / 100)
  return (
    `<svg xmlns="http://www.w3.org/2000/svg" width="648" height="648" viewBox="0 0 ${CANVAS} ${CANVAS}">\n` +
    `<defs><clipPath id="oinasMarkClip"><path d="${badge(true)}"/></clipPath>${FLAGSHIP_BG_DEFS}${FLAGSHIP_RAM_DEFS}</defs>\n` +
    `<g transform="translate(${inset} ${inset}) scale(${+scale.toFixed(6)}) translate(${-TILE.x} ${-TILE.y})">\n` +
    `<g clip-path="url(#oinasMarkClip)">\n` +
    `<g transform="translate(${TILE.x} ${TILE.y}) scale(${unitScale})">\n` +
    `<rect width="100" height="100" fill="url(#bgObsidian)"/>\n` +
    `<rect width="100" height="100" fill="url(#bgAura)"/>\n` +
    `<g id="ram">\n  ${renderFlagshipRam()}\n</g>\n` +
    `</g>\n</g>\n` +
    `<path d="${badge(true)}" fill="none" stroke="rgba(255,255,255,0.14)" stroke-width="14"/>\n` +
    `</g>\n</svg>\n`
  )
}

export const GLYPH_CANVAS = 18
const GLYPH_WIDTH = 16
const LINUX_TRAY_CANVAS = 20
const MENU_BAR_WIDTH = 17.5

export const GLYPH_FRAMINGS = ['menubar', 'tray', 'linux-tray']

function trayGlyphGeometry(framing, size) {
  if (!GLYPH_FRAMINGS.includes(framing)) throw new Error(`Unknown framing: ${framing}`)
  const { x0, x1, y0, y1 } = RAM_BOUNDS
  const side =
    framing === 'tray' ? GLYPH_WIDTH : framing === 'linux-tray' ? LINUX_TRAY_CANVAS : GLYPH_CANVAS
  const m = (GLYPH_CANVAS - side) / 2
  const px = size ?? side
  const width = framing === 'menubar' ? MENU_BAR_WIDTH : GLYPH_WIDTH
  const scale = width / (x1 - x0)
  const c = GLYPH_CANVAS / 2
  const unit = px / side
  const top = (c - ((y1 - y0) * scale) / 2 - m) * unit
  const left = (c - width / 2 - m) * unit
  const dx = (Math.round(left) - left) / unit
  const dy = (Math.round(top) - top) / unit
  const transform = `translate(${+(c + dx).toFixed(6)} ${+(c + dy).toFixed(6)}) scale(${+scale.toFixed(6)}) translate(${-(x0 + x1) / 2} ${-(y0 + y1) / 2})`
  return { side, m, px, transform }
}

/**
 * The tray's monochrome layered ram glyph as SVG text, pixel-aligned with stepped alpha facets
 * so architectural creases remain sharp at 16 to 48 px and preserve opacity when tinted.
 */
export function trayGlyphSvg(framing = 'menubar', { size, color = '#000' } = {}) {
  const { side, m, px, transform } = trayGlyphGeometry(framing, size)
  const parts = [
    `<path d="${RAM_PATHS.base}" fill="rgb(255,255,255)"/>`,
    `<path d="${RAM_PATHS.hornBevelL}" fill="rgb(204,204,204)"/>`,
    `<path d="${RAM_PATHS.hornBevelR}" fill="rgb(204,204,204)"/>`,
    `<path d="${RAM_PATHS.templeFoldL}" fill="rgb(168,168,168)"/>`,
    `<path d="${RAM_PATHS.templeFoldR}" fill="rgb(168,168,168)"/>`,
    `<path d="${RAM_PATHS.cheekBevelL}" fill="rgb(194,194,194)"/>`,
    `<path d="${RAM_PATHS.cheekBevelR}" fill="rgb(194,194,194)"/>`,
    `<path d="${RAM_PATHS.hornTipL}" fill="rgb(232,232,232)"/>`,
    `<path d="${RAM_PATHS.hornTipR}" fill="rgb(232,232,232)"/>`,
  ].join('')
  return (
    `<svg xmlns="http://www.w3.org/2000/svg" width="${px}" height="${px}" viewBox="${m} ${m} ${side} ${side}">` +
    `<mask id="glyph" maskUnits="userSpaceOnUse" x="${m}" y="${m}" width="${side}" height="${side}">` +
    `<g transform="${transform}">${parts}</g></mask>` +
    `<rect x="${m}" y="${m}" width="${side}" height="${side}" fill="${color}" mask="url(#glyph)"/></svg>\n`
  )
}

/**
 * High-contrast flat multi-tone brand tray ram (vivid vermilion horns + luminous ivory face
 * shield) tuned for 16 to 48 px clarity on light, dark, accent-blue, and translucent taskbars.
 */
export function trayBrandGlyphSvg(framing = 'menubar', { size } = {}) {
  const { side, m, px, transform } = trayGlyphGeometry(framing, size)
  const parts = [
    `<path d="${RAM_PATHS.base}" fill="#FA5615"/>`,
    `<path d="${RAM_PATHS.hornBevelL}" fill="#E04106"/>`,
    `<path d="${RAM_PATHS.hornBevelR}" fill="#E04106"/>`,
    `<path d="${RAM_PATHS.templeFoldL}" fill="#BC2E02"/>`,
    `<path d="${RAM_PATHS.templeFoldR}" fill="#BC2E02"/>`,
    `<path d="${RAM_PATHS.headShield}" fill="#FFF5EE"/>`,
    `<path d="${RAM_PATHS.cheekBevelL}" fill="#FF7C2E"/>`,
    `<path d="${RAM_PATHS.cheekBevelR}" fill="#FF7C2E"/>`,
    `<path d="${RAM_PATHS.hornTipL}" fill="#FFA64D"/>`,
    `<path d="${RAM_PATHS.hornTipR}" fill="#FFA64D"/>`,
  ].join('')
  return (
    `<svg xmlns="http://www.w3.org/2000/svg" width="${px}" height="${px}" viewBox="${m} ${m} ${side} ${side}">` +
    `<g transform="${transform}">${parts}</g></svg>\n`
  )
}
