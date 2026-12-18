import { useMemo, useRef, useState, type MouseEvent, type ReactNode } from 'react'
import {
  Download01Icon,
  FolderOpenIcon,
  Link01Icon,
  LinkSquare02Icon,
} from '@hugeicons/core-free-icons'
import { HugeiconsIcon } from '@hugeicons/react'
import { useTranslation } from 'react-i18next'
import type { IconGapProps } from '@shared/markdown-icon-link-gap'
import {
  ContextMenu,
  ContextMenuContent,
  ContextMenuItem,
  ContextMenuTrigger,
} from '@renderer/components/ui/context-menu'
import { fileManagerName, isMod, isWeb } from '@renderer/lib/platform'
import { openFile, revealFolder } from '@renderer/stores/files'
import {
  canDownloadFromProject,
  downloadHostArchive,
  downloadHostFile,
  downloadProjectArchive,
  downloadProjectFile,
  transferHostIdOf,
} from '@renderer/stores/transfers'
import { isDetectedDirectory, type FilePreviewSource } from './file-hover-cache'
import {
  formatFileTarget,
  formatLineRange,
  normalizeLineRange,
  shouldReadAsText,
} from './file-hover-model'
import { FileHoverPreview } from './file-hover-preview'
import { fileLinkActions, fileLinkClickTarget } from './file-link-actions'
import { FileTypeIcon } from './file-type-icon'
import type { AgentFileRef, FileRef } from './file-refs'
import {
  copyFilePathText,
  hostFilePath,
  openFileInDefaultApp,
  showFileInManager,
} from './operations'
import { nameOf } from './paths'

/**
 * The chip both kinds of file reference draw, like the thread's links: the file's icon and name
 * over one line, with an interactive scrollable hover preview on hover-capable desktops. A plain
 * click opens it in Kettu's Files pane, and a Mod-click (Cmd on macOS, Ctrl elsewhere) opens a
 * local file with the system's default app. A right click offers to open with the default app and
 * show the file in the file manager, which only this computer's files can do, and to copy its path.
 */
function FileChip({
  path,
  line,
  endLine = null,
  folder = false,
  label: customLabel,
  projectPath,
  hostFile,
  previewSource,
  onOpen,
  onOpenEntry = null,
  onDetectedFolder,
  onDownload = null,
  'data-icon-gap-start': iconGapStart,
  'data-icon-gap-end': iconGapEnd,
}: {
  path: string
  line: number | null
  endLine?: number | null
  /** 是否以文件夹样式与交互渲染（文件夹图标、目录悬浮预览与文件树定位）。 */
  folder?: boolean
  /** Optional custom display text from a Markdown link; falls back to filename and line suffix. */
  label?: ReactNode
  projectPath: string
  /** The file's path as its host writes it, without any line suffix. */
  hostFile: string
  previewSource: FilePreviewSource
  onOpen: (() => void) | null
  onOpenEntry?: ((path: string, folder: boolean) => void) | null
  onDetectedFolder?: () => void
  onDownload?: (() => void) | null
} & IconGapProps) {
  const { t } = useTranslation('files')
  const [menuOpen, setMenuOpen] = useState(false)
  const [hoverOpen, setHoverOpen] = useState(false)
  const triggerRef = useRef<HTMLButtonElement>(null)
  // A wrapped inline reference has a box per line; anchor the preview to the first line.
  const firstLine = useMemo(
    () => ({
      getBoundingClientRect: () =>
        triggerRef.current?.getClientRects()[0] ??
        triggerRef.current?.getBoundingClientRect() ??
        new DOMRect(),
      get contextElement() {
        return triggerRef.current ?? undefined
      },
    }),
    [],
  )
  const range = folder ? null : normalizeLineRange(line, endLine)
  const lineLabel = formatLineRange(range)
  const target = formatFileTarget(path, range)
  const { localFile } = fileLinkActions({ projectPath, hostFile, web: isWeb })
  const handleMenuOpenChange = (next: boolean) => {
    setMenuOpen(next)
    if (next) setHoverOpen(false)
  }
  const handleClick = (event: MouseEvent<HTMLButtonElement>) => {
    setHoverOpen(false)
    if (fileLinkClickTarget({ localFile, mod: isMod(event) }) === 'default-app') {
      event.preventDefault()
      // 文件夹无法通过默认应用打开，Mod+点击改为在系统文件管理器中定位显示。
      if (folder) showFileInManager(localFile!)
      else openFileInDefaultApp(localFile!)
      return
    }
    if (onOpen) onOpen()
    else if (folder && localFile) showFileInManager(localFile)
  }
  const trigger = (
    <ContextMenuTrigger
      className="select-auto"
      render={
        <button
          ref={triggerRef}
          type="button"
          data-file-ref=""
          data-folder-ref={folder ? '' : undefined}
          data-icon-gap-start={iconGapStart}
          data-icon-gap-end={iconGapEnd}
          title={hoverOpen || menuOpen ? undefined : target}
          aria-label={t('link.open', { target })}
          onClick={handleClick}
        />
      }
    />
  )
  const label = (
    /* A button lays out as an inline block, so the line is drawn by an inline span inside it,
       at the same depth as a link's. */
    <span data-kettu-slot="link" className="thread-link">
      <FileTypeIcon
        path={path}
        folder={folder}
        className="relative -top-[1.5px] mr-1.5 inline-block size-4 align-middle"
      />
      {customLabel !== undefined ? (
        customLabel
      ) : (
        <>
          {nameOf(path)}
          {lineLabel && <span className="text-tertiary">:{lineLabel}</span>}
        </>
      )}
    </span>
  )
  return (
    <ContextMenu open={menuOpen} onOpenChange={handleMenuOpenChange}>
      <FileHoverPreview
        source={previewSource}
        path={path}
        range={range}
        kind={folder ? 'folder' : 'file'}
        onOpen={onOpen}
        onOpenEntry={onOpenEntry}
        onDetectedFolder={onDetectedFolder}
        open={hoverOpen}
        onOpenChange={setHoverOpen}
        suppressed={menuOpen}
        anchor={firstLine}
        trigger={trigger}
      >
        {label}
      </FileHoverPreview>
      <ContextMenuContent className="min-w-56">
        {localFile && (
          <>
            {!folder && (
              <ContextMenuItem onClick={() => openFileInDefaultApp(localFile)}>
                <HugeiconsIcon icon={LinkSquare02Icon} strokeWidth={1.9} aria-hidden />
                {t('preview.openWithDefault')}
              </ContextMenuItem>
            )}
            <ContextMenuItem onClick={() => showFileInManager(localFile)}>
              <HugeiconsIcon icon={FolderOpenIcon} strokeWidth={1.9} aria-hidden />
              {t('preview.showIn', { name: fileManagerName() })}
            </ContextMenuItem>
          </>
        )}
        {onDownload && (
          <ContextMenuItem onClick={onDownload}>
            <HugeiconsIcon icon={Download01Icon} strokeWidth={1.9} aria-hidden />
            {folder ? t('transfer.downloadZip') : t('transfer.download')}
          </ContextMenuItem>
        )}
        <ContextMenuItem onClick={() => copyFilePathText(hostFile)}>
          <HugeiconsIcon icon={Link01Icon} strokeWidth={1.9} aria-hidden />
          {t('tree.copyPath')}
        </ContextMenuItem>
      </ContextMenuContent>
    </ContextMenu>
  )
}

