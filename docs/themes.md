# Desktop theme tokens

The [GPUI asset compiler](../native/desktop/assets.mjs) reads the built-in light and dark colors from [tokens.css](../native/desktop/assets/tokens.css). It resolves aliases and color mixes at build time. GPUI uses the resulting color roles directly. It does not apply DOM selectors or load custom CSS.

The following reference describes the shared theme file format. See [color tokens](../src/shared/themes.ts) and [non-color tokens](../src/shared/theme-tokens.ts) for the keys that the host validates.

## Precedence and Boundaries

- **User font sizes stay user-owned**: Base prose size (`--prose-size`, `--thread-prose-size`) and base code size (`--text-code`, `--code-size`, `--code-size-offset`) are controlled exclusively by Settings > Appearance. Themes only adjust type-scale ratios, line heights, letter spacing, and font weights; switching themes never changes the user's chosen text size or code font size.
- **Reduce motion wins over themes**: When the operating system enables `prefers-reduced-motion: reduce` or the user sets Settings > Appearance > Reduce motion to `always`, Kettu forces `--motion-scale: 0` and `--motion-none: on` with `!important` and disables JavaScript-driven transitions and animations.
- **Reduce transparency wins over themes**: When the operating system enables `prefers-reduced-transparency: reduce`, Kettu forces every `--blur-*` token to `0px`, disables `backdrop-filter`, and flattens translucent sidebar, popover, and dialog backgrounds to opaque colors.
- **Brand marks stay outside themes**: Kettu's app mark (`--app-mark`, `--app-mark-tile`) and each agent's brand colors (`--brand-*`) are intentionally excluded from `THEME_TOKENS` and `THEME_VALUE_TOKENS`.
- **Component slots fall back to the theme palette**: Every component-slot color token defaults to the semantic palette token it derives from, so themes that only define base palette tokens stay cohesive automatically.

## Non-Color Value Tokens

Each key `<name>` in `THEME_VALUE_TOKENS` (`src/shared/theme-tokens.ts`) maps to the CSS custom property `--<name>`. Length values are in pixels (`px`); numeric letter-spacing values are unitless `em` multipliers (CSS applies `calc(var(--letter-spacing-*) * 1em)`).

### Shape and Borders

| Token                 | Kind     | Range / Values | Default | Notes                                                                      |
| --------------------- | -------- | -------------- | ------- | -------------------------------------------------------------------------- |
| `radius`              | `length` | `0` .. `24`    | `6`     | Base corner radius; derived radius steps scale from this unless overridden |
| `radius-xs`           | `length` | `0` .. `12`    | `2`     | Extra-small radius (default `radius / 3`)                                  |
| `radius-sm`           | `length` | `0` .. `16`    | `4.2`   | Small radius (default `radius * 0.7`)                                      |
| `radius-md`           | `length` | `0` .. `18`    | `4.8`   | Medium radius (default `radius * 0.8`)                                     |
| `radius-lg`           | `length` | `0` .. `24`    | `6`     | Large radius (default `radius`)                                            |
| `radius-tile`         | `length` | `0` .. `24`    | `7.2`   | Compact tile and icon button radius (default `radius * 1.2`)               |
| `radius-xl`           | `length` | `0` .. `28`    | `9.6`   | Extra-large radius (default `radius * 1.6`)                                |
| `radius-2xl`          | `length` | `0` .. `32`    | `12`    | 2XL radius (default `radius * 2`)                                          |
| `radius-card`         | `length` | `0` .. `32`    | `12`    | Cards, sheets, and panels                                                  |
| `radius-modal`        | `length` | `0` .. `32`    | `12`    | Modal frames                                                               |
| `radius-dialog`       | `length` | `0` .. `32`    | `12`    | Dialog frames                                                              |
| `radius-segments`     | `length` | `0` .. `24`    | `8`     | Segmented control track                                                    |
| `radius-segment`      | `length` | `0` .. `20`    | `6`     | Segmented control item                                                     |
| `radius-pill`         | `length` | `0` .. `9999`  | `9999`  | Pill and capsule surfaces                                                  |
| `hairline`            | `length` | `0` .. `3`     | `1`     | Hairline ring and divider thickness                                        |
| `border-width`        | `length` | `0` .. `4`     | `1`     | Standard border thickness                                                  |
| `border-width-strong` | `length` | `0` .. `4`     | `1.5`   | Emphasized border and active ring thickness                                |
| `border-width-focus`  | `length` | `0` .. `4`     | `1.5`   | Keyboard focus ring outline width                                          |

