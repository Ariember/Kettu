// The Kettu icon: a light, leaping origami fox on a rounded tile, as one SVG template.
// Coordinates use a 0..100 unit tile mapped onto the 974 px continuous-corner badge on a 1024 px canvas.

const TILE = { x: 136.5, y: 139.75, size: 974 }
const CANVAS = 1024
// The shipped tile is 960 px on the 1024 px canvas.
const TILE_INSET = 32
// Continuous corners: each side leaves the corner 221 px away, with 122 px handles.
const CORNER = { length: 221, handle: 122 }

// Bounds of the leaping origami fox in 0..100 tile space.
const FOX_BOUNDS = { x0: 11.4, x1: 88.6, y0: 14.5, y1: 80.5 }

// Twenty-three origami paper facets tracing the approved leaping paper fox in back-to-front order.
const LEAPING_FOX_FACETS = [
  {
    id: 'tail-back',
    d: 'M 26.2 49.0 L 37.5 56.8 L 30.6 55.5 Z',
    fill: '#FC6E08',
    role: 'primaryLit',
    mono: 0.84,
    trayBrand: '#FF8638',
  },
  {
    id: 'tail-orange-left',
    d: 'M 11.4 50.6 C 14.4 56.2 19.0 61.6 24.4 63.7 L 18.7 53.0 Z',
    fill: 'url(#gTailOrangeL)',
    role: 'bellyLit',
    mono: 0.86,
    trayBrand: '#FF984B',
  },
  {
    id: 'tail-orange-right',
    d: 'M 18.7 53.0 L 24.4 63.7 C 25.5 64.2 27.6 64.0 34.4 62.6 L 37.5 56.8 L 30.6 55.5 Z',
    fill: 'url(#gTailOrangeR)',
    role: 'primaryDeep',
    mono: 1.0,
    trayBrand: '#FA5615',
  },
  {
    id: 'tail-white-left',
    d: 'M 11.4 50.6 C 12.6 45.2 14.8 40.6 18.2 38.6 C 22.0 36.5 26.6 36.4 30.5 36.6 C 25.1 38.4 20.9 42.8 17.7 52.8 Z',
    fill: 'url(#gTailWhiteL)',
    role: 'accentBright',
    mono: 0.62,
    trayBrand: '#FFF4EB',
    whiteEdge: true,
  },
  {
    id: 'tail-white-right',
    d: 'M 17.7 52.8 C 20.9 42.8 25.1 38.4 30.5 36.6 C 25.5 40.4 24.3 45.0 26.4 49.2 L 30.6 55.5 Z',
    fill: 'url(#gTailWhiteR)',
    role: 'accentShade',
    mono: 0.54,
    trayBrand: '#FFE2CE',
    whiteEdge: true,
  },
  {
    id: 'front-leg-top',
    d: 'M 69.5 48.2 L 78.0 42.6 L 83.2 45.0 L 88.6 47.1 L 83.0 46.2 L 78.4 46.8 L 73.2 50.6 Z',
    fill: 'url(#gFrontTop)',
    role: 'primaryDeep',
    mono: 0.92,
    trayBrand: '#E8470A',
  },
  {
    id: 'front-leg-top-rim',
    d: 'M 78.0 42.6 Q 84.8 43.3 88.6 47.1 L 83.2 45.1 Z',
    fill: 'url(#gFrontTopRim)',
    role: 'primaryLit',
    mono: 0.84,
    trayBrand: '#FF8638',
  },
  {
    id: 'ear-far-orange',
    d: 'M 68.9 14.5 L 65.5 23.8 L 67.8 25.6 L 69.8 24.6 Z',
    fill: 'url(#gEarFarO)',
    role: 'primaryMid',
    mono: 0.94,
    trayBrand: '#F55B15',
  },
  {
    id: 'ear-far-white',
    d: 'M 68.9 14.5 L 74.2 25.4 L 69.8 24.6 Z',
    fill: '#F2E9E8',
    role: 'accentMid',
    mono: 0.58,
    trayBrand: '#FFE7D6',
    whiteEdge: true,
  },
  {
    id: 'hind-shadow',
    d: 'M 33.8 70.6 L 43.8 68.0 L 50.6 61.0 L 45.4 60.8 L 36.4 68.2 Z',
    fill: '#D53703',
    role: 'primaryShadow',
    mono: 0.82,
    trayBrand: '#D83B05',
  },
  {
    id: 'hind-tip',
    d: 'M 24.6 80.5 L 28.0 72.1 L 34.1 70.4 Z',
    fill: 'url(#gHindTip)',
    role: 'primaryDeep',
    mono: 1.0,
    trayBrand: '#EB4A0C',
  },
  {
    id: 'hind-knee',
    d: 'M 28.0 72.1 L 29.8 68.5 L 38.0 62.6 L 36.7 68.8 L 34.1 70.4 Z',
    fill: 'url(#gHindKnee)',
    role: 'primaryLit',
    mono: 0.9,
    trayBrand: '#FF7D2E',
  },
  {
    id: 'hind-thigh-back',
    d: 'M 32.6 66.4 L 40.0 51.6 L 41.2 50.0 L 38.0 62.6 Z',
    fill: '#F55102',
    role: 'primaryDeep',
    mono: 0.92,
    trayBrand: '#E8480A',
  },
  {
    id: 'front-leg-bot-under',
    d: 'M 74.0 53.7 L 78.4 53.3 L 83.1 57.9 L 78.5 55.2 Z',
    fill: '#BD2A01',
    role: 'primaryShadow',
    mono: 0.82,
    trayBrand: '#C93304',
  },
  {
    id: 'front-leg-bot-arm',
    d: 'M 62.3 56.6 L 68.0 49.3 L 74.4 50.3 L 78.4 53.6 L 74.6 53.9 Z',
    fill: 'url(#gFrontBotArm)',
    role: 'primaryMid',
    mono: 0.96,
    trayBrand: '#FA5815',
  },
  {
    id: 'front-leg-bot-paw',
    d: 'M 74.4 50.3 L 80.7 52.3 Q 82.4 55.0 83.1 57.9 L 78.2 53.6 Z',
    fill: 'url(#gFrontBotPaw)',
    role: 'primaryLit',
    mono: 0.92,
    trayBrand: '#FF7C2E',
  },
  {
    id: 'torso-main',
    d: 'M 50.7 55.0 L 59.6 42.1 L 63.6 37.6 L 67.8 36.8 L 68.0 49.3 Z',
    fill: 'url(#gTorso)',
    role: 'primaryDeep',
    mono: 1.0,
    trayBrand: '#F24D0D',
  },
  {
    id: 'belly-lit',
    d: 'M 45.5 62.3 L 50.7 55.0 L 68.0 49.3 L 60.6 58.2 Z',
    fill: 'url(#gBelly)',
    role: 'bellyLit',
    mono: 0.84,
    trayBrand: '#FF9A4D',
  },
  {
    id: 'haunch-main',
    d: 'M 41.2 50.0 L 59.6 42.1 L 45.5 62.3 L 36.7 68.8 Z',
    fill: 'url(#gHaunch)',
    role: 'primaryLit',
    mono: 0.96,
    trayBrand: '#FF7424',
  },
  {
    id: 'chest-side',
    d: 'M 73.6 35.6 L 74.8 34.8 L 73.4 44.2 L 70.0 51.5 Z',
    fill: 'url(#gChestSide)',
    role: 'accentShade',
    mono: 0.56,
    trayBrand: '#FCDDC7',
    whiteEdge: true,
  },
  {
    id: 'chest-white',
    d: 'M 66.4 37.2 L 74.4 35.2 L 70.0 51.5 L 69.6 51.8 L 64.4 44.2 Z',
    fill: 'url(#gChestWhite)',
    role: 'accentBright',
    mono: 0.66,
    trayBrand: '#FFF4EB',
    whiteEdge: true,
  },
  {
    id: 'ear-near-orange',
    d: 'M 57.5 17.4 L 57.1 30.8 L 60.0 36.6 L 67.8 25.5 Z',
    fill: 'url(#gEarNearO)',
    role: 'primaryMid',
    mono: 1.0,
    trayBrand: '#FA5615',
  },
  {
    id: 'ear-near-white',
    d: 'M 58.5 18.7 L 66.9 26.0 L 61.8 32.9 Z',
    fill: 'url(#gEarNearW)',
    role: 'accentBright',
    mono: 0.62,
    trayBrand: '#FFF3E8',
    whiteEdge: true,
  },
  {
    id: 'head-crown',
    d: 'M 62.5 32.1 Q 67.2 25.0 70.2 24.4 L 77.8 26.8 L 83.5 26.5 L 72.6 29.7 Z',
    fill: 'url(#gHeadCrown)',
    role: 'primaryLit',
    mono: 1.0,
    trayBrand: '#FF7828',
  },
  {
    id: 'head-cheek-orange',
    d: 'M 58.8 39.2 L 62.5 32.1 L 72.6 29.7 L 61.2 38.4 Z',
    fill: 'url(#gHeadCheekO)',
    role: 'primaryDeep',
    mono: 0.94,
    trayBrand: '#EC490C',
  },
  {
    id: 'nose-fold',
    d: 'M 72.6 29.7 L 83.5 26.5 L 82.1 29.2 L 82.0 27.6 Z',
    fill: '#C42800',
    role: 'nose',
    mono: 1.0,
    trayBrand: '#B82800',
  },
  {
    id: 'jaw-shade',
    d: 'M 66.4 37.3 L 73.7 35.7 L 82.0 29.2 L 74.6 35.3 Z',
    fill: '#D5BCB7',
    role: 'accentShade',
    mono: 0.54,
    trayBrand: '#F5D5BE',
    whiteEdge: true,
  },
  {
    id: 'cheek-white',
    d: 'M 61.2 38.4 L 72.6 29.7 L 82.1 27.6 L 82.0 29.2 L 73.7 35.7 Z',
    fill: 'url(#gCheekWhite)',
    role: 'accentMid',
    mono: 0.68,
    trayBrand: '#FFF3E9',
    whiteEdge: true,
  },
]

