import { syncSwitchingThemeStyles } from '@renderer/lib/conditional-styles'
import { invalidateThemeNoMotion } from '@renderer/lib/theme-no-motion'

export type ColorMode = 'light' | 'dark'

let shown: ColorMode | undefined
let switches = 0

/**
 * Shows `mode` on <html>, every color in the same frame: while it switches, elements' own
 * transitions wait (globals.css), so none lands after the rest. With `fade`, the window
 * cross-fades from the old colors as a view transition.
 */
export function showColorMode(mode: ColorMode, fade: boolean): void {
  if (mode === shown) return
  shown = mode
  const root = document.documentElement
  const current = ++switches
  const flip = (): void => {
    syncSwitchingThemeStyles(true)
    root.dataset.switchingTheme = ''
    root.dataset.theme = mode
    invalidateThemeNoMotion()
  }
  // Only after a frame has drawn the new colors, or releasing them would start the transitions.
  const release = (): void => {
    requestAnimationFrame(() =>
      requestAnimationFrame(() => {
        if (current !== switches) return
        delete root.dataset.switchingTheme
        syncSwitchingThemeStyles(false)
      }),
    )
  }
  if (fade && typeof document.startViewTransition === 'function') {
    const transition = document.startViewTransition(flip)
    // Skipping a transition rejects ready, but the DOM update still finishes.
    void Promise.allSettled([transition.ready, transition.finished]).then(release)
  } else {
    flip()
    release()
  }
}
