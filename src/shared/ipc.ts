import type { AccountStatus } from './account'
import type { AgentsApi, HostMethod } from './agent-host'
import type {
  ArtifactImportKind,
  ArtifactImportResult,
  ThumbnailPage,
  ThumbnailPart,
} from './artifacts'
import type { PageErrorMessage, SelectMessage } from './artifact-runtime/page-messages'
import type { ArtifactExportFormat } from './artifact-types'
import type { GrantedAttachment } from './attachments'
import type { ConfigSyncApi } from './config-sync'
import type { DebugStatus } from './debug'
import type { ComputerPermissionKind, ComputerUseStatus } from './computer-use'
import type { FileAccessStatus } from './file-access'
import type { EditorApp, EditorList } from './editors'
import type { AttentionNotice } from './attention'
import type { BusySession, BusyTerminal } from './host-control'
import type { HostSessionChange } from './host-sessions'
import type { Locale } from './locale'
import type { MarketKeysPatch, MarketKeyState } from './marketplace'
import type { CarriedMedia } from './media'
import type { NotificationSoundPreset, NotificationSoundScenario } from './notification-sounds'
import type { Platform } from './platform'
import type { DeviceActivity } from './remote/activity'
import type { HostAdminMethod, JoinedDevice, JoinedVia } from './remote/host-admin'
import type {
  DiscoveredHosts,
  DiscoveryRequestEvent,
  PairGroup,
  RemoteOffer,
} from './remote/discovery'
import type {
  HostPairingState,
  HostPairStart,
  HostRelayRoute,
  HostsStatus,
  SshAddress,
  SshConfigHosts,
  SshManageResult,
} from './remote/hosts'
import type { PairingState } from './remote/pairing'
import type { RedeemShortPairingResult, ShortPairingCode } from './remote/short-pairing'
import type { DirectAddress } from './remote/protocol'
import type { RemoteStatus } from './remote/status'
import type { DiscoveredLoopbackPort, UserForwardsStatus } from './remote/user-forwards'
import type { HostInboxStatus } from './remote/inbox'
import type {
  ClientForwardTunnel,
  DownloadRemoteArchiveInput,
  DownloadRemoteFileInput,
  OpenClientTunnelInput,
  RemoteTransferItem,
  UploadRemoteFileInput,
} from './remote/transfers'
import type {
  AddOwnRelayInput,
  OwnRelayCheck,
  OwnRelayInput,
  UpdateOwnRelayInput,
} from './remote/own-relay'
import type { AgentColor, RelayRoutingMode, SettingsFile, SettingsPatch } from './settings'
import type {
  ShareAccess,
  SharingConnectResult,
  SharingOpenResult,
  SharingResult,
  SharingStatus,
  SharingTarget,
} from './sharing'
import type {
  ManagedSshServer,
  SshAuditQuery,
  SshAuditRecord,
  SshBatchImportOptions,
  SshBulkUpdatePatch,
  SshCredentialMeta,
  SshCredentialUpsertInput,
  SshImportCandidate,
  SshKeyFileInspection,
  SshServerUpsertInput,
  SshTrustHostKeyEntry,
  SshVaultSnapshot,
} from './ssh-vault'
import type {
  CleanableStorageCategoryId,
  StorageCleanResult,
  StorageScanResult,
} from './storage-cleanup'
import type { AgentProvidersApi } from './agent-providers'
import type { ProvidersApi } from './providers'
import type { TerminalMethod, TerminalsApi } from './terminal-host'
import type { DeviceCaptureKind, DevicesApi } from './device-host'
import type { RemoteDesktopApi, RemoteDesktopRemoteMethod } from './remote-desktop'
import type { PreparedReport, ReportFileView, ReportRequest, ReportSubmitResult } from './report'
import type {
  ThemePackageExportOptions,
  ThemePackageExportResult,
  ThemeTweakAssetCategory,
  ThemeTweakAssetResult,
  ThemeTweakSaveInput,
  ThemeTweakSaveResult,
} from './theme-tweaks'
import type { ThemeInstallResult, ThemeMarketplaceInstallResult, ThemesState } from './themes'
import type { NativePluginId, NativePluginRecord, NativePluginsSnapshot } from './native-plugins'
import type { AgentId, HarnessId } from './thread'
import type {
  BetaVerificationSnapshot,
  BetaVoteRequest,
  ReleaseHighlightRequestOptions,
  ReleaseNotes,
  ReleaseNotesRange,
  ReleaseNotesRangeRequestOptions,
  ReleaseNotesRequestOptions,
  UpdateStatus,
} from './updates'

/** Optional configuration passed when creating an added agent. */
export interface AddAgentOptions {
  sharedConfig?: boolean
}

/** How a host of the account is connected to: alone, or in a batch under one code. */
export interface DiscoveredPairOptions {
  group?: PairGroup
}

export interface AppInfo {
  name: string
  version: string
  /** The system and its version, then the architecture, as a bug report names them. */
  system: string
  userDataPath: string
  /** The folder of the log files; absent from hosts older than it. */
  logsPath?: string
  isPackaged: boolean
}

