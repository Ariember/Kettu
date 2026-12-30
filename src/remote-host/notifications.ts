// A host's notifications to its devices: what each device set over the channel, kept with it in
// the device file, what the agent host reports through the host's parent, and the notifier and the
// senders between them, the push gateway's for APNs and Web Push's for browsers. Only a host with
// its Ed25519 key has them, since every push is signed.

import { t } from '@shared/hosts-text'
import type { HostActivitySnapshot } from '@shared/host-control'
import { addLogSecret } from '@shared/log/process-log'
import type { PairedDevice } from '@shared/remote/device'
import type { DiscoveryRequestEvent } from '@shared/remote/discovery'
import {
  DEFAULT_CHOICES,
  encodeSealed,
  followSubjectKey,
  pushTag,
  type DevicePush,
  type NotificationsState,
  type NotificationsUpdate,
  type PushFollowTarget,
  type StoredFollowEnd,
} from '@shared/remote/push'
import type { RelayKey } from '@shared/remote/relay'
import { MAX_WITHDRAWN, type NotificationsWithdrawn } from '@shared/remote/web-push'
import type { LogFn } from '../agent-host/storage'
import { publicKeyBytes, type DeviceStore } from './devices'
import {
  DEVICE_REQUEST_SUBJECT,
  Notifier,
  type Attention,
  type NotifierDevice,
  type PushJob,
} from './notifier'
import { PushSender, type PushSenderOptions, type PushTokenKind } from './push-sender'
import { isUsableSubscription, openWebPushSecrets, storeWebPush } from './web-push'
import { WebPushSender } from './web-push-sender'

export { parseAttention, parseHostActivity, parseWaiting } from './notification-input'

export interface DeviceNotificationsOptions {
  devices: DeviceStore
  key: RelayKey
  hostId: string
  /** The push gateway's origin. */
  url: string
  hostName(): string
  token(): string | null
  /** Signed-in Kettu account id, or null when explicitly signed out; omit when unknown. */
  account?(): string | null
  /** Whether the device shows the session in front now. */
  showing(deviceId: string, sessionId: string): boolean
  /** Whether the device is connected and in the foreground, as a browser's page in view. */
  foreground(deviceId: string): boolean
  /** Sessions the device last showed in front (retained while backgrounded) for Live Activity focus. */
  focusedSessions?(deviceId: string): readonly string[]
  /** Sends a message to the device's connected sessions, if it has any. */
  tell(deviceId: string, message: NotificationsWithdrawn): void
  /** The key browsers' subscriptions are sealed with in the device file. */
  storeKey: Uint8Array
  log: LogFn
  fetch?: typeof fetch
  now?: () => number
  mergeMs?: number
  retry?: PushSenderOptions['retry']
}

export class DeviceNotifications {
  private readonly notifier: Notifier
  private readonly sender: PushSender
  private readonly webSender: WebPushSender
  private readonly publicKey: string
  /**
   * Per browser, the tags of its notifications withdrawn since one of the same subject was sent,
   * by subject, oldest first. A push cannot withdraw a notification, so the page closes these.
   */
  private readonly withdrawn = new Map<string, Map<string, string>>()
  /** The discovery request the devices were told of, told once however often it changes. */
  private toldRequest: number | null = null

