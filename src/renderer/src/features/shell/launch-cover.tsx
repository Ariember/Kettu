import { useEffect, useRef } from 'react'
import { AnimatePresence, motion } from 'motion/react'
import { useTranslation } from 'react-i18next'
import { BrandFox } from '@renderer/components/brand'
import { preloadWhenIdle } from '@renderer/features/session/markdown/preload'
import { useLaunchCoverShown } from './use-launch-cover'

// --duration-slow and --ease-out-quart.
const SLOW = 0.3
const EASE = [0.165, 0.84, 0.44, 1] as const

/**
 * Hides the whole window until launch knows what to show: the fox breathing on the window's
 * background, fading out over the shell laid out beneath. A failed load lifts it for the main
 * area's Retry.
 */
export function LaunchCover({ onExitComplete }: { onExitComplete?: () => void }) {
  const { t } = useTranslation('shell')
  const shown = useLaunchCoverShown()
  useLifted(shown)
  return (
    <AnimatePresence onExitComplete={onExitComplete}>
      {shown && (
        <motion.div
          key="launch-cover"
          role="status"
          exit={{ opacity: 0 }}
          transition={{ duration: SLOW, ease: EASE }}
          className="fixed inset-0 z-50 flex items-center justify-center bg-sidebar pb-10"
        >
          <BrandFox className="size-14 animate-breathe" />
          <span className="sr-only">{t('launch.starting')}</span>
        </motion.div>
      )}
    </AnimatePresence>
  )
}

/** Load the thread renderers when idle after the first launch. */
function useLifted(shown: boolean) {
  const lifted = useRef(false)
  useEffect(() => {
    if (shown || lifted.current) return
    lifted.current = true
    preloadWhenIdle()
  }, [shown])
}