### Elevation and Shadows

| Token                     | Kind     | Default (light)                                                          | Notes                               |
| ------------------------- | -------- | ------------------------------------------------------------------------ | ----------------------------------- |
| `elevation-card`          | `shadow` | `0 1px 1px -1px rgb(0 0 0 / 10%), 0 1px 2px rgb(0 0 0 / 5%)`             | Cards and flat raised containers    |
| `elevation-control`       | `shadow` | `0 1px 1px -1px rgb(0 0 0 / 10%), 0 1px 2px rgb(0 0 0 / 5%)`             | Resting controls and inputs         |
| `elevation-control-hover` | `shadow` | `0 1px 1px -1px rgb(0 0 0 / 12%), 0 1px 2px rgb(0 0 0 / 6%)`             | Hovered outline controls            |
| `elevation-raised`        | `shadow` | `0 1px 1px -1px rgb(0 0 0 / 10%), 0 1px 2px rgb(0 0 0 / 5%)`             | Selected rows and raised pills      |
| `elevation-float`         | `shadow` | `0 1px 2px rgb(0 0 0 / 5%), 0 10px 24px -10px rgb(0 0 0 / 14%)`          | Floating toolbars and composer lift |
| `elevation-popover`       | `shadow` | `0 12px 28px -10px rgb(0 0 0 / 16%), 0 1px 2px rgb(0 0 0 / 5%)`          | Popovers, menus, and hover cards    |
| `elevation-dialog`        | `shadow` | `0 24px 56px -16px rgb(0 0 0 / 22%), 0 1px 2px rgb(0 0 0 / 5%)`          | Dialogs and settings modal          |
| `elevation-toast`         | `shadow` | `0 0 0 1px rgb(255 255 255 / 6%), 0 12px 30px -10px rgb(10 16 24 / 50%)` | Toast stack notifications           |
| `elevation-primary`       | `shadow` | `0 2px 4px rgb(0 0 0 / 10%)`                                             | Primary action elevation            |
| `elevation-thumb`         | `shadow` | `0 1px 3px rgb(0 0 0 / 22%)`                                             | Switch and slider thumb shadow      |
| `elevation-sunk`          | `shadow` | `0 0 #0000`                                                              | Pressed or recessed controls        |
| `elevation-sheet`         | `shadow` | `0 0 #0000`                                                              | Main workbench sheets               |
| `elevation-tray-pop`      | `shadow` | `0 -14px 32px -16px rgb(0 0 0 / 22%)`                                    | Upward-expanding composer trays     |
| `elevation-attention`     | `shadow` | `0 16px 36px -22px rgb(30 45 70 / 25%)`                                  | Attention and approval cards        |

### Backdrop Blur

When `blur-surface`, `blur-sidebar`, or `blur-overlay` is greater than `0px`, Kettu applies `backdrop-filter: blur(...)` to matching floating surfaces, the sidebar, or modal scrims. System `prefers-reduced-transparency: reduce` overrides all blur tokens to `0px`.

| Token          | Kind     | Range       | Default | Notes                                                |
| -------------- | -------- | ----------- | ------- | ---------------------------------------------------- |
| `blur-surface` | `length` | `0` .. `40` | `0`     | Floating surfaces (popovers, dialogs, menus, toasts) |
| `blur-sidebar` | `length` | `0` .. `40` | `0`     | Sidebar backdrop blur                                |
| `blur-overlay` | `length` | `0` .. `40` | `0`     | Modal and search scrim backdrop blur                 |
| `blur-subtle`  | `length` | `0` .. `40` | `6`     | Light glass controls and workflow panels             |
| `blur-medium`  | `length` | `0` .. `40` | `12`    | Media viewer scrim and floating bars                 |
| `blur-strong`  | `length` | `0` .. `40` | `18`    | Heavy HUD and frosted surfaces                       |