  constructor(private readonly options: DeviceNotificationsOptions) {
    const { devices } = options
    this.publicKey = encodeSealed(options.key.publicKey)
    for (const device of devices.list()) {
      registerTargetSecrets(devices.push(device.id)?.target ?? null)
    }
    this.sender = new PushSender({
      url: options.url,
      key: options.key,
      hostId: options.hostId,
      hostName: options.hostName,
      token: options.token,
      signedOut: () => options.account !== undefined && options.account() === null,
      device: (id) => {
        const device = devices.get(id)
        const push = devices.push(id)
        return device && push ? { publicKey: device.publicKey, push } : null
      },
      unregistered: (deviceId, token, value) => void this.unregistered(deviceId, token, value),
      shouldSend: (job) => this.notifier.isJobValid(job),
      activityStartNotSent: (job) => this.notifier.activityStartNotSent(job),
      deferredEndQueued: (job, tokenValue) => this.settleEnd(job, tokenValue),
      deferredEndDropped: (job, tokenValue) => this.settleEnd(job, tokenValue),
      log: options.log,
      ...(options.fetch ? { fetch: options.fetch } : {}),
      ...(options.now ? { now: options.now } : {}),
      ...(options.retry ? { retry: options.retry } : {}),
    })
    this.webSender = new WebPushSender({
      key: options.key,
      hostId: options.hostId,
      hostName: options.hostName,
      device: (id) => {
        const device = devices.get(id)
        const push = devices.push(id)
        return device && push?.web
          ? { publicKey: device.publicKey, web: push.web, details: push.choices.details }
          : null
      },
      secrets: (deviceId, web) => openWebPushSecrets(web, deviceId, options.storeKey),
      gone: (deviceId, endpoint) => void this.webGone(deviceId, endpoint),
      log: options.log,
      ...(options.fetch ? { fetch: options.fetch } : {}),
      ...(options.now ? { now: options.now } : {}),
      ...(options.retry ? { retry: options.retry } : {}),
    })
    this.notifier = new Notifier({
      devices: () =>
        devices.list().flatMap((device): NotifierDevice[] => {
          const push = devices.push(device.id)
          return push ? [{ id: device.id, push }] : []
        }),
      showing: options.showing,
      // A browser's page in view shows what the host tells it; Web Push is for a page in the
      // background or closed, which then shows none of its own.
      notifiesItself: (deviceId) => {
        const push = devices.push(deviceId)
        return Boolean(push?.web && !push.target && options.foreground(deviceId))
      },
      foreground: options.foreground,
      ...(options.focusedSessions ? { focusedSessions: options.focusedSessions } : {}),
      send: (job) => {
        const spentUpdateToken =
          job.type === 'activity' && job.action === 'end'
            ? devices.push(job.deviceId)?.target?.activity?.update
            : undefined
        const spentFollowToken =
          job.type === 'follow' && job.action === 'end' ? job.token : undefined
        const result = this.sender.send(job)
        this.sendWeb(job)
        // An ended activity's token is spent only once PushSender accepted the end push (or the
        // account is signed out so no later retry will run); keep it while deferred for a token.
        if (result === 'queued' || result === 'duplicate' || result === 'signed-out') {
          if (spentUpdateToken) {
            void this.dropActivityToken(job.deviceId, spentUpdateToken)
          }
          if (spentFollowToken) {
            void this.dropFollowToken(job.deviceId, spentFollowToken)
          }
        }
        return result
      },
      cancel: (deviceId, key) => this.sender.cancel(deviceId, key),
      setFollowActive: (deviceId, entry) => void this.setFollowActive(deviceId, entry),
      setFollowEnd: (deviceId, entry) => void this.setFollowEnd(deviceId, entry),
      clearFollowEnd: (deviceId, token) => void this.clearFollowEnd(deviceId, token),
      ...(options.now ? { now: options.now } : {}),
      ...(options.mergeMs === undefined ? {} : { mergeMs: options.mergeMs }),
    })
  }

  /** What `notifications.get` answers the device. */
  state(deviceId: string): NotificationsState {
    const push = this.options.devices.push(deviceId)
    const target = push?.target
    const withdrawn = this.withdrawn.get(deviceId)
    return {
      choices: push?.choices ?? DEFAULT_CHOICES,
      target: {
        apns: Boolean(target),
        activityStart: Boolean(target?.activity?.start),
        activityUpdate: Boolean(target?.activity?.update),
        ...(target?.activity?.version === undefined
          ? {}
          : { activityVersion: target.activity.version }),
        activityKey: Boolean(target?.activity?.key),
        activityFollows: target?.activity?.follows?.length ?? 0,
      },
      web: push?.web
        ? { endpoint: push.web.endpoint, withdrawn: withdrawn ? [...withdrawn.values()] : [] }
        : null,
      signedIn: this.options.token() !== null,
      host: { id: this.options.hostId, key: this.publicKey },
    }
  }

  /**
   * `notifications.set`: the device's new target, subscription or choices, kept with it; null when
   * the device is gone, `invalid` for a subscription whose keys are not ones.
   */
  async update(
    deviceId: string,
    update: NotificationsUpdate,
  ): Promise<NotificationsState | 'invalid' | null> {
    const { devices } = this.options
    const before = devices.push(deviceId)
    const target = update.target === undefined ? (before?.target ?? null) : update.target
    registerTargetSecrets(target)
    let web = before?.web
    if (update.web === null) web = undefined
    else if (update.web) {
      if (!isUsableSubscription(update.web)) return 'invalid'
      const { endpoint, auth, vapid } = update.web
      for (const secret of [endpoint, auth, vapid.privateKey]) addLogSecret(secret)
      web = storeWebPush(update.web, deviceId, this.options.storeKey)
    }
    // A new subscription shows none of the old one's notifications.
    if (web?.endpoint !== before?.web?.endpoint) this.withdrawn.delete(deviceId)
    const followEnds = pruneFollowEnds(before?.followEnds, target)
    const followActive = pruneFollowActive(before?.followActive, target, followEnds)
    const next: DevicePush = {
      target,
      ...(web ? { web } : {}),
      choices: { ...(before?.choices ?? DEFAULT_CHOICES), ...update.choices },
      ...(followEnds.length > 0 ? { followEnds } : {}),
      ...(followActive.length > 0 ? { followActive } : {}),
    }
    if (!(await devices.setPush(deviceId, next))) return null
    this.sender.pruneDeviceDeferred(deviceId)
    this.notifier.deviceChanged()
    return this.state(deviceId)
  }

