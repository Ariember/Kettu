import { createContext, useContext, type MouseEvent } from 'react'
import { create } from 'zustand'
import { parseHttpUrl } from '@renderer/lib/web-address'
import { errorMessage } from '@renderer/lib/host'
import { useSettingsStore } from '@renderer/stores/settings'
import { asksBeforeOpening, linkSite, rememberSite } from './link-open'
import { SessionIdContext } from './media/grants'

/**
 * Session-scoped sources intercept links without widening media-grant scope.
 */
export const LinkSessionContext = createContext<string | null>(null)

/**
 * Resolves the owning session for link routing: an explicit id (including explicit `null`) wins,
 * then `LinkSessionContext`, then `SessionIdContext`.
 */
export function useLinkSessionId(explicit?: string | null): string | null {
  const fromLink = useContext(LinkSessionContext)
  const fromMedia = useContext(SessionIdContext)
  return explicit !== undefined ? explicit : (fromLink ?? fromMedia)
}

/** Pending confirmation shown by the global `LinkConfirmHost`. */
export interface LinkConfirmRequest {
  key: number
  url: string
  open: boolean
}

export const useLinkConfirmStore = create<{ request: LinkConfirmRequest | null }>(() => ({
  request: null,
}))

/** Closes the global "Open link?" dialog while keeping it mounted for its exit transition. */
export function closeLinkConfirm(): void {
  useLinkConfirmStore.setState((s) => (s.request ? { request: { ...s.request, open: false } } : s))
}

/** Only a confirmed link can change the remembered sites. */
export function confirmLinkOpen(remember: boolean): void {
  const request = useLinkConfirmStore.getState().request
  if (!request?.open) return
  if (remember) rememberDestination(request.url)
  openBrowserLink(request.url)
}

function askLinkConfirm(url: string): void {
  useLinkConfirmStore.setState((s) => ({
    request: {
      key: (s.request?.key ?? 0) + 1,
      url,
      open: true,
    },
  }))
}

/** Opens an already approved HTTP(S) link in a new tab. */
export function openBrowserLink(url: string): void {
  if (parseHttpUrl(url)) window.open(url, '_blank', 'noreferrer')
}

/** Apply the user's confirmation policy to links from replies, chips, menus and terminals. */
export function openSessionLink(url: string, ask: (url: string) => void = askLinkConfirm): boolean {
  if (!parseHttpUrl(url)) return false
  if (asksBeforeOpening(url, useSettingsStore.getState().settings.thread)) ask(url)
  else openBrowserLink(url)
  return true
}

export interface SessionLinkOptions {
  /** Runs when an http(s) link click is intercepted, e.g. to dismiss a popover or hover card. */
  onOpen?: () => void
}

/** Handles a primary click on a session-associated anchor through `openSessionLink`. */
export function handleSessionLinkClick(
  event: Pick<MouseEvent<HTMLElement>, 'button' | 'defaultPrevented' | 'preventDefault'>,
  url: string,
  options?: SessionLinkOptions,
): void {
  if (event.defaultPrevented || event.button !== 0 || !parseHttpUrl(url)) return
  event.preventDefault()
  options?.onOpen?.()
  openSessionLink(url)
}

/** Handles a middle click on a session-associated anchor through `openSessionLink`. */
export function handleSessionLinkAuxClick(
  event: Pick<MouseEvent<HTMLElement>, 'button' | 'defaultPrevented' | 'preventDefault'>,
  url: string,
  options?: SessionLinkOptions,
): void {
  if (event.defaultPrevented || event.button !== 1 || !parseHttpUrl(url)) return
  event.preventDefault()
  options?.onOpen?.()
  openSessionLink(url)
}

/** Props for an `<a>` associated with a session so clicks route through `openSessionLink`. */
export function sessionLinkProps(url: string, options?: SessionLinkOptions) {
  return {
    href: url,
    rel: 'noreferrer',
    onClick: (event: MouseEvent<HTMLAnchorElement>) => handleSessionLinkClick(event, url, options),
    onAuxClick: (event: MouseEvent<HTMLAnchorElement>) =>
      handleSessionLinkAuxClick(event, url, options),
  } as const
}

/** Remembers where the link's site opens from now on, for the dialog's "Always open". */
export function rememberDestination(url: string): void {
  const site = linkSite(url)
  if (!site) return
  const { settings, update } = useSettingsStore.getState()
  update({
    thread: { alwaysOpenIn: rememberSite(settings.thread.alwaysOpenIn, site, 'browser') },
  }).catch((e: unknown) =>
    console.warn(`Could not remember where ${site} opens: ${errorMessage(e)}`),
  )
}