### Typography (Ratios, Line Heights, Letter Spacing, Weights)

| Token                    | Kind     | Range             | Default  | Notes                                                                 |
| ------------------------ | -------- | ----------------- | -------- | --------------------------------------------------------------------- |
| `type-scale-display`     | `number` | `0.75` .. `1.5`   | `1`      | Multiplier for display, title, greeting, figure, and section headings |
| `type-scale-heading`     | `number` | `0.8` .. `1.4`    | `1`      | Multiplier for headings, subheadings, and dialog titles               |
| `type-scale-small`       | `number` | `0.8` .. `1.2`    | `1`      | Multiplier for small text, hints, metadata, and `text-xs`             |
| `type-scale-caption`     | `number` | `0.8` .. `1.25`   | `1`      | Multiplier for captions, badges, counts, and key caps                 |
| `type-ratio-h1`          | `number` | `1.05` .. `2.2`   | `1.3333` | Markdown `h1` ratio relative to prose size                            |
| `type-ratio-h2`          | `number` | `1` .. `1.8`      | `1.1`    | Markdown `h2` ratio relative to prose size                            |
| `type-ratio-h3`          | `number` | `0.95` .. `1.5`   | `1`      | Markdown `h3` ratio relative to prose size                            |
| `type-ratio-prose-muted` | `number` | `0.75` .. `1`     | `0.88`   | Markdown table/caption ratio relative to prose size                   |
| `line-height-ui`         | `number` | `1.15` .. `1.8`   | `1.4`    | Default UI text line height                                           |
| `line-height-prose`      | `number` | `1.25` .. `2.1`   | `1.65`   | Agent Markdown prose line height                                      |
| `line-height-prose-user` | `number` | `1.2` .. `2`      | `1.55`   | User message bubble prose line height                                 |
| `line-height-code`       | `number` | `1.2` .. `2.2`    | `1.7`    | Code block and diff line height (scales `--code-line-height`)         |
| `line-height-heading`    | `number` | `1.05` .. `1.7`   | `1.4`    | Section and Markdown heading line height                              |
| `line-height-title`      | `number` | `1.05` .. `1.6`   | `1.2`    | Display and page title line height                                    |
| `line-height-tight`      | `number` | `1` .. `1.6`      | `1.35`   | Compact dialog and card title line height                             |
| `letter-spacing-ui`      | `number` | `-0.04` .. `0.08` | `0`      | UI text tracking in `em`                                              |
| `letter-spacing-prose`   | `number` | `-0.04` .. `0.08` | `0`      | Prose tracking in `em`                                                |
| `letter-spacing-heading` | `number` | `-0.05` .. `0.08` | `0`      | Heading tracking in `em`                                              |
| `letter-spacing-title`   | `number` | `-0.06` .. `0.08` | `0`      | Page title tracking in `em`                                           |
| `letter-spacing-code`    | `number` | `-0.04` .. `0.1`  | `0`      | Code tracking in `em`                                                 |
| `weight-normal`          | `number` | `300` .. `500`    | `400`    | Normal font weight                                                    |
| `weight-medium`          | `number` | `400` .. `650`    | `500`    | Medium font weight                                                    |
| `weight-semibold`        | `number` | `500` .. `750`    | `600`    | Semibold font weight                                                  |
| `weight-bold`            | `number` | `600` .. `900`    | `700`    | Bold font weight                                                      |

### Density, Heights, and Spacing