  attention(attention: Attention): void {
    this.notifier.attention(attention)
  }

  setWaiting(sessions: Record<string, string[]>): void {
    this.notifier.setWaiting(sessions)
  }

  setActivity(activity: HostActivitySnapshot): void {
    this.notifier.setActivity(activity)
  }

  seen(sessionId: string): void {
    this.notifier.seen(sessionId)
  }

  setPresent(present: boolean): void {
    this.notifier.setPresent(present)
  }

  /** Re-evaluates device Live Activities when a device's foreground or connection state changes. */
  deviceChanged(): void {
    this.notifier.deviceChanged()
  }

  /** Replays any deferred `end` pushes once an access token becomes available again. */
  tokenChanged(): void {
    this.sender.tokenChanged()
  }

  /** Drops any deferred `end` pushes when the host signs out or switches accounts. */
  accountChanged(): void {
    this.sender.accountChanged()
  }

  /** A device of the account asks to be added, which the devices hear until it ends. */
  discoveryChanged({ requestId, request }: DiscoveryRequestEvent): void {
    if (request.state === 'closed') {
      if (this.toldRequest !== requestId) return
      this.toldRequest = null
      this.notifier.withdrawNotice(DEVICE_REQUEST_SUBJECT)
      return
    }
    if (this.toldRequest === requestId) return
    this.toldRequest = requestId
    const host = this.options.hostName()
    this.notifier.deviceNotice({
      subject: DEVICE_REQUEST_SUBJECT,
      event: { kind: 'device-request', requestId },
      title: t('push.deviceRequestTitle', { device: request.device.name, host }),
      body: t('push.deviceRequestBody'),
    })
  }

  /** A device joined: every other device hears it. */
  deviceJoined(device: PairedDevice): void {
    const host = this.options.hostName()
    this.notifier.deviceNotice(
      {
        subject: `device-joined:${device.id}`,
        event: { kind: 'device-joined', deviceId: device.id },
        title: t('push.deviceJoinedTitle', { device: device.name, host }),
        body: t('push.deviceJoinedBody'),
      },
      device.id,
    )
  }

  /** A device was removed, and its notifications with it. */
  forget(deviceId: string): void {
    this.notifier.forget(deviceId)
    this.sender.forget(deviceId)
    this.withdrawn.delete(deviceId)
  }

  stop(): void {
    this.notifier.stop()
    this.sender.stop()
    this.webSender.stop()
  }

  /**
   * A job for a browser: an alert goes as Web Push. Discovery approval requests are excluded from
   * Web Push because only the host computer and paired native mobile apps can approve them. A
   * withdrawal cannot be silent in browsers, so its tag is kept for the page to close when open.
   */
  private sendWeb(job: PushJob): void {
    if (
      job.type === 'activity' ||
      job.type === 'follow' ||
      job.subject === DEVICE_REQUEST_SUBJECT
    ) {
      return
    }
    if (!this.options.devices.push(job.deviceId)?.web) return
    const kept = this.withdrawn.get(job.deviceId)
    if (job.type === 'alert') {
      kept?.delete(job.subject)
      this.webSender.send(job)
      return
    }
    void this.withdraw(job.deviceId, job.subject)
  }

  private async withdraw(deviceId: string, subject: string): Promise<void> {
    const key = publicKeyBytes(this.options.devices.get(deviceId)?.publicKey)
    if (!key) return
    const tag = await pushTag(key, this.options.hostId, subject)
    const kept = this.withdrawn.get(deviceId) ?? new Map<string, string>()
    kept.delete(subject)
    kept.set(subject, tag)
    for (const oldest of kept.keys()) {
      if (kept.size <= MAX_WITHDRAWN) break
      kept.delete(oldest)
    }
    this.withdrawn.set(deviceId, kept)
    this.options.tell(deviceId, { type: 'notifications.withdrawn', tags: [tag] })
  }

