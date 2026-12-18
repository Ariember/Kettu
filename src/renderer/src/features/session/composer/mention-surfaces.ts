// Terminals and devices come from their own stores. The session host reports browser tabs.

import { useEffect, useMemo } from 'react'
import type { SessionBrowserTab } from '@shared/browser'
import { useDevicesStore } from '@renderer/stores/devices'
import {
  ensureSessionBrowserTabs,
  loadSessionBrowserTabs,
  useSessionBrowserTabsStore,
} from '@renderer/stores/session-browser-tabs'
import { mentionTerminalsOf, useTerminalsStore } from '@renderer/stores/terminals'
import { panelSession } from '@renderer/stores/view'
import { surfaceMention, type MentionItem, type MentionSurfaces } from './chips'

/** A browser tab row offered in the composer's `@` mention popover. */
export interface BrowserTabMentionRow {
  browserTab: true
  id: string
  name: string
  url: string | null
  active: boolean
  /** The token inserted after `@`, e.g. `page:t1`. */
  mention: string
}

function pagesOf(sessionId: string | null): MentionItem[] {
  if (!sessionId) return []
  const tabs = useSessionBrowserTabsStore.getState().bySession[sessionId] ?? []
  return tabs.map((tab) => ({
    id: tab.id,
    name: tab.title || tab.url || tab.id,
  }))
}

function devicesOf(sessionId: string | null): MentionItem[] {
  if (!sessionId) return []
  return useDevicesStore
    .getState()
    .devices.filter((device) => device.sessionId === sessionId)
    .map((device) => ({ id: device.id, name: device.name }))
}

/** Filters a session's browser tabs for the composer `@` mention query. */
export function matchBrowserTabMentions(
  tabs: readonly SessionBrowserTab[],
  query: string,
): BrowserTabMentionRow[] {
  const needle = query.trim().toLowerCase()
  const rows: BrowserTabMentionRow[] = []
  for (const tab of tabs) {
    const name = tab.title || tab.url || tab.id
    const mention = surfaceMention('page', tab.id).slice(1)
    if (needle !== '') {
      const hay = `${name}\n${tab.url ?? ''}\n${mention}\npage browser tab`.toLowerCase()
      if (!hay.includes(needle)) continue
    }
    rows.push({
      browserTab: true,
      id: tab.id,
      name,
      url: tab.url,
      active: tab.active,
      mention,
    })
  }
  return rows
}

/** The resources a panel can mention, including terminals from a new session draft. */
export function mentionSurfacesOf(panel: string | null): MentionSurfaces {
  const sessionId = panel ? panelSession(panel) : null
  return {
    terminal: mentionTerminalsOf(useTerminalsStore.getState().byId, panel),
    page: pagesOf(sessionId),
    device: devicesOf(sessionId),
  }
}

/** `mentionSurfacesOf` as a hook, which changes only when what it lists changes. */
export function useMentionSurfaces(panel: string | null): MentionSurfaces {
  const sessionId = panel ? panelSession(panel) : null
  const terminals = useTerminalsStore((s) => JSON.stringify(mentionTerminalsOf(s.byId, panel)))
  const reportedPages = useSessionBrowserTabsStore((s) =>
    JSON.stringify(
      sessionId
        ? (s.bySession[sessionId] ?? []).map((tab) => [tab.id, tab.title || tab.url || tab.id])
        : [],
    ),
  )
  useEffect(() => {
    if (sessionId) ensureSessionBrowserTabs(sessionId)
  }, [sessionId])
  const devices = useDevicesStore((s) =>
    JSON.stringify(
      sessionId
        ? s.devices.filter((d) => d.sessionId === sessionId).map((d) => [d.id, d.name])
        : [],
    ),
  )
  return useMemo(() => {
    const items = (json: string) =>
      (JSON.parse(json) as [string, string][]).map(([id, name]) => ({ id, name }))
    return {
      terminal: JSON.parse(terminals) as MentionItem[],
      page: items(reportedPages),
      device: items(devices),
    }
  }, [terminals, reportedPages, devices])
}

const NO_TAB_ROWS: BrowserTabMentionRow[] = []

/** Refresh the session's reported tabs when the mention picker opens. */
export function useMentionBrowserTabs(
  panel: string | null,
  query: string | null,
): BrowserTabMentionRow[] {
  const sessionId = panel && query !== null ? panelSession(panel) : null
  const tabs = useSessionBrowserTabsStore((s) => (sessionId ? s.bySession[sessionId] : undefined))
  useEffect(() => {
    if (sessionId) void loadSessionBrowserTabs(sessionId)
  }, [sessionId])
  return useMemo(
    () => (tabs && query !== null ? matchBrowserTabMentions(tabs, query) : NO_TAB_ROWS),
    [tabs, query],
  )
}
