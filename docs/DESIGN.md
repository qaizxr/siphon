# Siphon Desktop Design System

The shared UI language for Siphon Desktop lives in three places:

- [`src/brand.rs`](../src/brand.rs) — brand color constants shared with the Windows icon generator.
- [`src/theme.rs`](../src/theme.rs) — palette tokens and the `gpui_component` theme mapping.
- [`src/ui.rs`](../src/ui.rs) — spacing, layout, controls, focus behavior and motion helpers.

The static artboards in [`docs/mockups/desktop/`](mockups/desktop/index.html) record the flat, dark visual direction. They intentionally keep the earlier mockup palette and taller 34–36px button targets as a reference artifact; they are not a pixel spec for the current Rust tokens and 32px rounded-square controls. The Rust tokens and helpers below are the source of truth for the application.

## Principles

1. **Quiet, neutral chrome.** Near-black shell and neutral surfaces carry the interface. Color is reserved for actions, live state and status.
2. **Flat, not decorative.** Use neutral surface steps and hairline borders instead of gloss, bevels or 3D lighting. Shadows are functional: focus rings and modal/popover layering.
3. **Few labels, clear hierarchy.** One page header, direct section headings and short inline statuses. Avoid badges, status dots, nested cards and repeated headers.
4. **Comfortable, consistent geometry.** A 16px content inset, 8px control gaps, 16px group gaps and 32px control heights keep layouts compact but legible.
5. **Color is never the only cue.** Pair semantic colors with text and/or an icon. Use `status_text(...)` or an explicit label rather than color alone.
6. **Keyboard and pointer parity.** Every interactive control is reachable by keyboard, has a visible focus ring and a full-size pointer target. Layouts must still fit at 760×520 and at 125% display scaling.

## Brand

`src/brand.rs` defines the shared icon and action colors:

| Constant | RGB | Hex | Use |
| --- | --- | --- | --- |
| `PRIMARY` | `[83, 183, 255]` | `#53B7FF` | Windows icon background |
| `PRIMARY_FOREGROUND` | `[10, 18, 26]` | `#0A121A` | Windows icon glyph |

The sky-blue fill is paired with `primary_foreground`. Use `accent_text` for sky-blue-toned links, selected labels, caret and progress strokes; never rely on sky-blue text alone to communicate state.

## Palette and surfaces

`Palette::dark()` in `src/theme.rs` is the active theme. Neutral charcoal surfaces separate the navigation, workspace and controls. A lighter gray marks selection.

| Token | Value / role |
| --- | --- |
| `sidebar` | `#0F0F0F` — sidebar, title bar and window controls |
| `control_track` | `#141414` — resting fill for connected controls and section tabs |
| `background` | `#191919` — workspace/content background behind panes |
| `card` | `#212121` — panels and secondary buttons |
| `muted` | `#2A2A2A` — filled inputs |
| `surface_hover` | `#323232` — hover state for neutral surfaces |
| `control_selected` | `#3A3A3A` — selected segment/table cell |
| `accent` | `#3C3C3C` — pressed/active neutral surface |
| `control_off` | `#808080` — off switch track and inactive control mark |
| `foreground` | near-white neutral (OKLCH) — primary text and icons |
| `muted_foreground` | `#BBBBBB` — secondary text, metadata and placeholder icons |
| `border` | white at 7% — hairline dividers/section edges |
| `control_border` | white at 12% — neutral control hairline |
| `primary` | `#53B7FF` — primary action fill and focus ring |
| `primary_hover` | `#7AC8FF` — primary hover |
| `primary_active` | `#35A0ED` — primary pressed |
| `primary_foreground` | `#0A121A` — text/icons on primary |
| `accent_text` | sky-blue — links, selected labels, caret, progress |
| `success` | OKLCH emerald — completed/start/positive state |
| `warning` | OKLCH amber — paused/warning state |
| `destructive` | OKLCH red — cancel/stop/destructive actions |

Semantic colors also feed the chart tokens: `chart_1` = success, `chart_2` = sky-blue, `chart_3` = neutral light, `chart_4` = warning; `chart_5` maps to `muted_foreground`.

### Component theme mapping

`apply_palette_to_component_theme(cx)` maps the palette into the active `gpui_component::Theme`; `sync_component_theme(cx)` forces dark mode and applies it. Call it once during app startup.

Important mappings:

- Windows draws the native title bar, application icon and caption controls. The left sidebar is 168px wide and switches to a 48px icon rail below 1060px. Settings stays at the bottom. The workspace extends to the right and bottom window edges. Use `shell::workspace_width` for page breakpoints.
- Typography uses bundled DM Sans (`src/fonts.rs`) with Regular, Medium, SemiBold and Bold faces. Register the fonts at startup and set `Theme::font_family` so native components match the shell.
- The workspace is square and raised panels use an 8px radius. Standard controls use 6px. Keep the same shape and font weight on hover, focus and selection. Use a color change or an accent line to identify selection.
- `background` maps to the workspace background; `title_bar` and `sidebar` map to the charcoal shell.
- Native inputs use `control_border` at rest and retain their native focus ring.
- `ring`, `primary`, primary button states, links, caret, progress, slider bar and `info` all share the sky-blue token.
- Native switches map to `control_off` / `foreground` (with sky-blue in the custom `toggle` helper when on).
- Semantic `success`, `warning`, and `danger` tokens map to their respective component states.

## Layout rhythm

Constants in `src/ui.rs`:

| Constant | Value | Use |
| --- | --- | --- |
| `INSET` | 16px | Content/page inset and card padding |
| `CONTROL_GAP` | 8px | Gaps between controls, toolbar items and list rows |
| `GROUP_GAP` | 16px | Gaps between page sections/groups |
| `CONTROL_HEIGHT` | 32px | Standard control height and rounded-square icon target |
| `CONTROL_RADIUS` | 6px | Standard controls: buttons, icon buttons, inputs, selects, tabs, chips and banners |
| `SEGMENT_RADIUS` | 5px | Inset cells and hover fills inside connected controls |
| `GROUP_RADIUS` | 8px | Outer edge of a connected control, table or settings group |
| `BADGE_RADIUS` | 3px | Compact inline badges and status chips |
| `CARD_RADIUS` | 8px | Raised cards, modals, panels and floating notices |
| `CHECKBOX_RADIUS` | 4px | Small square checkboxes |
| `PROGRESS_RADIUS` | 2px | Slim horizontal progress bars |

Helpers:

- `page_frame(id, theme)` — full-size vertically scrolling page with 16px padding and 16px between groups.
- `pane()` — flush, min-width-safe column for workspace regions.
- `toolbar(theme)` / `status_bar(theme)` — persistent strips with 16px horizontal inset and 8px gaps; they never scroll with the content.
- `divider(theme)` provides spacing. Use a 1px border for table rows, column headings and connected filters.
- `card(theme)` uses a 1px outline, 15px padding and 16px gaps.
- `page_header(title, subtitle, trailing, theme)` — one header per page with an 18px semibold title, optional 12px muted subtitle and trailing actions that wrap.
- `section_heading(label, extra, theme)` — inline 13px semibold section label with optional muted metadata.
- `item_list(theme, rows)` — borderless list with 8px row gap and list/list-item roles. Rows own their hover/selected states.
- `empty_state(title, hint, theme)` — centered title and optional hint for empty lists.

Do not nest cards inside cards or repeat a page header inside a pane. Panes in the shell own the outer frame; lists and forms sit directly on the pane surface.

## Controls

### Base control and focus

`control(id, theme)` in `src/ui.rs` provides the shared interactive contract:

- 32px height, rounded-square (`CONTROL_RADIUS`, 6px) geometry.
- `tab_index(0)`, pointer cursor, centered flex content and `flex_shrink_0`.
- Visible keyboard focus via a sky-blue ring drawn with a 3px spread shadow plus a 1px background inner ring. Focus styling does not change layout or the pointer target.
- The base is used by action buttons, icon buttons, segments, toggles and choice buttons.

### Action buttons

`ActionLabel` is either a plain `&'static str` or `icon_label(path, text)`. `ButtonTone` variants:

| Tone / helper | Fill | Foreground | Use |
| --- | --- | --- | --- |
| `Primary` (`action_button(..., primary = true)`) | `primary` sky-blue | `primary_foreground` ink | Main action in a view |
| `Secondary` (`primary = false`) | `card` | `foreground` | Quiet neutral action |
| `start_button` | `primary` | `primary_foreground` | Start, resume, accept |
| `Stop` (`stop_button`) | destructive tint (11% → 16% → 19%) | `destructive` | Stop, cancel, decline |
| `Destructive` (`destructive_button`) | solid `destructive` | `primary_foreground` | Irreversible confirmation |
| `GhostDanger` (`ghost_danger_button`) | transparent, revealing destructive tint on hover | `muted_foreground` → `destructive` on hover | Row-level remove/forget |

Buttons get `Role::Button`, an `aria_label`, 6px icon/text gap, 12px horizontal padding and 13px medium text. Prefer `window_action_button` when the handler also needs the window.

### Icon buttons

`icon_button(id, path, name, theme)` creates a 32×32 rounded-square (`CONTROL_RADIUS`, 6px) neutral button (`card` resting, `surface_hover`, then `accent` active) with a 16px icon, `Role::Button` and an accessible `name`.

`modal_header` uses `icon_button` for its close action, with the embedded `icons/close.svg` glyph and the `modal-close` debug selector. The close target remains 32×32 at 760×520 and at 125% scaling.