  /** The push service dropped the subscription: the browser hears nothing until it sends one. */
  private async webGone(deviceId: string, endpoint: string): Promise<void> {
    const { devices } = this.options
    const push = devices.push(deviceId)
    if (push?.web?.endpoint !== endpoint) return
    await devices.setPush(deviceId, {
      target: push.target,
      choices: push.choices,
      ...(push.followEnds?.length ? { followEnds: push.followEnds } : {}),
      ...(push.followActive?.length ? { followActive: push.followActive } : {}),
    })
    this.withdrawn.delete(deviceId)
    this.notifier.deviceChanged()
  }

  private async unregistered(
    deviceId: string,
    token: PushTokenKind,
    tokenValue?: string,
  ): Promise<void> {
    const { devices } = this.options
    const push = devices.push(deviceId)
    if (!push?.target) return
    if (token === 'activity-follow') {
      if (!tokenValue) return
      const existing = push.target.activity?.follows
      if (!existing?.some((item) => item.token === tokenValue)) return
      const nextFollows = existing.filter((item) => item.token !== tokenValue)
      const target = withoutEmptyActivity({
        ...push.target,
        activity: {
          ...push.target.activity,
          follows: nextFollows.length > 0 ? nextFollows : undefined,
        },
      })
      const followEnds = pruneFollowEnds(push.followEnds, target)
      const followActive = pruneFollowActive(push.followActive, target, followEnds)
      await devices.setPush(deviceId, withFollowState(push, target, followEnds, followActive))
      this.notifier.deviceChanged()
      return
    }
    // Ignore stale 410s from an older token that has already been replaced.
    if (token === 'device' && tokenValue && push.target.apns.token !== tokenValue) return
    if (token === 'activity-start' && tokenValue && push.target.activity?.start !== tokenValue) {
      return
    }
    if (token === 'activity-update' && tokenValue && push.target.activity?.update !== tokenValue) {
      return
    }
    // A dead device token ends every push to it; a dead activity token only that activity's.
    const target =
      token === 'device'
        ? null
        : withoutEmptyActivity({
            ...push.target,
            activity: {
              ...push.target.activity,
              ...(token === 'activity-start' ? { start: undefined } : { update: undefined }),
            },
          })
    const followEnds = pruneFollowEnds(push.followEnds, target)
    const followActive = pruneFollowActive(push.followActive, target, followEnds)
    await devices.setPush(deviceId, withFollowState(push, target, followEnds, followActive))
    this.notifier.deviceChanged()
  }

  private settleEnd(job: PushJob, tokenValue: string): void {
    if (job.type === 'activity' && job.action === 'end') {
      void this.dropActivityToken(job.deviceId, tokenValue)
    } else if (job.type === 'follow' && job.action === 'end') {
      this.notifier.followEndSettled(job.deviceId, tokenValue)
      void this.dropFollowToken(job.deviceId, tokenValue)
    }
  }

  private async dropActivityToken(deviceId: string, spentToken?: string): Promise<void> {
    const { devices } = this.options
    const push = devices.push(deviceId)
    const current = push?.target?.activity?.update
    if (!push?.target || !current || (spentToken && current !== spentToken)) return
    const target = withoutEmptyActivity({
      ...push.target,
      activity: { ...push.target.activity, update: undefined },
    })
    await devices.setPush(deviceId, { ...push, target })
  }

  private async dropFollowToken(deviceId: string, spentToken: string): Promise<void> {
    const { devices } = this.options
    const push = devices.push(deviceId)
    const existing = push?.target?.activity?.follows
    if (!push?.target || !existing?.some((item) => item.token === spentToken)) return
    const nextFollows = existing.filter((item) => item.token !== spentToken)
    const target = withoutEmptyActivity({
      ...push.target,
      activity: {
        ...push.target.activity,
        follows: nextFollows.length > 0 ? nextFollows : undefined,
      },
    })
    const followEnds = pruneFollowEnds(push.followEnds, target)
    const followActive = pruneFollowActive(push.followActive, target, followEnds)
    await devices.setPush(deviceId, withFollowState(push, target, followEnds, followActive))
  }

  private async setFollowActive(deviceId: string, entry: PushFollowTarget): Promise<void> {
    const { devices } = this.options
    const push = devices.push(deviceId)
    const follows = push?.target?.activity?.follows
    if (!push?.target || !follows?.length) return
    const key = followSubjectKey(entry.subject)
    if (
      !follows.some((item) => item.token === entry.token && followSubjectKey(item.subject) === key)
    ) {
      return
    }
    const followEnds = (push.followEnds ?? []).filter(
      (item) => item.token !== entry.token && followSubjectKey(item.subject) !== key,
    )
    const alreadyActive =
      push.followActive?.some(
        (item) => item.token === entry.token && followSubjectKey(item.subject) === key,
      ) ?? false
    if (alreadyActive && followEnds.length === (push.followEnds?.length ?? 0)) return
    const followActive = (push.followActive ?? []).filter(
      (item) => item.token !== entry.token && followSubjectKey(item.subject) !== key,
    )
    followActive.push(entry)
    await devices.setPush(deviceId, withFollowState(push, push.target, followEnds, followActive))
  }