const BG_DEFS = `
  <linearGradient id="bgGrad" x1="0" y1="0" x2="100" y2="100" gradientUnits="userSpaceOnUse">
    <stop offset="0" stop-color="#FEF4E9"/><stop offset=".55" stop-color="#FDEEE0"/><stop offset="1" stop-color="#FEEBDD"/>
  </linearGradient>
  <radialGradient id="bgGlow" cx="47" cy="48" r="36" gradientUnits="userSpaceOnUse">
    <stop offset="0" stop-color="#FFFDF5" stop-opacity=".88"/><stop offset=".55" stop-color="#FEF2DF" stop-opacity=".38"/><stop offset="1" stop-color="#FEEBDD" stop-opacity="0"/>
  </radialGradient>
  <linearGradient id="edgeLight" x1="0" y1="0" x2="100" y2="100" gradientUnits="userSpaceOnUse">
    <stop offset="0" stop-color="#FFFFFF" stop-opacity=".72"/><stop offset=".45" stop-color="#FFFFFF" stop-opacity="0"/><stop offset="1" stop-color="#F7C7A3" stop-opacity=".28"/>
  </linearGradient>
  <filter id="shadowBlur" x="-30%" y="-200%" width="160%" height="500%"><feGaussianBlur stdDeviation="2.1"/></filter>
`