| Token                | Kind     | Range           | Default | Notes                                                                      |
| -------------------- | -------- | --------------- | ------- | -------------------------------------------------------------------------- |
| `spacing-scale`      | `number` | `0.75` .. `1.5` | `1`     | Multiplies `--space-1` through `--space-6`, `--sheet-gap`, and scaled gaps |
| `row-height`         | `length` | `24` .. `48`    | `32`    | Menu items and standard list rows                                          |
| `sidebar-row-height` | `length` | `24` .. `44`    | `30`    | Sidebar navigation and session rows                                        |
| `control-height`     | `length` | `22` .. `40`    | `28`    | Compact controls and small buttons                                         |
| `control-height-sm`  | `length` | `20` .. `36`    | `24`    | Extra-small controls and icon-xs buttons                                   |
| `control-height-lg`  | `length` | `28` .. `48`    | `36`    | Large buttons and search rows                                              |
| `button-height`      | `length` | `24` .. `44`    | `32`    | Standard buttons, inputs, and select triggers                              |
| `card-header`        | `length` | `28` .. `56`    | `40`    | Card header bar height                                                     |
| `top-bar`            | `length` | `40` .. `68`    | `52`    | Sheet top bar height                                                       |
| `sheet-gap`          | `length` | `0` .. `20`     | `8`     | Desk gap around and between sheets                                         |
| `composer-min`       | `length` | `40` .. `120`   | `56`    | Minimum composer body height                                               |

### Motion

| Token           | Kind     | Range / Values                                                                                                                                                                                                         | Default                          | Notes                                                                           |
| --------------- | -------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | -------------------------------- | ------------------------------------------------------------------------------- |
| `motion-scale`  | `number` | `0` .. `3`                                                                                                                                                                                                             | `1`                              | Multiplies every `--duration-*` token; `0` collapses timed transitions          |
| `motion-easing` | `enum`   | `cubic-bezier(0.2, 0.8, 0.2, 1)`, `cubic-bezier(0.22, 1, 0.36, 1)`, `cubic-bezier(0.16, 1, 0.3, 1)`, `cubic-bezier(0.165, 0.84, 0.44, 1)`, `cubic-bezier(0.4, 0, 0.2, 1)`, `ease`, `ease-out`, `ease-in-out`, `linear` | `cubic-bezier(0.2, 0.8, 0.2, 1)` | Default interface easing curve (`--ease-standard`)                              |
| `motion-none`   | `enum`   | `off`, `on`                                                                                                                                                                                                            | `off`                            | Disables motion and looping animations when `on` (OS reduce-motion always wins) |

## Component Slots

Each component slot exposes both non-color geometry tokens (`THEME_VALUE_TOKENS`) and color tokens (`THEME_TOKENS`).

### 1. Message (User Bubble and Agent Reply Area)

- **Value tokens**:
  - `message-user-radius` (`length`, `0..32`, default `12`)
  - `message-user-padding-x` (`length`, `0..32`, default `14`)
  - `message-user-padding-y` (`length`, `0..24`, default `8`)
  - `message-user-border-width` (`length`, `0..4`, default `0`)
  - `message-user-shadow` (`shadow`, default `none`)
  - `message-agent-radius` (`length`, `0..32`, default `0`)
  - `message-agent-padding-x` (`length`, `0..32`, default `0`)
  - `message-agent-padding-y` (`length`, `0..24`, default `0`)
  - `message-agent-border-width` (`length`, `0..4`, default `0`)
  - `message-agent-shadow` (`shadow`, default `none`)
- **Color tokens**: `message-user-bg` (fallback `bg-hover`), `message-user-fg` (`text-primary`), `message-user-border` (`transparent`), `message-agent-bg` (`transparent`), `message-agent-fg` (`text-primary`), `message-agent-border` (`transparent`).
- **Selectors**: `[data-kettu-slot="message-user"]`, `[data-kettu-slot="message-user-bubble"]`, `[data-kettu-slot="message-agent"]`.

### 2. Links

- **Value tokens**:
  - `link-weight` (`number`, `300..700`, default `400`)
  - `link-underline` (`enum`: `always` | `hover` | `none`, default `always`)
  - `link-underline-width` (`length`, `0..4`, default `1`)
  - `link-underline-offset` (`length`, `0..8`, default `3`)
  - `link-icon-radius` (`length`, `0..12`, default `3`)
- **Color tokens**: `link`, `link-hover`, `link-underline-color` (`border-strong`), `link-underline-hover-color` (`link-hover`), `link-icon-bg` (`transparent`).
- **Selectors**: `[data-kettu-slot="link"]`, `[data-kettu-slot="link-icon"]` (with `[data-local]` on local addresses).