  private async setFollowEnd(deviceId: string, entry: StoredFollowEnd): Promise<void> {
    const { devices } = this.options
    const push = devices.push(deviceId)
    const follows = push?.target?.activity?.follows
    if (!push?.target || !follows?.length) return
    const key = followSubjectKey(entry.subject)
    if (
      !follows.some((item) => item.token === entry.token && followSubjectKey(item.subject) === key)
    ) {
      return
    }
    const followEnds = (push.followEnds ?? []).filter(
      (item) => item.token !== entry.token && followSubjectKey(item.subject) !== key,
    )
    followEnds.push(entry)
    const followActive = (push.followActive ?? []).filter(
      (item) => item.token !== entry.token && followSubjectKey(item.subject) !== key,
    )
    await devices.setPush(deviceId, withFollowState(push, push.target, followEnds, followActive))
  }

  private async clearFollowEnd(deviceId: string, token: string): Promise<void> {
    const { devices } = this.options
    const push = devices.push(deviceId)
    const hadEnd = push?.followEnds?.some((item) => item.token === token) ?? false
    const hadActive = push?.followActive?.some((item) => item.token === token) ?? false
    if (!push || (!hadEnd && !hadActive)) return
    const nextEnds = (push.followEnds ?? []).filter((item) => item.token !== token)
    const nextActive = (push.followActive ?? []).filter((item) => item.token !== token)
    await devices.setPush(deviceId, withFollowState(push, push.target, nextEnds, nextActive))
  }
}

function withFollowState(
  push: DevicePush,
  target: DevicePush['target'],
  followEnds: StoredFollowEnd[],
  followActive: PushFollowTarget[],
): DevicePush {
  return {
    target,
    ...(push.web ? { web: push.web } : {}),
    choices: push.choices,
    ...(followEnds.length > 0 ? { followEnds } : {}),
    ...(followActive.length > 0 ? { followActive } : {}),
  }
}

function registerTargetSecrets(target: DevicePush['target']): void {
  if (!target) return
  addLogSecret(target.apns.token)
  if (target.activity?.start) addLogSecret(target.activity.start)
  if (target.activity?.update) addLogSecret(target.activity.update)
  for (const follow of target.activity?.follows ?? []) addLogSecret(follow.token)
}

function pruneFollowEnds(
  ends: readonly StoredFollowEnd[] | undefined,
  target: DevicePush['target'],
): StoredFollowEnd[] {
  if (!ends?.length || !target?.activity?.follows?.length) return []
  const allowed = new Map<string, string>()
  for (const item of target.activity.follows) {
    allowed.set(item.token, followSubjectKey(item.subject))
  }
  return ends.filter((entry) => allowed.get(entry.token) === followSubjectKey(entry.subject))
}

function pruneFollowActive(
  active: readonly PushFollowTarget[] | undefined,
  target: DevicePush['target'],
  ends: readonly StoredFollowEnd[],
): PushFollowTarget[] {
  if (!active?.length || !target?.activity?.follows?.length) return []
  const allowed = new Map<string, string>()
  for (const item of target.activity.follows) {
    allowed.set(item.token, followSubjectKey(item.subject))
  }
  const endedTokens = new Set(ends.map((entry) => entry.token))
  const endedSubjects = new Set(ends.map((entry) => followSubjectKey(entry.subject)))
  return active.filter((entry) => {
    const key = followSubjectKey(entry.subject)
    return (
      allowed.get(entry.token) === key && !endedTokens.has(entry.token) && !endedSubjects.has(key)
    )
  })
}

/** A target without the Live Activity tokens that are gone, preserving capability metadata. */
function withoutEmptyActivity(target: NonNullable<DevicePush['target']>): DevicePush['target'] {
  const start = target.activity?.start
  const update = target.activity?.update
  const version = target.activity?.version
  const key = target.activity?.key
  const follows = target.activity?.follows?.length ? target.activity.follows : undefined
  const { apns } = target
  if (!start && !update && version === undefined && key === undefined && !follows) return { apns }
  return {
    apns,
    activity: {
      ...(start ? { start } : {}),
      ...(update ? { update } : {}),
      ...(version === undefined ? {} : { version }),
      ...(key === undefined ? {} : { key }),
      ...(follows ? { follows } : {}),
    },
  }
}