const FOX_DEFS = `
  <linearGradient id="gTailOrangeL" x1="12" y1="50" x2="24" y2="64" gradientUnits="userSpaceOnUse">
    <stop offset="0" stop-color="#FFA754"/><stop offset="1" stop-color="#FA7A26"/>
  </linearGradient>
  <linearGradient id="gTailOrangeR" x1="20" y1="53" x2="36" y2="62" gradientUnits="userSpaceOnUse">
    <stop offset="0" stop-color="#FA5B08"/><stop offset="1" stop-color="#DF3801"/>
  </linearGradient>
  <linearGradient id="gTailWhiteL" x1="14" y1="38" x2="19" y2="52" gradientUnits="userSpaceOnUse">
    <stop offset="0" stop-color="#FFFFFF"/><stop offset="1" stop-color="#F7F1F0"/>
  </linearGradient>
  <linearGradient id="gTailWhiteR" x1="25" y1="38" x2="22" y2="54" gradientUnits="userSpaceOnUse">
    <stop offset="0" stop-color="#DBC4BE"/><stop offset=".42" stop-color="#E9DFDD"/><stop offset="1" stop-color="#F5EEEC"/>
  </linearGradient>
  <linearGradient id="gHindTip" x1="33" y1="70" x2="25" y2="80" gradientUnits="userSpaceOnUse">
    <stop offset="0" stop-color="#DC3701"/><stop offset=".45" stop-color="#FA5504"/><stop offset="1" stop-color="#FF6D14"/>
  </linearGradient>
  <linearGradient id="gHindKnee" x1="37" y1="63" x2="28" y2="72" gradientUnits="userSpaceOnUse">
    <stop offset="0" stop-color="#FF8126"/><stop offset="1" stop-color="#FA5C06"/>
  </linearGradient>
  <linearGradient id="gHaunch" x1="56" y1="43" x2="38" y2="68" gradientUnits="userSpaceOnUse">
    <stop offset="0" stop-color="#FC6105"/><stop offset=".55" stop-color="#FD751B"/><stop offset="1" stop-color="#FE953D"/>
  </linearGradient>
  <linearGradient id="gBelly" x1="47" y1="61" x2="66" y2="50" gradientUnits="userSpaceOnUse">
    <stop offset="0" stop-color="#F7802E"/><stop offset=".5" stop-color="#FDA04E"/><stop offset="1" stop-color="#FFB263"/>
  </linearGradient>
  <linearGradient id="gTorso" x1="65" y1="38" x2="55" y2="53" gradientUnits="userSpaceOnUse">
    <stop offset="0" stop-color="#EA4002"/><stop offset=".55" stop-color="#FA5904"/><stop offset="1" stop-color="#EB4602"/>
  </linearGradient>
  <linearGradient id="gFrontTop" x1="72" y1="49" x2="86" y2="44" gradientUnits="userSpaceOnUse">
    <stop offset="0" stop-color="#E23B01"/><stop offset=".55" stop-color="#FA5C05"/><stop offset="1" stop-color="#E84502"/>
  </linearGradient>
  <linearGradient id="gFrontTopRim" x1="78" y1="42.5" x2="88.5" y2="47" gradientUnits="userSpaceOnUse">
    <stop offset="0" stop-color="#FF8B2E"/><stop offset="1" stop-color="#FA640D"/>
  </linearGradient>
  <linearGradient id="gFrontBotArm" x1="64" y1="55" x2="76" y2="51" gradientUnits="userSpaceOnUse">
    <stop offset="0" stop-color="#E64202"/><stop offset=".6" stop-color="#FC6409"/><stop offset="1" stop-color="#FF781C"/>
  </linearGradient>
  <linearGradient id="gFrontBotPaw" x1="75" y1="50" x2="83" y2="58" gradientUnits="userSpaceOnUse">
    <stop offset="0" stop-color="#FF7F24"/><stop offset="1" stop-color="#F04802"/>
  </linearGradient>
  <linearGradient id="gEarFarO" x1="69" y1="15" x2="67" y2="25" gradientUnits="userSpaceOnUse">
    <stop offset="0" stop-color="#FF7614"/><stop offset="1" stop-color="#E84201"/>
  </linearGradient>
  <linearGradient id="gEarNearO" x1="58" y1="18" x2="60" y2="35" gradientUnits="userSpaceOnUse">
    <stop offset="0" stop-color="#FA5203"/><stop offset=".6" stop-color="#FF6D14"/><stop offset="1" stop-color="#F24F03"/>
  </linearGradient>
  <linearGradient id="gEarNearW" x1="59" y1="19" x2="64" y2="31" gradientUnits="userSpaceOnUse">
    <stop offset="0" stop-color="#FFFFFF"/><stop offset=".6" stop-color="#F3EAE9"/><stop offset="1" stop-color="#E6D5D2"/>
  </linearGradient>
  <linearGradient id="gHeadCrown" x1="65" y1="28" x2="81" y2="27" gradientUnits="userSpaceOnUse">
    <stop offset="0" stop-color="#FA5B05"/><stop offset=".5" stop-color="#FF7214"/><stop offset="1" stop-color="#FE8022"/>
  </linearGradient>
  <linearGradient id="gHeadCheekO" x1="71" y1="30" x2="59" y2="39" gradientUnits="userSpaceOnUse">
    <stop offset="0" stop-color="#DC3A01"/><stop offset=".55" stop-color="#FA5905"/><stop offset="1" stop-color="#FF7018"/>
  </linearGradient>
  <linearGradient id="gCheekWhite" x1="81" y1="28" x2="63" y2="38" gradientUnits="userSpaceOnUse">
    <stop offset="0" stop-color="#F5ECEB"/><stop offset=".5" stop-color="#EFE5E4"/><stop offset="1" stop-color="#FFFFFF"/>
  </linearGradient>
  <linearGradient id="gChestWhite" x1="71" y1="35.5" x2="68" y2="51.5" gradientUnits="userSpaceOnUse">
    <stop offset="0" stop-color="#C8AAA4"/><stop offset=".22" stop-color="#EAE0DF"/><stop offset=".62" stop-color="#F6F1F0"/><stop offset="1" stop-color="#FFFFFF"/>
  </linearGradient>
  <linearGradient id="gChestSide" x1="74.5" y1="35" x2="70.5" y2="51" gradientUnits="userSpaceOnUse">
    <stop offset="0" stop-color="#D2BAB4"/><stop offset="1" stop-color="#ECE0DD"/>
  </linearGradient>
`