/** Steps to reproduce being recorded, in Unix milliseconds. */
export interface ReportRecording {
  startedAt: number
  endsAt: number
}

/** A bundle prepared, or why not: too large for the range and extras chosen, or failed. */
export type ReportPrepareResult =
  { ok: true; report: PreparedReport } | { ok: false; reason: 'too_large' | 'failed' }

/** Something the user did in a window, for the log: ids, counts and switches, never text. */
export interface ActionReport {
  at: number
  name: string
  data?: Record<string, string | number | boolean | null>
}

/** What a restart would stop, as the update dialog shows it. */
export interface RunningWork {
  sessions: BusySession[]
  terminals: BusyTerminal[]
  /** Linux systemd 服务下为 true，说明重启会通过 KillMode=mixed 一并终止服务 cgroup 内的残留后台进程。 */
  systemdCgroupKill?: boolean
}

/** Navigation targets for web notifications, push messages and problem recordings. */
export type AppCommand =
  | { kind: 'open-settings'; section?: string; row?: string }
  | { kind: 'open-session'; sessionId: string; entryId?: string }
  | { kind: 'open-task'; taskId: string }
  | { kind: 'open-routines' }
  | { kind: 'open-usage' }
  | { kind: 'report-problem'; span?: { from: number; to: number } }

/**
 * `artifact:open`: the artifact's origin URL, without a query, or why it cannot be shown:
 * `not_found` when the host does not know it, `unavailable` when the host cannot answer now,
 * `preview_only` in a client that cannot frame it, as the hosted web client, which shows its preview.
 */
export type ArtifactOpenResult =
  { url: string } | { failed: 'not_found' | 'unavailable' | 'preview_only' }

/** A frame of an artifact tried to leave its origin for an http(s) address, which never loads. */
export interface ArtifactBlockedEvent {
  origin: string // the artifact's, as `artifact:open` gave it, without the path
  url: string
  /** The frame the app holds tried it, and shows an error page now, so the app loads it again. */
  reload: boolean
}

/** The process of an artifact's frame stopped, so the frame shows nothing until it reloads. */
export interface ArtifactStoppedEvent {
  origin: string
}

/** A frame the app's page holds on an artifact origin loaded an error answer instead of its page. */
export interface ArtifactFrameFailedEvent {
  origin: string
  /** The address the frame loaded, its file's. */
  url: string
  /** The answer's HTTP status: 404 for a file the host cannot read, 503 for a host not reached. */
  status: number
}

/** A frame the app's page holds on an artifact origin loaded another page, as a link in it led. */
export interface ArtifactNavigatedEvent {
  origin: string
  /** The address the frame loaded. */
  url: string
}

/** A page on an artifact origin the window opened reported a pick; the page's data, checked. */
export interface ArtifactSelectedEvent {
  origin: string // as `artifact:open` gave it, without the path
  message: SelectMessage
}

/** An uncaught error of a page's own script, from a frame of an origin the window opened. */
export interface ArtifactPageErrorEvent {
  origin: string // as `artifact:open` gave it, without the path
  message: PageErrorMessage
}

/** One page of a canvas, by the protocol's numbers, at its own size, for `artifact:png`. */
export interface ArtifactPngPage {
  page: { group: number; index: number; file?: string } | null
  width: number
  height: number
}

export interface ThemeAssetPayload {
  mimeType: string
  dataBase64: string
}

export interface PowerState {
  onBattery: boolean
  lowPower: boolean
}

export interface HostPairingEvent {
  pairId: number
  pairing: HostPairingState
}

export interface RemotePairingEvent {
  codeId: number
  pairing: PairingState
}

