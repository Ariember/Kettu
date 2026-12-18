// Tracks `document.hidden` so infinite CSS animations and ticking UI timers pause while a window
// is hidden or minimized and immediately catch up when it becomes visible again.

const listeners = new Set<(hidden: boolean) => void>()
let listening = false

export function isPageHidden(): boolean {
  return typeof document !== 'undefined' && document.hidden === true
}

function handleVisibilityChange(): void {
  const hidden = isPageHidden()
  for (const listener of listeners) listener(hidden)
}

function ensureListener(): void {
  if (
    listening ||
    typeof document === 'undefined' ||
    typeof document.addEventListener !== 'function'
  ) {
    return
  }
  document.addEventListener('visibilitychange', handleVisibilityChange)
  listening = true
}

function maybeRemoveListener(): void {
  if (!listening || listeners.size > 0) return
  if (typeof document !== 'undefined' && typeof document.removeEventListener === 'function') {
    document.removeEventListener('visibilitychange', handleVisibilityChange)
  }
  listening = false
}

/** Subscribes to page visibility transitions (`document.hidden`). */
export function subscribePageVisibility(listener: (hidden: boolean) => void): () => void {
  listeners.add(listener)
  ensureListener()
  return () => {
    listeners.delete(listener)
    maybeRemoveListener()
  }
}

/**
 * Mirrors `document.hidden` onto `<html data-page-hidden="">` so global CSS can pause infinite
 * decorative animations while the window is offscreen.
 */
export function followPageVisibility(): () => void {
  const sync = (hidden: boolean): void => {
    if (typeof document !== 'undefined' && document.documentElement) {
      if (hidden) document.documentElement.dataset.pageHidden = ''
      else delete document.documentElement.dataset.pageHidden
    }
  }
  sync(isPageHidden())
  return subscribePageVisibility(sync)
}

const blurListeners = new Set<(blurred: boolean) => void>()

export function isWindowBlurred(): boolean {
  return (
    typeof document !== 'undefined' &&
    document.documentElement?.hasAttribute('data-window-blurred') === true
  )
}

/** Subscribes to OS window blur state transitions mirrored onto `<html data-window-blurred="">`. */
export function subscribeWindowBlurred(listener: (blurred: boolean) => void): () => void {
  blurListeners.add(listener)
  return () => {
    blurListeners.delete(listener)
  }
}

/**
 * Mirrors the window's system focus onto `<html data-window-blurred="">`, which pauses the same
 * decorative loops: while any loop runs the compositor draws every vsync, even at a lower rate.
 */
export function setWindowBlurred(blurred: boolean): void {
  if (typeof document === 'undefined' || !document.documentElement) return
  const prev = document.documentElement.hasAttribute('data-window-blurred')
  if (prev === blurred) return
  document.documentElement.toggleAttribute('data-window-blurred', blurred)
  for (const listener of blurListeners) listener(blurred)
}

function isEmbeddedFrameFocused(): boolean {
  if (typeof document === 'undefined') return false
  const tag = document.activeElement?.tagName
  return tag === 'IFRAME'
}

function hasDocumentFocus(): boolean {
  return (
    typeof document !== 'undefined' &&
    typeof document.hasFocus === 'function' &&
    document.hasFocus()
  )
}

/** Focus inside an embedded preview still counts as focus within the page. */
export function followWindowFocus(): () => void {
  if (typeof window === 'undefined' || typeof document === 'undefined') return () => {}

  let blurTimer: ReturnType<typeof setTimeout> | null = null
  const clearBlurTimer = (): void => {
    if (blurTimer !== null) {
      clearTimeout(blurTimer)
      blurTimer = null
    }
  }
  const onFocus = (): void => {
    clearBlurTimer()
    setWindowBlurred(false)
  }
  const onBlur = (): void => {
    clearBlurTimer()
    blurTimer = setTimeout(() => {
      blurTimer = null
      if (hasDocumentFocus() || isEmbeddedFrameFocused()) {
        setWindowBlurred(false)
        return
      }
      setWindowBlurred(true)
    }, 0)
  }
  const unsubVisibility = subscribePageVisibility((hidden) => {
    clearBlurTimer()
    if (!hidden && (hasDocumentFocus() || isEmbeddedFrameFocused())) {
      setWindowBlurred(false)
    }
  })

  setWindowBlurred(!hasDocumentFocus() && !isEmbeddedFrameFocused())
  window.addEventListener('focus', onFocus)
  window.addEventListener('blur', onBlur)
  document.addEventListener('focusin', onFocus)
  return () => {
    clearBlurTimer()
    unsubVisibility()
    window.removeEventListener('focus', onFocus)
    window.removeEventListener('blur', onBlur)
    document.removeEventListener('focusin', onFocus)
  }
}