/**
 * A file reference in a reply, drawn like the thread's links: the file's icon and name over one
 * line, with a scrollable preview on hover on desktop. It opens the file in the Files pane at its
 * line.
 */
export function FileLink({
  file,
  label,
  'data-icon-gap-start': iconGapStart,
  'data-icon-gap-end': iconGapEnd,
}: { file: FileRef & { projectPath: string }; label?: ReactNode } & IconGapProps) {
  const fileRoot = file.root ?? file.projectPath
  const targetKey = `${fileRoot}\0${file.path}`
  const [detectedFolderKey, setDetectedFolderKey] = useState<string | null>(null)
  const range = normalizeLineRange(file.line, file.endLine)
  const previewSource = useMemo<FilePreviewSource>(
    () => ({
      kind: 'project',
      projectPath: fileRoot,
      path: file.path,
      ...(!file.folder && shouldReadAsText(file.path, range) && { asText: true }),
    }),
    [fileRoot, file.path, file.folder, range],
  )
  const isFolder =
    file.folder === true || detectedFolderKey === targetKey || isDetectedDirectory(previewSource)
  const rootOption = file.root ? { root: file.root } : undefined
  return (
    <FileChip
      path={file.path}
      line={file.line}
      endLine={file.endLine ?? null}
      folder={isFolder}
      label={label}
      projectPath={fileRoot}
      hostFile={hostFilePath(fileRoot, file.path)}
      previewSource={previewSource}
      onOpen={
        isFolder
          ? () => revealFolder(file.projectPath, file.path, rootOption)
          : () => openFile(file.projectPath, file.path, file.line, { preview: true, ...rootOption })
      }
      onOpenEntry={(entryPath, entryFolder) => {
        if (entryFolder) revealFolder(file.projectPath, entryPath, rootOption)
        else openFile(file.projectPath, entryPath, null, { preview: true, ...rootOption })
      }}
      onDetectedFolder={() => setDetectedFolderKey(targetKey)}
      onDownload={
        canDownloadFromProject(fileRoot)
          ? isFolder
            ? () => void downloadProjectArchive(fileRoot, [file.path])
            : () => void downloadProjectFile(fileRoot, file.path)
          : null
      }
      data-icon-gap-start={iconGapStart}
      data-icon-gap-end={iconGapEnd}
    />
  )
}

/** A link to a file or folder of the session agent's own folder, drawn the same; files open read-only. */
export function AgentFileLink({
  file,
  label,
  'data-icon-gap-start': iconGapStart,
  'data-icon-gap-end': iconGapEnd,
}: { file: AgentFileRef; label?: ReactNode } & IconGapProps) {
  const targetKey = `${file.sessionId}\0${file.path}`
  const [detectedFolderKey, setDetectedFolderKey] = useState<string | null>(null)
  const previewSource = useMemo<FilePreviewSource>(
    () => ({ kind: 'agent', sessionId: file.sessionId, path: file.path }),
    [file.sessionId, file.path],
  )
  const isFolder =
    file.folder === true || detectedFolderKey === targetKey || isDetectedDirectory(previewSource)
  return (
    <FileChip
      path={file.path}
      line={file.line}
      endLine={file.endLine ?? null}
      folder={isFolder}
      label={label}
      projectPath={file.projectPath}
      hostFile={file.path}
      previewSource={previewSource}
      onOpen={
        isFolder
          ? null
          : () =>
              openFile(file.projectPath, file.path, file.line, {
                preview: true,
                agent: { sessionId: file.sessionId, agentId: file.agentId },
              })
      }
      onDetectedFolder={() => setDetectedFolderKey(targetKey)}
      onDownload={(() => {
        if (!canDownloadFromProject(file.projectPath)) return null
        const hostId = transferHostIdOf(file.projectPath)
        if (!hostId) return null
        return isFolder
          ? () => void downloadHostArchive(hostId, [file.path])
          : () => void downloadHostFile(hostId, file.path)
      })()}
      data-icon-gap-start={iconGapStart}
      data-icon-gap-end={iconGapEnd}
    />
  )
}
