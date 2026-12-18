import { useViewStore } from '@renderer/stores/view'
import { useNarrowWindow } from './narrow'

/** While the sidebar is hidden or in a drawer, headers leave room for the corner controls. */
export function useCornered(): boolean {
  const collapsed = useViewStore((s) => s.sidebarCollapsed)
  const narrow = useNarrowWindow()
  return collapsed || narrow
}
