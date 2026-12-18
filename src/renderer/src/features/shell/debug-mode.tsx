import { useEffect } from 'react'
import { Bug01Icon } from '@hugeicons/core-free-icons'
import { useTranslation } from 'react-i18next'
import { Icon } from '@renderer/components/affect/app-shell'
import { Tooltip, TooltipContent, TooltipTrigger } from '@renderer/components/ui/tooltip'
import { TITLE_BUTTON } from '@renderer/features/shell/title-button'
import { useDebugStore } from '@renderer/stores/debug'
import { openSettings } from '@renderer/stores/view'

/**
 * Debug mode's mark among the corner's controls, there for the whole debug run; it opens Settings ›
 * Advanced, which lists the ports and restarts normally.
 */
export function DebugMarker() {
  const { t } = useTranslation('shell')
  const on = useDebugStore((s) => s.status.on)
  // A head in the corner keeps clear of one more control.
  useEffect(() => {
    document.documentElement.toggleAttribute('data-debug', on)
  }, [on])
  if (!on) return null
  return (
    <Tooltip>
      <TooltipTrigger
        render={
          <button
            type="button"
            data-debug-marker=""
            aria-label={t('debugMode.label')}
            onClick={() => openSettings('advanced')}
            className={TITLE_BUTTON}
          />
        }
      >
        <Icon icon={Bug01Icon} size={16} />
      </TooltipTrigger>
      <TooltipContent className="px-2.25 py-1.5">{t('debugMode.tooltip')}</TooltipContent>
    </Tooltip>
  )
}