const FOX_CREASES =
  '<path d="M 59.6 42.1 L 50.7 55.0" fill="none" stroke="#B82C00" stroke-width="0.45" opacity="0.28"/>' +
  '<path d="M 57.5 17.4 L 67.8 25.5 M 68.9 14.5 L 74.2 25.4 M 41.2 50.0 L 36.7 68.8 M 50.7 55.0 L 68.0 49.3" fill="none" stroke="#FFF6EC" stroke-width="0.24" opacity="0.58" stroke-linecap="round"/>'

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

function renderFoxPaths({ edgeStroke } = {}) {
  const facets = LEAPING_FOX_FACETS.map((f) => {
    const stroke =
      edgeStroke && f.whiteEdge
        ? ` stroke="${edgeStroke}" stroke-width="0.48" stroke-linejoin="round"`
        : ''
    return `<path id="${f.id}" d="${f.d}" fill="${f.fill}"${stroke}/>`
  }).join('\n  ')
  return `${facets}\n  ${FOX_CREASES}`
}

function tileWrapper(framing, clipId, defs, body) {
  const tile = framing === 'tile'
  const inset = tile ? TILE_INSET : 0
  const scale = (CANVAS - 2 * inset) / TILE.size
  const unitScale = round3(TILE.size / 100)
  return (
    `<svg xmlns="http://www.w3.org/2000/svg" width="${CANVAS}" height="${CANVAS}" viewBox="0 0 ${CANVAS} ${CANVAS}">\n` +
    `<defs><clipPath id="${clipId}"><path d="${badge(tile)}"/></clipPath>${defs}</defs>\n` +
    `<g transform="translate(${inset} ${inset}) scale(${+scale.toFixed(6)}) translate(${-TILE.x} ${-TILE.y})">\n` +
    `<g clip-path="url(#${clipId})">\n` +
    `<g transform="translate(${TILE.x} ${TILE.y}) scale(${unitScale})">\n` +
    `${body}\n` +
    '</g>\n</g>\n</g>\n</svg>\n'
  )
}