### 3. Code Block

- **Value tokens**:
  - `code-block-radius` (`length`, `0..24`, default `9.6`)
  - `code-block-border-width` (`length`, `0..4`, default `0.5`)
  - `code-block-header-height` (`length`, `24..48`, default `32`)
  - `code-block-shadow` (`shadow`, default `none`)
- **Color tokens**: `bg-code-block`, `code-block-header-bg` (`transparent`), `code-block-header-fg` (`text-secondary`), `code-block-border` (`border-subtle`), plus syntax tokens `--syntax-*`.
- **Selectors**: `[data-kettu-slot="code-block"]`, `[data-kettu-slot="code-block-header"]`.

### 4. Composer

- **Value tokens**:
  - `composer-radius` (`length`, `0..32`, default `16`)
  - `composer-border-width` (`length`, `0..4`, default `0.5`)
  - `composer-shadow` (`shadow`, default `0 0 0 0.5px rgb(0 0 0 / 6%), 0 1px 1px -1px rgb(0 0 0 / 10%), 0 1px 2px 0 rgb(0 0 0 / 5%)`)
  - `composer-min` (`length`, `40..120`, default `56`)
- **Color tokens**: `composer-bg` (`bg-surface`), `composer-tray-bg` (`bg-subtle`), `composer-border` (`border-subtle`), `composer-fg` (`text-primary`), `composer-send-bg` (`primary-from`), `composer-send-fg` (`primary-foreground`).
- **Selectors**: `[data-kettu-region="composer"]`, `[data-kettu-slot="composer-tray"]`, `[data-kettu-slot="composer-send"]`.

### 5. Sidebar

- **Value tokens**:
  - `sidebar-item-radius` (`length`, `0..20`, default `8`)
  - `sidebar-row-height` (`length`, `24..44`, default `30`)
  - `blur-sidebar` (`length`, `0..40`, default `0`)
- **Color tokens**: `bg-sidebar`, `sidebar-item-fg` (`text-primary`), `sidebar-item-hover-bg` (`bg-hover`), `sidebar-item-hover-fg` (`text-primary`), `sidebar-item-active-bg` (`bg-selected`), `sidebar-item-active-fg` (`text-primary`), `sidebar-group-fg` (`text-tertiary`).
- **Selectors**: `[data-kettu-region="sidebar"]`, `[data-kettu-slot="sidebar-item"]` (active via `[aria-current="page"]`), `[data-kettu-slot="sidebar-group"]`.

### 6. Tabs

- **Value tokens**:
  - `tab-height` (`length`, `22..44`, default `28`)
  - `tab-radius` (`length`, `0..20`, default `8`)
  - `tab-active-shadow` (`shadow`, default `0 0 0 1px rgb(0 0 0 / 10%), 0 1px 2px rgb(0 0 0 / 4%), 0 2px 4px -2px rgb(0 0 0 / 6%)`)
- **Color tokens**: `tab-track-bg` (`bg-subtle`), `tab-bg` (`transparent`), `tab-fg` (`text-secondary`), `tab-hover-bg` (`bg-hover`), `tab-hover-fg` (`text-primary`), `tab-active-bg` (`bg-app`), `tab-active-fg` (`text-primary`), `tab-indicator` (`text-primary`).
- **Selectors**: `[data-kettu-slot="tabs"]`, `[data-kettu-slot="tab"]` (active via `[data-selected]`, `[data-active]`, or `[aria-selected="true"]`).

### 7. Buttons

- **Value tokens**:
  - `button-height` (`length`, `24..44`, default `32`)
  - `button-radius` (`length`, `0..24`, default `9.6`)
  - `button-radius-sm` (`length`, `0..20`, default `7`)
  - `button-font-weight` (`number`, `300..700`, default `500`)
  - `button-shadow` (`shadow`, default `none`)