/** The web client's typed bridge to the connected host. */
export interface KettuApi {
  /** The system of the device the page runs on, which picks the shortcuts' modifier. */
  platform: Platform
  client: 'web'
  /** The hosted web client, signed in to a Kettu account and reaching its hosts through the relay. */
  hosted?: true
  /** The web client a relay the owner runs serves, with no account: it reaches hosts through it. */
  relayPage?: true
  /** The web client's own build version, set only by the web build. */
  clientVersion?: string
  /** The system of the host whose paths the page shows: this computer's, or the one connected. */
  hostPlatform(): Platform
  /** The interface language the system's preferred languages pick, for Language › System. */
  systemLocale: Locale
  app: {
    getInfo(): Promise<AppInfo>
    /** Reloads the current app window without restarting background hosts. */
    reloadWindow(): void
    onCommand(listener: (command: AppCommand) => void): () => void
    /** A session's turn ended, failed or waits for the user while this window is in front. */
    onAttention(listener: (notice: AttentionNotice) => void): () => void
  }
  artifacts: {
    /** Lets the window frame the artifact, if the host knows it. */
    open(id: string): Promise<ArtifactOpenResult>
    /** Undoes one `open`, once the frame is gone. */
    close(url: string): Promise<void>
    /**
     * A version's card image as a `data:` URL, or null when it could not render. A canvas passes
     * its pages laid out, which the host cannot find without parsing the HTML.
     */
    thumbnail(id: string, version: number, layout: ThumbnailPage[] | null): Promise<string | null>
    /**
     * The image of one frame, one slide, or a document in one theme, as a `data:` URL; null when
     * it could not render, or the version has no such part.
     */
    partThumbnail(id: string, version: number, part: ThumbnailPart): Promise<string | null>
    /** Opens a copy of the version in the default browser, outside the app's isolation. */
    openExternal(id: string, version: number): Promise<void>
    /** Selects a copy of the version in the system file manager, as `openExternal` would open it. */
    reveal(id: string, version: number): Promise<void>
    /**
     * Asks where to save the version: its HTML file, or a folder for its files when it has
     * several. The path written, true where a browser saved it, or false when the user cancelled.
     */
    export(id: string, version: number): Promise<string | boolean>
    /**
     * Asks where to save a typed version in one of its type's formats, converted on the host:
     * one file, or a folder for Markdown with pictures. Resolves as `export` does. `sheet` is the
     * workbook's sheet a CSV holds, from 0; the first when left out.
     */
    exportAs(
      id: string,
      version: number,
      format: ArtifactExportFormat,
      sheet?: number,
    ): Promise<string | boolean>
    /**
     * Asks for an HTML file or a folder with an `index.html` and makes it an artifact in the
     * project, or in No project when null; null when the user cancelled.
     */
    import(project: string | null, kind: ArtifactImportKind): Promise<ArtifactImportResult>
    onBlocked(listener: (event: ArtifactBlockedEvent) => void): () => void
    onStopped(listener: (event: ArtifactStoppedEvent) => void): () => void
    onFrameFailed(listener: (event: ArtifactFrameFailedEvent) => void): () => void
    /** A page the app's own frames loaded, as a link in an artifact's page led. */
    onNavigated(listener: (event: ArtifactNavigatedEvent) => void): () => void
    /** A page's pick, from a frame of an origin this window opened. */
    onSelected(listener: (event: ArtifactSelectedEvent) => void): () => void
    /** The errors of the pages' own scripts in frames of the origins this window opened. */
    onPageError(listener: (event: ArtifactPageErrorEvent) => void): () => void
    /**
     * Renders a page of the version at its own size, apart from the window, and saves it as a PNG
     * where the user says; false when they cancelled. Only a desktop host renders one.
     */
    png(
      id: string,
      version: number,
      page: ArtifactPngPage['page'],
      size: { width: number; height: number },
      name: string,
    ): Promise<boolean>
    /** Renders a page as `png` does and hands its image back, base64, for a message to an agent. */
    pageImage(
      id: string,
      version: number,
      page: ArtifactPngPage['page'],
      size: { width: number; height: number },
    ): Promise<string | null>
  }
  /** Account actions. A client without local account access rejects these calls. */
  account: {
    /** Cached account status. */
    status(): Promise<AccountStatus>
    /** Reads the account again; a sign-in the service ended comes back signed out, saying why. */
    check(): Promise<AccountStatus>
    signIn(): Promise<AccountStatus>
    cancelSignIn(): Promise<AccountStatus>
    /** Signs out at the service and forgets the sign-in here. */
    signOut(): Promise<AccountStatus>
    /**
     * The hosted web client's other way out, for a shared computer: asks the hosts to remove this
     * browser, signs out, and clears all the browser keeps; the page then starts over.
     */
    signOutAndClear?(): Promise<void>
    onChanged(listener: (status: AccountStatus) => void): () => void
  }
  /** Publishing artifacts online. The host keeps the account token and makes the requests. */
  sharing: {
    status(): Promise<SharingStatus>
    /** Reads the Kettu account's pages and storage from the service again. */
    refresh(): Promise<SharingStatus>
    /**
     * Checks the token with Cloudflare and connects the account it reaches; with an account ID, the
     * one chosen.
     */
    connect(token: string, accountId: string | null): Promise<SharingConnectResult>
    /** Forgets the account and its token; published pages stay as they are. */
    remove(): Promise<SharingStatus>
    /**
     * Publishes to the target, at the level a Kettu page takes; an artifact already published is
     * updated where it lives.
     */
    publish(
      id: string,
      version: number,
      target: SharingTarget,
      access: ShareAccess,
    ): Promise<SharingResult>
    /** Puts the version on the artifact's page, at the same URL. */
    update(id: string, version: number): Promise<SharingResult>
    /** Changes who can open a Kettu page, at the same URL. */
    setAccess(id: string, access: ShareAccess): Promise<SharingResult>
    /** Draws a Kettu page a new access code. */
    newCode(id: string): Promise<SharingResult>
    /** An address that opens the page for its publisher, without its code or a sign-in. */
    openLink(id: string): Promise<SharingOpenResult>
    /** How many people look at the artifact's page on Kettu now; null when nobody can say. */
    visitors(id: string): Promise<number | null>
    unpublish(id: string): Promise<SharingResult>
    /** Turns publishing to Kettu on its own on or off, which also answers its one-time notice. */
    setAuto(enabled: boolean): Promise<SharingResult>
    onChanged(listener: (status: SharingStatus) => void): () => void
  }
  /** The Marketplace's keys, which the host keeps apart from its settings and never hands back. */
  marketplace: {
    /**
     * Fills or clears the inputs of a server already in the settings' `marketplace.mcp`; null
     * clears one. Answers which inputs of each server are set.
     */
    setKeys(patch: MarketKeysPatch): Promise<MarketKeyState>
    setAgentEnv(agentId: string, variable: string, value: string | null): Promise<void>
  }
  /** Host-local Managed SSH Servers vault, shared credentials, import and audit log. */
  sshVault: {
    get(): Promise<SshVaultSnapshot>
    setEnabled(enabled: boolean): Promise<SshVaultSnapshot>
    upsertServer(input: SshServerUpsertInput): Promise<ManagedSshServer>
    bulkUpdateServers(ids: string[], patch: SshBulkUpdatePatch): Promise<SshVaultSnapshot>
    deleteServers(ids: string[]): Promise<SshVaultSnapshot>
    trustHostKeys(entries: SshTrustHostKeyEntry[]): Promise<SshVaultSnapshot>
    upsertCredential(input: SshCredentialUpsertInput): Promise<SshCredentialMeta>
    deleteCredential(id: string): Promise<SshVaultSnapshot>
    discoverConfig(): Promise<
      { state: 'ok'; candidates: SshImportCandidate[] } | { state: 'failed'; reason: string }
    >
    importServers(
      candidates: SshImportCandidate[],
      options?: SshBatchImportOptions,
    ): Promise<{ imported: ManagedSshServer[]; skipped: string[] }>
    queryAudit(query?: SshAuditQuery): Promise<SshAuditRecord[]>
    exportAudit(): Promise<string>
    openConfig(serverId?: string): Promise<void>
    chooseKeyFile(defaultPath?: string): Promise<string | null>
    inspectKeyFile(filePath: string): Promise<SshKeyFileInspection>
    onChanged(listener: (snapshot: SshVaultSnapshot) => void): () => void
  }
  /** Remote access: devices paired with this computer, and pairing more. */
  remote: {
    status(): Promise<RemoteStatus>
    /** Opens a pairing code for this page; null while remote access is not on. */
    pair(): Promise<number | null>
    /** Add device closed, which voids its code. */
    closePairing(codeId: number): Promise<void>
    /** Adds the device the code paired, under `name`, or rejects it. */
    answerPairing(codeId: number, add: boolean, name: string): Promise<void>
    /** Mints a best-effort 8-character short code for a pairing link; null when cloud is off or unreachable. */
    createShortCode(link: string, expiresAt: number): Promise<ShortPairingCode | null>
    /** Exchanges a user-entered 8-character short code for its underlying pairing link. */
    redeemShortCode(code: string): Promise<RedeemShortPairingResult>
    /** Revokes a minted 8-character short code early (best-effort). */
    revokeShortCode(code: string): Promise<void>
    /** The discovery request waiting for the owner's answer, if any. */
    pendingDiscovery(): Promise<DiscoveryRequestEvent | null>
    /**
     * Adds the device of a discovery request, under `name`, or turns it down; `gone` when it was
     * answered elsewhere first, or ended.
     */
    answerDiscovery(requestId: number, add: boolean, name: string): Promise<'gone' | null>
    onDiscovery(listener: (event: DiscoveryRequestEvent) => void): () => void
    /** The host reports a new device connection to the client. */
    onDeviceJoined(listener: (joined: { device: JoinedDevice; via: JoinedVia }) => void): () => void
    /** Whether to ask about letting another client of the account use this computer. */
    offer(): Promise<RemoteOffer | null>
    answerOffer(clientId: string, turnOn: boolean): Promise<void>
    onOffer(listener: (offer: RemoteOffer | null) => void): () => void
    /** Null once renamed, else why not. */
    renameDevice(id: string, name: string): Promise<'not_renamed' | null>
    /** Removes the device and ends its sessions at once; null once removed, else why not. */
    removeDevice(id: string): Promise<'not_removed' | null>
    /** The device's activity of the last 30 days, newest first. */
    activity(id: string): Promise<DeviceActivity[]>
    /** Removes every device and gives this computer a new identity. */
    reset(): Promise<void>
    /** Tries the direct connections' port again. */
    retryDirect(): Promise<void>
    /** Tries every relay again. */
    retryRelay(): Promise<void>
    /** Measures latency to every official relay region on the host. */
    measureRelays(): Promise<void>
    /**
     * Checks the owner's own relay and its key, and makes it the one in use once both pass; the
     * key is written to the host alone and never read back.
     */
    useOwnRelay(input: OwnRelayInput): Promise<OwnRelayCheck>
    /** Validates and adds a new self-hosted relay entry, storing its access key under its own ID. */
    addOwnRelay(input: AddOwnRelayInput): Promise<OwnRelayCheck>
    /** Updates an existing self-hosted relay entry (name, URL, pin, key, or enabled toggle). */
    updateOwnRelay(input: UpdateOwnRelayInput): Promise<OwnRelayCheck>
    /** Removes a saved self-hosted relay entry and immediately purges its access key. */
    removeOwnRelay(id: string): Promise<void>
    /** Updates the host's priority order across `'official'`, `'community'`, and `'own:<id>'` slots. */
    reorderRelays(order: string[]): Promise<void>
    /** Switches the host's relay routing mode between `'priority'` and `'auto'`. */
    setRelayMode(mode: RelayRoutingMode): Promise<void>
    /** 读取本机端口隧道开关与当前活跃隧道列表。 */
    userForwardsStatus(): Promise<UserForwardsStatus>
    /** 一键断开本机全部活跃端口隧道。 */
    disconnectAllUserForwards(): Promise<UserForwardsStatus>
    /** 读取本机文件收件箱目录、磁盘余量与最近接收记录。 */
    inboxStatus(): Promise<HostInboxStatus>
    /** 弹出系统目录选择器修改本机文件收件箱目录；取消返回 null。 */
    chooseInboxDir(): Promise<HostInboxStatus | null>
    /** 在系统访达/文件管理器中打开本机文件收件箱目录。 */
    openInboxDir(): Promise<void>
    /** 探测当前主机本机活跃回环监听端口。 */
    listHostPorts(): Promise<DiscoveredLoopbackPort[]>
    /** 从远端主机下载任意文件到本地（桌面端弹出保存框；Web 端直接触发浏览器流式下载）。 */
    downloadFile(input: DownloadRemoteFileInput): Promise<{ transferId: string } | null>
    /** 从远端主机将单个目录或多个文件流式打包下载为 ZIP。 */
    downloadArchive(input: DownloadRemoteArchiveInput): Promise<{ transferId: string } | null>
    /** 选择本地文件流式上传到远端主机收件箱或指定目录。 */
    uploadFile(input: UploadRemoteFileInput): Promise<{ transferIds: string[] } | null>
    /** 取消正在进行的文件/目录传输。 */
    cancelTransfer(transferId: string): Promise<void>
    /** 打开本机回环端口 -> 远端主机端口的内置转发隧道（仅桌面端）。 */
    openTunnel(input: OpenClientTunnelInput): Promise<ClientForwardTunnel>
    /** 关闭一条内置转发隧道。 */
    closeTunnel(tunnelId: string): Promise<void>
    /** 列举当前打开的内置转发隧道。 */
    listTunnels(hostId?: string): Promise<ClientForwardTunnel[]>
    /** 探测指定已配对远端主机上的活跃回环监听端口。 */
    discoverPorts(hostId: string): Promise<DiscoveredLoopbackPort[]>
    onChanged(listener: (status: RemoteStatus) => void): () => void
    onUserForwardsChanged(listener: (status: UserForwardsStatus) => void): () => void
    onInboxChanged(listener: (status: HostInboxStatus) => void): () => void
    onTransferEvent(listener: (item: RemoteTransferItem) => void): () => void
    onPairing(listener: (event: RemotePairingEvent) => void): () => void
  }
  /** 工作环境配置 E2EE 云同步。 */
  configSync: ConfigSyncApi
  /** Other hosts this computer connects to as a device. */
  hosts: {
    status(): Promise<HostsStatus>
    /**
     * Pairs with the host of a pasted link, unless it is no link or this computer's own. When
     * `hostId` is given, rejects links belonging to any other host.
     */
    pair(link: string, hostId?: string): Promise<HostPairStart>
    /** The machines of the user's SSH config, resolved by the system's ssh. */
    sshConfig(): Promise<SshConfigHosts>
    /** Adds the machine at an SSH address over the system's ssh, unless it is no SSH address. */
    addSsh(address: SshAddress): Promise<HostPairStart>
    /** A key file's path from the system's file dialog, or null when none was chosen. */
    chooseKeyFile(): Promise<string | null>
    /** Add host closed: a pairing not yet added ends. */
    closePairing(pairId: number): Promise<void>
    /** The account's hosts this computer may pair with. */
    discover(): Promise<DiscoveredHosts>
    /** Pairs with a host `discover` listed. */
    pairDiscovered(relayId: string, options?: DiscoveredPairOptions): Promise<HostPairStart>
    /** Whether the code on both screens is the same; false ends the pairing. */
    matchPairing(pairId: number, match: boolean, reverse?: boolean): Promise<void>
    /** Renames this computer on a connected host; null once renamed, else why not. */
    rename(id: string, name: string): Promise<'not_connected' | null>
    /** Sets or clears a local display name for a known host; null once saved, else why not. */
    setDisplayName(id: string, name: string | null): Promise<'unknown_host' | null>
    setAddresses(id: string, addresses: DirectAddress[]): Promise<'unknown_host' | null>
    /** Sets the per-host relay route preference ('auto', 'own', or 'official'). */
    setRelayRoute(id: string, route: HostRelayRoute): Promise<'unknown_host' | null>
    /** Forgets the host here; nothing changes on it. Null once forgotten, else why not. */
    remove(id: string): Promise<'unknown_host' | null>
    /** Tries the hosts not connected now, without waiting for the next try. */
    retry(): Promise<void>
    /** Measures latency to all official relay regions and known hosts' own relays. */
    measureRelays(): Promise<void>
    /** Installs this computer's version on a host added over SSH, then connects to it again. */
    updateSsh(id: string): Promise<SshManageResult>
    /** Reaches a host added over SSH at another address, once it reaches the same daemon there. */
    changeSsh(id: string, address: SshAddress): Promise<SshManageResult>
    /** Tries a host added over SSH now; settles once the try did. */
    reconnect(id: string): Promise<SshManageResult>
    /** Uninstalls Kettu from a host added over SSH, its data too with `data`, then forgets it. */
    uninstall(id: string, data: boolean): Promise<SshManageResult>
    onChanged(listener: (status: HostsStatus) => void): () => void
    onPairing(listener: (event: HostPairingEvent) => void): () => void
    /**
     * A request to a connected host's agent host or terminal host, or an owner's call to its
     * parent, which rejects as `agents.request` does; one for a host whose first connection is
     * under way waits for it a while.
     */
    request(
      hostId: string,
      method: HostMethod | HostAdminMethod | TerminalMethod | RemoteDesktopRemoteMethod,
      params: unknown,
    ): Promise<unknown>
    /** Each host's events, and whether its session opened, ended or must be read again. */
    onSession(listener: (hostId: string, change: HostSessionChange) => void): () => void
  }
  settings: {
    get(): Promise<SettingsFile>
    update(patch: SettingsPatch): Promise<SettingsFile>
    onChanged(listener: (settings: SettingsFile) => void): () => void
    /** Adds an agent to a multi-agent harness, in a folder from `chooseAgentFolder` or a new one. */
    addAgent(
      harnessId: HarnessId,
      name: string,
      folder: string | null,
      options?: AddAgentOptions,
    ): Promise<AgentId>
    renameAgent(agentId: AgentId, name: string): Promise<void>
    /** The dot on an added agent's mark. */
    setAgentColor(agentId: AgentId, color: AgentColor): Promise<void>
    /** Toggles whether an added Antigravity agent links `~/.gemini/config`. */
    setAgentSharedConfig(agentId: AgentId, sharedConfig: boolean): Promise<void>
    removeAgent(agentId: AgentId, trash: boolean): Promise<void>
  }
  /** The host reads and validates themes without exposing a file path. */
  themes: {
    /** Reads the folder again. */
    get(): Promise<ThemesState>
    /** Asks for a theme file and installs it, or names the installed theme it would replace. */
    install(): Promise<ThemeInstallResult>
    /** Asks for a theme package folder and installs it, or names the theme it would replace. */
    installFolder(): Promise<ThemeInstallResult>
    /** Installs the file a `conflict` answer named, in place of the installed theme. */
    replace(token: string): Promise<ThemeInstallResult>
    remove(id: string): Promise<void>
    /** Asks where to save a theme file; the saved file's path, or null when the user cancelled. */
    export(text: string): Promise<string | null>
    /** Shows an installed theme's file in the file manager. */
    reveal(id: string): Promise<void>
    /** Downloads a theme package from the Marketplace, checks it in full, and installs it. */
    installMarketplace(
      listingId: string,
      options?: { update?: boolean; use?: boolean },
    ): Promise<ThemeMarketplaceInstallResult>
    /** Validated `theme.css` text (merged base + tweak) for an active theme, or null when absent. */
    readCss(id: string): Promise<string | null>
    /** User's custom CSS tweak layer for `id`, or empty string when absent. */
    readTweakCss(id: string): Promise<string>
    /** Validated package or tweak TextMate code theme JSON text for an active theme, or null. */
    readCodeTheme(id: string, asset: string): Promise<string | null>
    /** Validates and saves per-theme tweaks (and optional tweak CSS) without mutating base files. */
    setTweak(id: string, input: ThemeTweakSaveInput): Promise<ThemeTweakSaveResult>
    /** Clears all tweaks, custom CSS, and tweak assets for `id` in one step. */
    clearTweak(id: string): Promise<ThemesState>
    /** Picks, validates, and stores a local asset file for a theme tweak. */
    pickTweakAsset(id: string, category: ThemeTweakAssetCategory): Promise<ThemeTweakAssetResult>
    /** Removes a stored tweak asset under `assets/tweaks/`. */
    removeTweakAsset(id: string, asset: string): Promise<ThemesState>
    /** Exports the theme merged with its active tweaks as a validated format 2 folder or `.zip`. */
    exportPackage(options: ThemePackageExportOptions): Promise<ThemePackageExportResult>
    /** Web-only host asset fetch (desktop loads img/font/media through `kettu-theme:`). */
    readAsset?(id: string, asset: string): Promise<ThemeAssetPayload | null>
    /** Switches the app into theme safe mode (built-in Kettu theme). */
    enterSafeMode(): Promise<ThemesState>
    /** Leaves safe mode, optionally keeping the built-in theme as the saved choice. */
    exitSafeMode(keepBuiltin: boolean): Promise<ThemesState>
    onChanged(listener: (state: ThemesState) => void): () => void
  }
  /** Pull request authors' avatars, which the host fetches from GitHub's avatar host. */
  avatars: {
    /** The picture as a data: URL, or null when it is none or did not load. */
    load(url: string): Promise<string | null>
  }
  dialogs: {
    openProject(): Promise<string | null>
    /** 打开原生文件夹选择框选择无项目（Scratch）会话默认根目录。 */
    chooseScratchRoot(defaultPath?: string | null): Promise<string | null>
    chooseRepository(defaultPath?: string | null): Promise<string | null>
    chooseAgentBinary(harnessId: HarnessId): Promise<string | null>
    /** Picks or creates a configuration folder for an agent to add, which `addAgent` accepts. */
    chooseAgentFolder(): Promise<string | null>
    chooseMcpbFile(): Promise<string | null>
    /** Picks a local extension file (.zip, .json, .yaml, .yml, .mcpb) for smart auto-detection. */
    chooseExtensionFile(): Promise<string | null>
    /** Picks a local .zip archive for publishing to the Marketplace. */
    choosePublishZip(): Promise<string | null>
    chooseShell(): Promise<string | null>
    /**
     * Asks where to save a session's conversation as Markdown, named after its title. The path
     * written, true where a browser saved it, or false when the user cancelled.
     */
    exportConversation(title: string, markdown: string): Promise<string | boolean>
    /**
     * Asks where to save a usage export as CSV or JSON. The path written, true where a browser
     * downloaded it, or false when the user cancelled.
     */
    exportUsage(name: string, format: 'csv' | 'json', content: string): Promise<string | boolean>
    /**
     * Asks where to save a Bot's export, a zip its host made. The path written, true where a
     * browser downloaded it, or false when the user cancelled.
     */
    exportBot(name: string, zip: ArrayBuffer): Promise<string | boolean>
    /**
     * Asks where to save a copy of a local Bot's workspace file. Returns true when saved, or false
     * when the user cancelled.
     */
    saveBotFile(botId: string, path: string): Promise<boolean>
  }
  /** Debug mode: this run's ports, and restarting into it or out of it. */
  debug: {
    get(): Promise<DebugStatus>
    restart(debug: boolean): Promise<void>
    onChanged(listener: (status: DebugStatus) => void): () => void
  }
  report: {
    /** Takes the window's screenshot, before the dialog covers it. */
    capture(): Promise<void>
    prepare(request: ReportRequest): Promise<ReportPrepareResult>
    /** A bundle another host built, in base64, kept here like this computer's. */
    adopt(zip: string): Promise<ReportPrepareResult>
    view(id: string, path: string): Promise<ReportFileView>
    /** Asks where to save the zip; resolves to the path, or null if cancelled. */
    save(id: string): Promise<string | null>
    discard(id: string): Promise<void>
    /** Submits a bundle as the user reviewed it, with the sign-in of the host that built it. */
    submit(id: string): Promise<ReportSubmitResult>
    recording(): Promise<ReportRecording | null>
    /** Starts or stops recording steps to reproduce; stopping opens the dialog. */
    record(on: boolean): Promise<ReportRecording | null>
    onRecording(listener: (recording: ReportRecording | null) => void): () => void
    crashNotice(): Promise<number | null>
    dismissCrashNotice(): Promise<void>
  }
  diagnostics: {
    /** Deletes the detailed records; refused while they are on. */
    clearVerbose(): Promise<void>
    /** Adds what the user did to the log, in batches. */
    recordActions(actions: ActionReport[]): void
  }
  /** Lossless local storage scan and safe cleanup (never modifies threads.db). */
  storage: {
    scan(): Promise<StorageScanResult>
    clean(categories: CleanableStorageCategoryId[]): Promise<StorageCleanResult>
  }
  shell: {
    showDataFolder(): Promise<void>
    /** Shows a file or folder in the system file manager; the path must be absolute. */
    showItem(path: string): Promise<void>
    /** Opens an existing local regular file in the system's default app; the path must be absolute. */
    openFile(path: string): Promise<void>
  }
  /** Open in editor: the code editors on this computer, which the host finds and starts by id. */
  editors: {
    /** The known editors installed, then the apps the user chose; icons read from the apps. */
    list(): Promise<EditorList>
    /** Opens a file or folder, by its absolute path, in a listed editor, the last one from then. */
    open(editorId: string, path: string): Promise<void>
    /** Asks for an app and opens the path in it, which `list` offers from then; null if cancelled. */
    choose(path: string): Promise<EditorApp | null>
  }
  /** Actions on a file served on the media scheme, by its URL, or on bytes the thread carries. */
  media: {
    /** Puts the picture on the clipboard as an image. */
    copyImage(source: string | CarriedMedia): Promise<void>
    /** Saves a copy where the save dialog says; false when cancelled. */
    saveAs(source: string | CarriedMedia): Promise<boolean>
    /** Shows the file in the system file manager. */
    reveal(url: string): Promise<void>
    /** Opens the file in the system's default app for it. */
    openExternal(url: string): Promise<void>
  }
  notifications: {
    /** Shows a sample notification at once; false when the system does not support them. */
    test(): Promise<boolean>
    /**
     * Plays a short preview of the scenario's active theme sound (if configured) or built-in
     * notification sound preset; false if muted or unavailable.
     */
    previewSound(
      sound: NotificationSoundPreset,
      scenario?: NotificationSoundScenario,
    ): Promise<boolean>
  }
  /** 客户端原生插件（Tier 3）：按需装卸、启停、独立更新与运行状态订阅。 */
  nativePlugins: {
    list(): Promise<NativePluginRecord[]>
    install(id: NativePluginId): Promise<NativePluginRecord>
    uninstall(id: NativePluginId): Promise<NativePluginRecord>
    setEnabled(id: NativePluginId, enabled: boolean): Promise<NativePluginRecord>
    restart(id: NativePluginId): Promise<NativePluginRecord>
    checkUpdates(id?: NativePluginId | null): Promise<NativePluginRecord[]>
    update(id: NativePluginId): Promise<NativePluginRecord>
    deferUpdate(id: NativePluginId, defer?: boolean): Promise<NativePluginRecord>
    rollback(id: NativePluginId): Promise<NativePluginRecord>
    onChanged(listener: (snapshot: NativePluginsSnapshot) => void): () => void
  }
  updates: {
    getStatus(): Promise<UpdateStatus>
    check(): Promise<UpdateStatus>
    /** Update: downloads, then restarts once the download is ready. */
    download(): Promise<void>
    /** Stops a download that `download()` started. */
    cancel(): Promise<void>
    /** Restart into the ready update, asking first about the work it would stop. */
    restart(): Promise<void>
    /** What a restart would stop now, for the update dialog to show before it asks. */
    runningWork(): Promise<RunningWork>
    /** Restart into the ready update from the dialog that showed the work it stops. */
    restartConfirmed(): Promise<void>
    /** Restart into the ready update by itself once the working sessions finish. */
    restartWhenIdle(): Promise<void>
    /** Stops waiting to restart; the update stays ready. */
    cancelRestartWhenIdle(): Promise<void>
    dismiss(): Promise<void>
    /** Fetches or reads cached Markdown release notes for a specific version. */
    releaseNotes(version: string, options?: ReleaseNotesRequestOptions): Promise<ReleaseNotes>
    /** 聚合获取从当前版本到目标版本区间内的倒序发布说明（支持离线与单版本回退）。 */
    releaseNotesRange(
      version: string,
      options?: ReleaseNotesRangeRequestOptions,
    ): Promise<ReleaseNotesRange>
    /** Fetches the validated highlight screenshot for `(version, lang, theme)` as a `data:` URL, or null. */
    releaseNotesHighlight(
      version: string,
      options: ReleaseHighlightRequestOptions,
    ): Promise<string | null>
    betaStatus(revalidate?: boolean): Promise<BetaVerificationSnapshot>
    betaVote(input: BetaVoteRequest): Promise<BetaVerificationSnapshot>
    dismissBetaPrompt(): Promise<BetaVerificationSnapshot>
    onChanged(listener: (status: UpdateStatus) => void): () => void
    onBetaChanged(listener: (snapshot: BetaVerificationSnapshot) => void): () => void
  }
  /** Agents using the desktop apps of this computer. */
  computer: {
    status(): Promise<ComputerUseStatus>
    requestPermission(kind: ComputerPermissionKind): Promise<void>
    /** The icon of the app at `path`, the bundle on macOS, as a data URL; null when none. */
    appIcon(path: string): Promise<string | null>
  }
  /** macOS Full Disk Access status, System Settings deep link, and Kettu.app drag helper. */
  fileAccess: {
    status(): Promise<FileAccessStatus>
    openSettings(): Promise<void>
    startAppDrag(): Promise<boolean>
  }
  /** What the user chose to attach, granted to the agent host without passing a path. */
  attachments: {
    /** Shows the system's file or folder dialog, opening in `defaultPath`. */
    pick(kind: 'files' | 'folder', defaultPath: string | null): Promise<GrantedAttachment[]>
    /** Dropped or pasted files, in their order; null for one with no file on disk behind it. */
    fromFiles(files: File[]): Promise<(GrantedAttachment | null)[]>
    /**
     * The files and folders a paste carries, copied in the file manager: all of them, from the
     * clipboard, or the paste's own files without a list there. Null when the first has no file
     * on disk behind it, so the paste is an image or text.
     */
    fromClipboard(files: File[]): Promise<GrantedAttachment[]> | null
  }
  agents: AgentsApi
  providers: ProvidersApi
  agentProviders: AgentProvidersApi
  terminals: TerminalsApi
  /** The mobile devices of this computer, through the device host. */
  devices: DevicesApi & {
    onOpened(listener: (event: { sessionId: string; deviceId: string }) => void): () => void
    /**
     * Keeps a screenshot or recording of `device` in Downloads. The path it was written to, or
     * null where the browser saves it and the page never learns where.
     */
    saveCapture(device: string, kind: DeviceCaptureKind, data: ArrayBuffer): Promise<string | null>
  }
  /** Local Remote Desktop host controls and permission probes (`sh.kettu.remote-desktop`). */
  remoteDesktop: RemoteDesktopApi
}