/**
 * The framings: `tile`, the icon as shipped, a rounded tile centred on the canvas with transparent
 * corners; `square`, the drawing filling the canvas with square corners, for places that round them
 * themselves; `background` and `fox`, the square's two layers apart.
 */
export const FRAMINGS = ['tile', 'square', 'background', 'fox']

/**
 * The flagship leaping origami fox icon as SVG text on a 1024 px canvas. `colors` maps the
 * drawing's `#RRGGBB` colors to others, for a colorway.
 */
export function foxSvg(framing = 'tile', { colors } = {}) {
  if (!FRAMINGS.includes(framing)) throw new Error(`Unknown framing: ${framing}`)
  const bg =
    '<rect width="100" height="100" fill="url(#bgGrad)"/>\n' +
    '<rect width="100" height="100" fill="url(#bgGlow)"/>'
  const shadow =
    '<ellipse cx="48.5" cy="84.0" rx="22.5" ry="1.8" fill="#F07B3C" opacity="0.28" filter="url(#shadowBlur)"/>'
  const fox = `<g id="fox">\n  ${renderFoxPaths()}\n</g>`
  const parts = [framing !== 'fox' ? bg : '', framing !== 'background' ? `${shadow}\n${fox}` : '']
  const defs = `${framing !== 'fox' ? BG_DEFS : ''}${framing !== 'background' ? FOX_DEFS : ''}`
  const svg = tileWrapper(framing, 'kettuBadgeClip', defs, parts.filter(Boolean).join('\n'))
  if (!colors) return svg
  const map = new Map(Object.entries(colors).map(([from, to]) => [from.toUpperCase(), to]))
  return svg.replace(/#[0-9A-Fa-f]{6}\b/g, (c) => map.get(c.toUpperCase()) ?? c)
}

const INK = '#1c1b18'
const PAPER = '#f4f3ee'

// The five plain app icon variants: layered monochrome leaping origami fox on either a flat
// ground or subtle diagonal folded-paper sheets.
export const PLAIN_APP_ICONS = {
  ink: { ground: INK, fox: '#ffffff', shade: 'dark' },
  paper: { ground: PAPER, fox: INK, shade: 'light' },
  'orange-flat': { ground: '#fa5615', fox: '#ffffff', shade: 'dark' },
  'ink-sheets': {
    ground: '#1c1b18',
    sheets: ['#292722', '#12110f'],
    fox: '#ffffff',
    shade: 'dark',
  },
  'paper-sheets': {
    ground: '#f3f1eb',
    sheets: ['#fbfaf7', '#e5e2d9'],
    fox: INK,
    shade: 'light',
  },
}

// Nine curated origami app icon variants sharing the leaping origami fox silhouette across brand,
// monochrome, dark, and botanical/jewel paper palettes.
export const ORIGAMI_APP_ICONS = {
  'origami-kettu': {
    ground: '#fa5615',
    sheets: ['#ff7d3b', '#e03e06'],
    palette: {
      primaryLit: '#ff9c4a',
      primaryMid: '#ff7d2e',
      primaryDeep: '#d93802',
      primaryShadow: '#a62500',
      bellyLit: '#ffbd73',
      accentBright: '#ffffff',
      accentMid: '#fff3e8',
      accentShade: '#f8d9c4',
      nose: '#8c1d00',
      shadow: '#7a1800',
      shadowOpacity: 0.24,
    },
  },
  'origami-warm': {
    ground: '#fff0e8',
    palette: {
      primaryLit: '#ff7828',
      primaryMid: '#fa5a14',
      primaryDeep: '#e54408',
      primaryShadow: '#b82d00',
      bellyLit: '#ffa352',
      accentBright: '#ffffff',
      accentMid: '#f7efec',
      accentShade: '#e3cfc8',
      nose: '#b82800',
      shadow: '#c9521a',
      shadowOpacity: 0.16,
    },
  },
  'origami-orange': {
    ground: '#fa5615',
    palette: {
      primaryLit: '#ffffff',
      primaryMid: '#fff2e8',
      primaryDeep: '#fad7bf',
      primaryShadow: '#edb999',
      bellyLit: '#ffe7d4',
      accentBright: '#ffffff',
      accentMid: '#fff7f0',
      accentShade: '#f5d4be',
      nose: '#d67847',
      shadow: '#7a1800',
      shadowOpacity: 0.2,
    },
  },
  'origami-ink': {
    ground: INK,
    palette: {
      primaryLit: '#ff8030',
      primaryMid: '#fa5a14',
      primaryDeep: '#df4108',
      primaryShadow: '#9e2600',
      bellyLit: '#ffa654',
      accentBright: '#ffffff',
      accentMid: '#f4ebe6',
      accentShade: '#dfd0c8',
      nose: '#9c2000',
      shadow: '#000000',
      shadowOpacity: 0.42,
    },
  },
  'origami-paper': {
    ground: '#f2f0ea',
    palette: {
      primaryLit: '#5b5953',
      primaryMid: '#464540',
      primaryDeep: '#34332f',
      primaryShadow: '#22211e',
      bellyLit: '#75726b',
      accentBright: '#ffffff',
      accentMid: '#edeae2',
      accentShade: '#d7d3c8',
      nose: '#1c1b18',
      shadow: INK,
      shadowOpacity: 0.14,
    },
  },
  'origami-night': {
    ground: '#1d253e',
    palette: {
      primaryLit: '#eaf1fe',
      primaryMid: '#cedcf7',
      primaryDeep: '#a9bfe8',
      primaryShadow: '#7c96c9',
      bellyLit: '#ffffff',
      accentBright: '#ffffff',
      accentMid: '#e6effd',
      accentShade: '#c2d3f0',
      nose: '#5a74ab',
      shadow: '#080c18',
      shadowOpacity: 0.38,
    },
  },
  'origami-sage': {
    ground: '#eaf4ee',
    palette: {
      primaryLit: '#44b87b',
      primaryMid: '#2e9e64',
      primaryDeep: '#1f7f4d',
      primaryShadow: '#135a35',
      bellyLit: '#7ad4a4',
      accentBright: '#ffffff',
      accentMid: '#eff8f3',
      accentShade: '#cde5d7',
      nose: '#124d2e',
      shadow: '#0e4227',
      shadowOpacity: 0.14,
    },
  },
  'origami-indigo': {
    ground: '#eef0ff',
    palette: {
      primaryLit: '#6c78f2',
      primaryMid: '#515ee6',
      primaryDeep: '#3d48c9',
      primaryShadow: '#283199',
      bellyLit: '#9ba3fa',
      accentBright: '#ffffff',
      accentMid: '#f2f4ff',
      accentShade: '#d2d7fa',
      nose: '#232a85',
      shadow: '#171e66',
      shadowOpacity: 0.14,
    },
  },
  'origami-rose': {
    ground: '#fdeef2',
    palette: {
      primaryLit: '#f56795',
      primaryMid: '#e8457a',
      primaryDeep: '#c92e62',
      primaryShadow: '#961a44',
      bellyLit: '#fa98b7',
      accentBright: '#ffffff',
      accentMid: '#fdf2f6',
      accentShade: '#f2cdd9',
      nose: '#87163c',
      shadow: '#5c112b',
      shadowOpacity: 0.14,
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

/** One of the five plain app icons on the 1024 px canvas, in the `tile` or `square` framing. */
export function plainFoxSvg(variant, framing = 'tile') {
  const spec = PLAIN_APP_ICONS[variant]
  if (!spec) throw new Error(`Unknown plain app icon variant: ${variant}`)
  if (!['tile', 'square'].includes(framing)) throw new Error(`Unknown framing: ${framing}`)
  const facets = LEAPING_FOX_FACETS.map(
    (f) =>
      `<path d="${f.d}" fill="${spec.fox}" fill-opacity="${f.mono}" stroke="${spec.fox}" stroke-opacity="${round3(f.mono * 0.35)}" stroke-width="0.16" stroke-linejoin="round"/>`,
  ).join('')
  const body =
    `<rect width="100" height="100" fill="${spec.ground}"/>` +
    foldedSheetsMarkup(spec.sheets) +
    `<g transform="translate(0 1.2)">${facets}</g>`
  return tileWrapper(framing, `plainBadgeClip-${variant}`, '', body)
}

/** One of the nine origami app icons on the 1024 px canvas, in the `tile` or `square` framing. */
export function origamiFoxSvg(variant, framing = 'tile') {
  const spec = ORIGAMI_APP_ICONS[variant]
  if (!spec) throw new Error(`Unknown origami app icon variant: ${variant}`)
  if (!['tile', 'square'].includes(framing)) throw new Error(`Unknown framing: ${framing}`)
  const shadow = `<ellipse cx="48.5" cy="84.0" rx="22.0" ry="1.9" fill="${spec.palette.shadow}" opacity="${spec.palette.shadowOpacity}" filter="url(#origamiShadow-${variant})"/>`
  const facets = LEAPING_FOX_FACETS.map((f) => {
    const color = spec.palette[f.role]
    return `<path d="${f.d}" fill="${color}" stroke="${color}" stroke-width="0.24" stroke-linejoin="round"/>`
  }).join('')
  const defs = `<filter id="origamiShadow-${variant}" x="-30%" y="-200%" width="160%" height="500%"><feGaussianBlur stdDeviation="2.0"/></filter>`
  const body =
    `<rect width="100" height="100" fill="${spec.ground}"/>` +
    foldedSheetsMarkup(spec.sheets) +
    `${shadow}\n${facets}`
  return tileWrapper(framing, `origamiBadgeClip-${variant}`, defs, body)
}

/** Any of the selectable app icons (`kettu`, plain, or origami) on the 1024 px canvas. */
export function appIconSvg(variant = 'kettu', framing = 'tile') {
  if (variant === 'kettu') return foxSvg(framing)
  if (Object.hasOwn(ORIGAMI_APP_ICONS, variant)) return origamiFoxSvg(variant, framing)
  return plainFoxSvg(variant, framing)
}

/**
 * The icon's leaping origami fox alone, without tile or ground shadow, cropped cleanly to a square
 * for places that set it beside text or on light and dark backgrounds.
 */
export function foxMarkSvg() {
  return (
    `<svg xmlns="http://www.w3.org/2000/svg" width="648" height="648" viewBox="6 4 88 88">\n` +
    `<defs>${FOX_DEFS}</defs>\n` +
    `<g id="fox">\n  ${renderFoxPaths({ edgeStroke: 'rgba(229,158,112,0.45)' })}\n</g>\n</svg>\n`
  )
}

const FLAT_TONES = {
  light: {
    primaryLit: '#FF7D2E',
    primaryMid: '#FA5815',
    primaryDeep: '#E24108',
    primaryShadow: '#B52B02',
    bellyLit: '#FFA352',
    accentBright: '#FFF4EB',
    accentMid: '#FDE3D2',
    accentShade: '#E8C5B0',
    nose: '#B82800',
  },
  dark: {
    primaryLit: '#FF8D40',
    primaryMid: '#FF6924',
    primaryDeep: '#EB4D10',
    primaryShadow: '#BA3304',
    bellyLit: '#FFB46B',
    accentBright: '#FFFFFF',
    accentMid: '#FFF0E4',
    accentShade: '#E8CFC0',
    nose: '#C42E04',
  },
}

export const FLAT_GROUNDS = ['light', 'dark']

/**
 * The mark drawn flat, without gradients, in the tones for a `light` or `dark` ground.
 */
export function foxFlatSvg(ground = 'light') {
  const tones = FLAT_TONES[ground]
  if (!tones) throw new Error(`Unknown ground: ${ground}`)
  const facets = LEAPING_FOX_FACETS.map((f) => `<path d="${f.d}" fill="${tones[f.role]}"/>\n`).join(
    '',
  )
  return (
    `<svg xmlns="http://www.w3.org/2000/svg" width="648" height="648" viewBox="6 4 88 88">\n` +
    `<g>\n${facets}</g>\n</svg>\n`
  )
}

export const GLYPH_CANVAS = 18
const GLYPH_WIDTH = 16
const LINUX_TRAY_CANVAS = 20
const MENU_BAR_FOX_WIDTH = 18

/**
 * `menubar`, the 18 pt canvas of a macOS template image; `tray`, the fox filling a square;
 * `linux-tray`, a padded 20 pt canvas for Linux tray PNGs.
 */
export const GLYPH_FRAMINGS = ['menubar', 'tray', 'linux-tray']

function trayGlyphGeometry(framing, size) {
  if (!GLYPH_FRAMINGS.includes(framing)) throw new Error(`Unknown framing: ${framing}`)
  const { x0, x1, y0, y1 } = FOX_BOUNDS
  const side =
    framing === 'tray' ? GLYPH_WIDTH : framing === 'linux-tray' ? LINUX_TRAY_CANVAS : GLYPH_CANVAS
  const m = (GLYPH_CANVAS - side) / 2
  const px = size ?? side
  const width = framing === 'menubar' ? MENU_BAR_FOX_WIDTH : GLYPH_WIDTH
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

/** The monochrome layered glyph as SVG text, `size` px wide, in `color`. */
export function glyphSvg(framing = 'menubar', { size, color = '#000' } = {}) {
  return trayGlyphSvg(framing, { size, color })
}

/**
 * The tray's monochrome layered glyph as SVG text, `size` px wide in `color`, pixel-aligned with
 * flat opacity levels so origami folds stay crisp at 16 to 48 px and preserve opacity when tinted.
 */
export function trayGlyphSvg(framing = 'menubar', { size, color = '#000' } = {}) {
  const { side, m, px, transform } = trayGlyphGeometry(framing, size)
  const gray = (level) => {
    const v = Math.round(level * 255)
    return `rgb(${v},${v},${v})`
  }
  const parts = LEAPING_FOX_FACETS.map((f) => `<path d="${f.d}" fill="${gray(f.mono)}"/>`).join('')
  return (
    `<svg xmlns="http://www.w3.org/2000/svg" width="${px}" height="${px}" viewBox="${m} ${m} ${side} ${side}">` +
    `<mask id="glyph" maskUnits="userSpaceOnUse" x="${m}" y="${m}" width="${side}" height="${side}">` +
    `<g transform="${transform}">${parts}</g></mask>` +
    `<rect x="${m}" y="${m}" width="${side}" height="${side}" fill="${color}" mask="url(#glyph)"/></svg>\n`
  )
}

/**
 * Flat multi-tone brand orange tray fox, pixel-aligned on the same grid as `trayGlyphSvg`, for
 * high-contrast rendering on light, dark, colored accent and translucent bars.
 */
export function trayBrandGlyphSvg(framing = 'menubar', { size } = {}) {
  const { side, m, px, transform } = trayGlyphGeometry(framing, size)
  const parts = LEAPING_FOX_FACETS.map((f) => `<path d="${f.d}" fill="${f.trayBrand}"/>`).join('')
  return (
    `<svg xmlns="http://www.w3.org/2000/svg" width="${px}" height="${px}" viewBox="${m} ${m} ${side} ${side}">` +
    `<g transform="${transform}">${parts}</g></svg>\n`
  )
}