- **Color tokens**: `primary-from`, `primary-to`, `primary-hover-from`, `primary-hover-to`, `primary-foreground`, `button-secondary-bg` (`bg-subtle`), `button-secondary-fg` (`text-primary`), `button-secondary-hover-bg` (`bg-hover`), `button-outline-bg` (`bg-surface`), `button-outline-fg` (`text-primary`), `button-outline-border` (`border-default`), `button-ghost-fg` (`text-secondary`), `button-ghost-hover-bg` (`bg-hover`), `button-destructive-bg` (`danger`), `button-destructive-fg` (`bg-surface`).
- **Selectors**: `[data-kettu-slot="button"]` with `[data-variant="default" | "outline" | "secondary" | "ghost" | "destructive" | "destructive-outline" | "destructive-tint" | "link" | "quiet"]` and `[data-size]`.

### 8. Switches

- **Value tokens**:
  - `switch-width` (`length`, `24..48`, default `32`)
  - `switch-height` (`length`, `14..28`, default `20`)
  - `switch-radius` (`length`, `0..9999`, default `6`)
  - `switch-thumb-radius` (`length`, `0..9999`, default `4.5`)
  - `switch-thumb-shadow` (`shadow`, default `0 1px 3px rgb(0 0 0 / 22%)`)
- **Color tokens**: `switch-on`, `switch-off` (`track`), `switch-thumb`.
- **Selectors**: `[data-kettu-slot="switch"]` (`[data-checked]`, `[data-unchecked]`, `[data-size]`), `[data-kettu-slot="switch-thumb"]`.

### 9. Scrollbars

- **Value tokens**:
  - `scrollbar-size` (`length`, `4..18`, default `10`)
  - `scrollbar-inset` (`length`, `0..6`, default `3`)
  - `scrollbar-radius` (`length`, `0..9999`, default `9999`)
  - `scrollbar-width` (`enum`: `thin` | `auto` | `none`, default `thin`)
- **Color tokens**: `scrollbar-thumb`, `scrollbar-thumb-hover` (`text-tertiary`), `scrollbar-track` (`transparent`).
- **Selectors**: `[data-kettu-slot="scrollbar"]`, `[data-kettu-slot="scrollbar-thumb"]` (for custom ScrollArea bars; native scrollbars read `--scrollbar-*` directly).

### 10. Subagent Results

- **Value tokens**:
  - `subagent-radius` (`length`, `0..24`, default `10`)
  - `subagent-shadow` (`shadow`, default `0 0 0 0.5px rgb(0 0 0 / 6%), 0 1px 1px -1px rgb(0 0 0 / 10%), 0 1px 2px 0 rgb(0 0 0 / 5%)`)
- **Color tokens**:
  - Container: `subagent-bg` (`bg-surface`), `subagent-border` (`border-subtle`)
  - Done: `subagent-done` (`success`), `subagent-done-bg` (`transparent`), `subagent-done-border` (`border-subtle`)
  - Stopped: `subagent-stopped` (`text-tertiary`), `subagent-stopped-bg` (`transparent`), `subagent-stopped-border` (`border-subtle`)
  - Failed: `subagent-failed` (`danger`), `subagent-failed-bg` (`transparent`), `subagent-failed-border` (`border-subtle`)
- **Selectors**: `[data-kettu-slot="subagent-result"]` with `[data-state="done" | "stopped" | "failed" | "running" | "waiting" | "pending"]`.

### 11. Status Dots

- **Value tokens**:
  - `status-dot-size` (`length`, `4..14`, default `6`)
  - `status-dot-radius` (`length`, `0..9999`, default `9999`)
  - `status-dot-halo` (`length`, `0..8`, default `3`)
- **Color tokens**: `status-dot-running` (`control-on`), `status-dot-active` (`send`), `status-dot-waiting` (`attention-dot`), `status-dot-done` (`success`), `status-dot-error` (`danger`), `status-dot-warning` (`warning`), `status-dot-idle` (`border-strong`), `status-dot-live` (`success`), `status-dot-unread` (`control-on`).
- **Selectors**: `[data-kettu-slot="status-dot"]` with `[data-status]` where applicable (`running`, `active`, `waiting`, `done`, `error`, `warning`, `idle`, `live`, `unread`).
