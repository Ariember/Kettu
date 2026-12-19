// Only an explicit Theme Home edit may retrieve the user's own checked
// theme.css draft. The package stylesheet is never returned to the renderer.
import { randomUUID } from 'node:crypto'
import { THEME_CSS_MAX_BYTES } from '@shared/theme-css'
import { emptyThemeTweak } from '@shared/theme-tweaks'
import type { ThemeStore } from '../../../src/host-services/themes'
import { PreviewError } from './protocol'

export class ThemeCssDraft {
  private draft?: { id: string; revision: string; text: string }

  clear() {
    this.draft = undefined
  }

  private async read(store: ThemeStore, id: string) {
    const value = await store.readTweakCss(id)
    if (!value && store.state().tweaks?.[id]?.hasCss) throw new PreviewError('conflict')
    return value
  }

  async open(store: ThemeStore, id: string) {
    const text = await this.read(store, id)
    this.draft = { id, revision: randomUUID(), text }
    return { cssDraft: { ...this.draft } }
  }

  async save(store: ThemeStore, id: string, revision: unknown, cssText: unknown) {
    if (typeof cssText !== 'string' || typeof revision !== 'string')
      throw new PreviewError('invalid_request')
    if (
      !this.draft ||
      this.draft.id !== id ||
      this.draft.revision !== revision ||
      this.draft.text !== (await this.read(store, id))
    )
      throw new PreviewError('conflict')
    if (new TextEncoder().encode(cssText).byteLength > THEME_CSS_MAX_BYTES)
      return { cssIssue: { code: 'file-too-large', line: 1 } } as const
    // setTweak uses validateThemeCss with the actual checked asset inventory,
    // a file-count budget and a package byte budget before touching disk.
    const tweak = store.state().tweaks?.[id]?.tweak ?? emptyThemeTweak()
    const result = await store.setTweak(id, { tweak, cssText })
    if (!result.ok) {
      const { code, line } = result.error
      return { cssIssue: { code, line } } as const
    }
    this.draft = { id, revision: randomUUID(), text: cssText.trim() ? cssText : '' }
    return { savedCss: { id, revision: this.draft.revision } } as const
  }
}
