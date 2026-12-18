import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useId,
  useLayoutEffect,
  useRef,
  useState,
} from 'react'
import { create } from 'zustand'
import { setBackLayer } from './back-layers'

export interface OverlayOptions {
  /** Whether an outside click dismisses this overlay. */
  dismissible?: boolean
  /** Modal dialogs also take part in mobile back navigation. */
  modal?: boolean
}

interface OverlayStore {
  dismissible: Record<string, true>
  /** Keep a hover-opened sidebar visible while any overlay is active. */
  holding: Record<string, true>
  set(id: string, open: boolean, options?: OverlayOptions): void
}

export const useOverlayStore = create<OverlayStore>()((set) => ({
  dismissible: {},
  holding: {},
  set(id, open, options) {
    const wantDismissible = open && Boolean(options?.dismissible)
    set((s) => {
      const hadDismissible = Boolean(s.dismissible[id])
      const hadHolding = Boolean(s.holding[id])
      if (hadDismissible === wantDismissible && hadHolding === open) return s

      const nextDismissible =
        hadDismissible === wantDismissible ? s.dismissible : { ...s.dismissible }
      if (wantDismissible) nextDismissible[id] = true
      else delete nextDismissible[id]

      const nextHolding = hadHolding === open ? s.holding : { ...s.holding }
      if (open) nextHolding[id] = true
      else delete nextHolding[id]

      return { dismissible: nextDismissible, holding: nextHolding }
    })
  },
}))

/** Reports an overlay's open state directly when it does not wrap a Base UI Root handler. */
export function useOverlayPresence(shown: boolean, options?: OverlayOptions): void {
  const id = useId()
  const dismissible = Boolean(options?.dismissible)
  useEffect(() => {
    if (!shown) return
    useOverlayStore.getState().set(id, true, { dismissible })
    return () => useOverlayStore.getState().set(id, false)
  }, [id, shown, dismissible])
}

function createEscapeDetails(): {
  reason: 'escape-key'
  event: Event
  cancel: () => void
  allowPropagation: () => void
  isCanceled: boolean
  isPropagationAllowed: boolean
  trigger: undefined
} {
  const event =
    typeof KeyboardEvent === 'function'
      ? new KeyboardEvent('keydown', { key: 'Escape', cancelable: true })
      : ({} as Event)
  return {
    reason: 'escape-key',
    event,
    cancel() {
      this.isCanceled = true
    },
    allowPropagation() {
      this.isPropagationAllowed = true
    },
    isCanceled: false,
    isPropagationAllowed: false,
    trigger: undefined,
  }
}

/**
 * Enclosing overlay host callback so nested dismissible or modal overlays (`Combobox`, `Select`,
 * `DropdownMenu`, `ContextMenu`, nested `Popover`, `Dialog`) report their open state synchronously
 * to an ancestor popup (such as `Popover`), keeping nested interactions from dismissing the host.
 */
export const OverlayHostContext = createContext<((id: string, open: boolean) => void) | null>(null)

/** Reports a root's open state to the store, and hands Base UI a change handler of its own. */
export function useOverlayRoot<Details>(
  open: boolean | undefined,
  defaultOpen: boolean | undefined,
  onOpenChange?: (open: boolean, details: Details) => void,
  options?: OverlayOptions,
): (open: boolean, details: Details) => void {
  const id = useId()
  const [self, setSelf] = useState(open ?? defaultOpen ?? false)
  const shown = open ?? self
  useOverlayPresence(shown, options)
  const notifyHost = useContext(OverlayHostContext)
  const change = useCallback(
    (next: boolean, details: Details) => {
      onOpenChange?.(next, details)
      if (!(details as { isCanceled?: boolean } | undefined)?.isCanceled) {
        setSelf(next)
      }
    },
    [onOpenChange],
  )
  const changeRef = useRef(change)
  useEffect(() => {
    changeRef.current = change
  }, [change])
  const trackBack = Boolean(options?.dismissible || options?.modal)
  useLayoutEffect(() => {
    if (!shown || !trackBack || !notifyHost) return
    notifyHost(id, true)
    return () => notifyHost(id, false)
  }, [id, shown, trackBack, notifyHost])
  useEffect(() => {
    if (!shown || !trackBack) return
    setBackLayer(id, true, () => {
      changeRef.current(false, createEscapeDetails() as Details)
    })
    return () => setBackLayer(id, false)
  }, [id, shown, trackBack])
  return change
}
