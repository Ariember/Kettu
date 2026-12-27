import { setImmediate } from 'node:timers/promises'
import { drawPage } from '@shared/diagram/drawing'
import { parseDiagram } from '@shared/diagram/format'
import { DARK_PALETTE, LIGHT_PALETTE } from '@shared/diagram/palette'
import { diagramSvg, type DiagramSvg } from '@shared/diagram/svg'
import type { WireArtifactContent } from './live-artifacts'

// Keep the original viewBox, but bound the raster surface for widely spaced nodes.
function previewSvg({ svg, width, height }: DiagramSvg): string {
  const scale = Math.min(1, 2048 / Math.max(width, height))
  if (scale === 1) return svg
  const w = Math.max(1, Math.round(width * scale))
  const h = Math.max(1, Math.round(height * scale))
  return svg.replace(/width="\d+" height="\d+"/, 'width="' + w + '" height="' + h + '"')
}

export async function diagramPreview(
  text: string,
  maxBytes: number,
  maxSourceChars: number,
): Promise<WireArtifactContent> {
  const parsed = parseDiagram(text)
  if ('problems' in parsed) return { kind: 'empty', reason: 'invalid_content' }
  const pages = []
  let size = 0
  for (const page of parsed.diagram.pages) {
    await setImmediate()
    const drawing = drawPage(page)
    const light = diagramSvg(page, LIGHT_PALETTE, drawing)
    const dark = diagramSvg(page, DARK_PALETTE, drawing)
    const preview = {
      name: page.name,
      light: previewSvg(light),
      dark: previewSvg(dark),
      width: light.width,
      height: light.height,
    }
    size += Buffer.byteLength(JSON.stringify(preview))
    if (size > maxBytes) return { kind: 'tooLarge', size, maxBytes }
    pages.push(preview)
  }
  // The source is optional. A partial or oversized editor draft must never
  // replace the complete file, or crowd the rendered pages out of the response.
  const editable =
    text.length <= maxSourceChars && size + Buffer.byteLength(JSON.stringify(text)) <= maxBytes
  return { kind: 'diagram', pages, ...(editable ? { rawJson: text } : {}) }
}

export async function diagramCover(
  text: string,
  theme: 'light' | 'dark',
  maxBytes: number,
): Promise<string | null> {
  const parsed = parseDiagram(text)
  const page = 'diagram' in parsed ? parsed.diagram.pages[0] : null
  if (!page) return null
  await setImmediate()
  const palette = theme === 'dark' ? DARK_PALETTE : LIGHT_PALETTE
  const svg = previewSvg(diagramSvg(page, palette, drawPage(page)))
  return Buffer.byteLength(svg) <= maxBytes ? svg : null
}
