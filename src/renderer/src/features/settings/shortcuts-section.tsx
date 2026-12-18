import { useMemo, useState } from 'react'
import { KeyboardIcon } from '@hugeicons/core-free-icons'
import { useTranslation } from 'react-i18next'
import {
  CUSTOMIZABLE_SHORTCUTS,
  findAllShortcutConflicts,
  isCustomizedShortcut,
  resetAllShortcuts,
  type CustomizableShortcutId,
  type ShortcutGroupName,
} from '@shared/shortcuts'
import { errorMessage } from '@renderer/lib/host'
import { platform } from '@renderer/lib/platform'
import { useSettingsStore } from '@renderer/stores/settings'
import { ControlError, SetButton } from './controls'
import type { GroupDef, RowDef, SectionDef } from './model'
import { ShortcutRecorderControl } from './shortcuts-rows'

const GROUPS: readonly ShortcutGroupName[] = ['general', 'sessions', 'composer', 'terminal']

const visibleDefs = CUSTOMIZABLE_SHORTCUTS.filter((def) => !def.desktopOnly)

export function useShortcutsSection(): SectionDef {
  const { t } = useTranslation('settings')
  const overrides = useSettingsStore((s) => s.settings.shortcuts?.overrides)
  const [recordingId, setRecordingId] = useState<CustomizableShortcutId | null>(null)
  const [resetError, setResetError] = useState<string | null>(null)
  const [resetting, setResetting] = useState(false)
  const customizedCount = useMemo(
    () => visibleDefs.filter((def) => isCustomizedShortcut(def.id, overrides, platform)).length,
    [overrides],
  )

  const persistedConflicts = useMemo(
    () => findAllShortcutConflicts(overrides, platform, { desktop: false }),
    [overrides],
  )

  const resetAll = () => {
    setRecordingId(null)
    setResetError(null)
    setResetting(true)
    useSettingsStore
      .getState()
      .update({ shortcuts: { overrides: resetAllShortcuts() } })
      .catch((error: unknown) => setResetError(errorMessage(error)))
      .finally(() => setResetting(false))
  }

  const groupMap = new Map<ShortcutGroupName, GroupDef>()
  for (const name of GROUPS) {
    groupMap.set(name, {
      id: name,
      label: t(`shortcuts.groups.${name}`),
      ...(name === 'general'
        ? {
            description:
              customizedCount > 0
                ? t('shortcuts.customizedCount', { count: customizedCount })
                : t('shortcuts.recordGuide'),
            actions: (
              <div className="flex items-center gap-2">
                <ControlError error={resetError} />
                <SetButton
                  size="sm"
                  disabled={customizedCount === 0 || resetting}
                  onClick={resetAll}
                >
                  {t('shortcuts.resetAll')}
                </SetButton>
              </div>
            ),
          }
        : {}),
    })
  }

  const rows: RowDef[] = visibleDefs.map((def) => ({
    id: `shortcut-${def.id}`,
    setting: `shortcuts.${def.id}`,
    group: groupMap.get(def.group),
    render: () => (
      <ShortcutRecorderControl
        def={def}
        recording={recordingId === def.id}
        persistedConflict={persistedConflicts[def.id]}
        onRecordingChange={setRecordingId}
      />
    ),
  }))

  return {
    id: 'shortcuts',
    title: t('sections.shortcuts'),
    description: t('pages.shortcuts'),
    icon: KeyboardIcon,
    rows,
  }
}
