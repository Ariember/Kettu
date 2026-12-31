// Shared link preview card model and bounds used for automatic web link previews in threads.

/** Structural layouts a link card may pick; an unknown or omitted one draws as `summary`. */
export const LINK_CARD_TEMPLATES = [
  'summary',
  'grid',
  'media-row',
  'media-banner',
  'reference',
] as const
export type LinkCardTemplate = (typeof LINK_CARD_TEMPLATES)[number]

export function isLinkCardTemplate(value: unknown): value is LinkCardTemplate {
  return (LINK_CARD_TEMPLATES as readonly unknown[]).includes(value)
}

/** Named icons a link card may display. */
export const LINK_CARD_ICONS = [
  'alert',
  'bell',
  'branch',
  'bug',
  'calendar',
  'chart',
  'check',
  'clock',
  'code',
  'comment',
  'database',
  'file',
  'flag',
  'folder',
  'globe',
  'info',
  'link',
  'list',
  'lock',
  'mail',
  'play',
  'plus',
  'pull-request',
  'reload',
  'rocket',
  'search',
  'settings',
  'sparkles',
  'star',
  'tag',
  'tool',
  'trash',
  'user',
] as const
export type LinkCardIcon = (typeof LINK_CARD_ICONS)[number]

export function isLinkCardIcon(value: unknown): value is LinkCardIcon {
  return (LINK_CARD_ICONS as readonly unknown[]).includes(value)
}

export const LINK_CARD_TONES = ['neutral', 'info', 'success', 'warning', 'danger'] as const
export type LinkCardTone = (typeof LINK_CARD_TONES)[number]

/** Bounds enforced on web link preview cards. */
export const LINK_CARD_LIMITS = {
  cardLabel: 60,
  cardTitle: 200,
  cardSubtitle: 300,
  cardBody: 400,
  cardEnd: 40,
  cardBadges: 4,
  cardFields: 4,
  cardMediaAlt: 160,
  cardFooterText: 80,
  cardFooterSecondary: 80,
  cardFooterTag: 40,
  cardImageBytes: 512 * 1024,
  cardImageUrl: 2048,
  fieldLabel: 80,
  fieldValue: 200,
  badgeText: 40,
} as const

export interface LinkCardBadge {
  text: string
  tone?: LinkCardTone
}

/** One structured metric on a link card, with an optional semantic tone for its value. */
export interface LinkCardField {
  label: string
  value: string
  mono?: boolean
  tone?: LinkCardTone
}

/** A thumbnail or banner image on a link card, verified and transcoded to a data URL by the host. */
export interface LinkCardMedia {
  src: string
  alt?: string
}

/** A generic bottom attribution/identity bar on a link card (person, site, team or service). */
export interface LinkCardFooter {
  text: string
  secondary?: string
  /** A verified data URL (PNG, JPEG or WebP); omitted when missing or rejected. */
  image?: string
  tag?: string
}

/** The card a link shows on hover, and the label it is drawn with in a line. */
export interface LinkCard {
  /** Structural layout template; defaults to `summary` when omitted. */
  template?: LinkCardTemplate
  /** The short form in a line; the title when left out. */
  label?: string
  /** Short right-aligned header text, such as a relative time, version or domain. */
  end?: string
  title: string
  subtitle?: string
  icon?: LinkCardIcon
  /** The first is the state in the card's head; the rest draw as compact tags. */
  badges?: LinkCardBadge[]
  fields?: LinkCardField[]
  /** Plain text. */
  body?: string
  media?: LinkCardMedia
  footer?: LinkCardFooter
}

/** Automatic metadata preview for a public web link. */
export type WebLinkPreviewResult = { ok: true; card: LinkCard } | { ok: false }