### SVG color rule

GPUI only paints an SVG when the SVG itself has a color. Do **not** wrap a bare `svg()` and rely on a parent text color. Use the shared `glyph(path, size, color)` helper (or `input_icon` / `row_icon`) which attaches `.text_color(color)` directly to the SVG. This applies to action labels, icon buttons, input icons, close icons and error lines.

### Text inputs

`text_input(input, theme)` gives native inputs a 32px height, 6px radius, muted fill and subtle outline.

### Toggles

`toggle(id, checked, theme, cx, action)` draws a fully rounded 40×24 pill track with a circular thumb. Snap the 4px thumb insets to device pixels at every display scale.

It exposes `Role::Switch`, an accessible label derived from the id and `aria_toggled`. Pair it with a visible text label and state wording where needed.

### Segmented controls and choices

- `segment(id, selected, theme)` — `Role::RadioButton`, 32px inset segment, 6px internal gap and 12px horizontal padding. Selected uses `control_selected` + `accent_text`; unselected uses `muted_foreground` with `card` hover and `muted` active inside the darker track.
- `choice_button(...)` — a clickable segment with an accessible label.
- `animated_segment(...)` — applies the snappy spring color transition to a segment.
- `segment_strip(theme)` joins inset cells with a 1px perimeter and 1px dividers. Downloads and Library align search to the right edge opposite the filters.
- `group_frame(theme)` outlines a group. Settings uses a tinted heading and one divided row per label and control. Speed Test uses four equal cells with full-height dividers.
- Networks lists every adapter in a grouped frame with divided rows: icon, name/type, IP, link speed, live receive/send rates and status, and a right-aligned On/Off toggle. Sky-blue marks received traffic and green marks sent traffic.

### Statuses and rows

- `status_text(text, color)` — inline 12px, no-wrap text with an explicit label. Always keep the words visible; icons may reinforce, but color alone is not enough.
- `error_line(message, theme)` — destructive-tinted rounded-square banner (`CONTROL_RADIUS`, 6px) with the close glyph in `destructive` and the message text.
- `row_icon(path, theme)` — 20px muted icon for row leading positions.

## Modals

- `modal_overlay(id)` — absolute, occluding `Role::Dialog` with a tab group, centered content, 16px padding and a 68% black scrim.
- `modal_header(close_id, title, subtitle, theme, cx, on_close)` — semibold 16px title, optional truncated 12px muted subtitle, and the rounded-square close `icon_button` on the right. It uses `debug_selector("modal-close")` for test targeting.
- `modal_footer(theme)` — right-aligned, wrapping action row with 8px gaps. The enclosing modal supplies the gap above it.

## Motion

Motion is fast, flat and opacity/color based; there is no positional bounce or 3D transition.

- `SNAPPY_SPRING` — critically damped, roughly 130ms settle; tabs, segments, toggles and row selection highlights.
- `SMOOTH_SPRING` — roughly 220ms settle; progress bars and live gauge motion.
- `blend_color` — sRGB interpolation that avoids hue-wheel artifacts and dark fringes around transparency.
- `fade_in_view` — 115ms opacity fade (0.84 → 1) with zero positional movement for route/section changes.
- `fade_in_modal` — 130ms opacity fade for overlays/cards.

## Accessibility and scaling

- Shared action and icon buttons expose accessible roles and `aria_label`; `choice_button` labels its radio segment. Callers that build a bare `segment(...)` should provide an accessible label where visible text alone does not name the control.
- Focus rings are keyboard-visible and do not alter geometry. Tab order follows layout order.
- Minimum pointer targets are 32px; the modal close button remains 32px at 125% scaling and fits inside a 760×520 window.
- Text and secondary text contrast is checked in `src/theme.rs` tests against WCAG AA (≥4.5:1 for text pairs; ≥3:1 for non-text controls such as control-off track and focus ring). Semantic tints are verified over both background and card surfaces.
- Shared tests also cover neutral surface tones, component theme mapping, rasterized embedded close glyph, modal-close keyboard/pointer activation at 760×520 / 125%, and equal toggle thumb insets across device scales. Route-level compact sizing remains covered by the existing shell and page tests rather than by shared helpers alone.

## Legacy sidebar helpers

The following items remain in `src/ui.rs` only so pages that have not yet migrated keep building. They are isolated with per-item `#[allow(dead_code, reason = "...")]` so intermediate builds stay warning-free, and they should be deleted together once the last sidebar caller is removed:

- `SIDEBAR_WIDTH`
- `sidebar_shell`
- `sidebar_heading`
- `sidebar_footer`
- `sidebar_nav_row`

Do not build new views with these helpers. New layouts use the workspace shell, `page_frame`, `toolbar`, `pane`, `card` and `item_list` instead.
