import { describe, expect, it } from 'vitest'
import {
  fullSidebarOrder,
  isDefaultSidebar,
  isSidebarOrder,
  isSidebarPageList,
  readSidebarOrder,
  readSidebarPages,
  SIDEBAR_PAGES,
} from './sidebar-pages'

describe('the order of the sidebar’s pages', () => {
  it('keeps a custom order of Kettu pages as it was', () => {
    const order = ['usage', 'marketplace', 'overview', 'routines', 'artifacts', 'remoteDesktop']
    expect(readSidebarOrder(order)).toEqual(order)
    expect(isSidebarOrder(order)).toBe(true)
  })

  it('drops legacy plugin slot entries safely and restores missing Kettu pages at their default place', () => {
    const stored = [
      'usage',
      'p0123456789ab/board',
      'overview',
      'artifacts',
      'routines',
      'marketplace',
    ]
    expect(readSidebarPages(stored)).toEqual([
      'usage',
      'overview',
      'artifacts',
      'routines',
      'marketplace',
    ])
    expect(readSidebarOrder(stored)).toEqual([
      'usage',
      'remoteDesktop',
      'overview',
      'artifacts',
      'routines',
      'marketplace',
    ])
  })

  it('puts a page the order does not name yet at its end', () => {
    const order = ['usage', 'overview'] as const
    expect(fullSidebarOrder(order, [...SIDEBAR_PAGES])).toEqual([
      'usage',
      'overview',
      'artifacts',
      'routines',
      'marketplace',
      'remoteDesktop',
    ])
  })

  it('refuses an order that drops, repeats, or introduces unknown pages', () => {
    expect(isSidebarOrder([...SIDEBAR_PAGES])).toBe(true)
    expect(isSidebarOrder([...SIDEBAR_PAGES.slice(1)])).toBe(false)
    expect(isSidebarOrder(['usage', ...SIDEBAR_PAGES])).toBe(false)
    expect(isSidebarOrder([...SIDEBAR_PAGES, 'later-page'])).toBe(false)
    expect(isSidebarOrder([...SIDEBAR_PAGES, 'p0123456789ab/board'])).toBe(false)
    expect(isSidebarPageList(['usage', 'marketplace'])).toBe(true)
    expect(isSidebarPageList(['p0123456789ab/board', 'usage'])).toBe(false)
    expect(isSidebarPageList(['newSession'])).toBe(false)
  })

  it('knows the order it first comes in', () => {
    expect(isDefaultSidebar([...SIDEBAR_PAGES], [])).toBe(true)
    expect(isDefaultSidebar(['usage', ...SIDEBAR_PAGES.filter((p) => p !== 'usage')], [])).toBe(
      false,
    )
    expect(isDefaultSidebar([...SIDEBAR_PAGES], ['usage'])).toBe(false)
  })
})
