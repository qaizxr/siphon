# Siphon desktop interface

Siphon is a Rust application drawn by GPUI. It draws its own 35 px caption strip over a frameless window. Minimize, maximize or restore, and close sit flush to the top-right corner at 48 px wide, using Segoe Fluent Icons (with Segoe MDL2 Assets fallback and bundled SVG outlines elsewhere), Windows 11 hover colors and native hit-testing for dragging, snap layouts and window commands. Windows keeps the resize frame. The app bundles Inter in four weights. The **Dark mode** switch in **Settings → General** switches the interface and caption between light and dark. Siphon remembers the appearance setting.

The running application is the reference for the desktop layout.

## Layout

- [Shell](../src/shell.rs) owns navigation and window shortcuts. The selected route has a tinted background and an accent icon. Tooltips identify routes and shortcuts in either mode.
- The sidebar is 226 px wide. Its top 35 px forms the left half of the split Windows-style title bar with the flat 16 px `#227AF3` Siphon app icon and 12 px app name in the top-left corner, aligned with the 35 px right caption strip over the workspace. **Ctrl+B** animates between the sidebar and a 78 px icon rail. The collapsed rail centers a 40 px rounded `#227AF3` app icon tile at the top, while the footer pairs **Settings** with the rounded collapse button or stacks the full-width expand button beneath it in the rail. Windows narrower than 1060 px always use the rail and hide the toggle. Use `workspace_width(window, cx)` for available page width.
- The initial window is 1180 × 760. The minimum is 760 × 520. At heights of 690 px and above, the expanded sidebar shows live download activity. Short windows give priority to actions and file rows.
- **Downloads** uses a single list view. Each file has Fluent Color artwork, a status and square outlined row actions matching the Download history button. Open **New download** or press **Ctrl+L** to enter a link or choose a torrent. An empty queue shows the editor directly.
- **Share** keeps the file drop/list card on the left and a dedicated QR code card beside it on the right (stacking on narrow windows), so adding files keeps them in place inside the left card while the QR code remains visible next to them.
- Empty views describe one next step. Use [layered icons](../src/ui/art.rs) at the size of desktop illustrations. Keep the surrounding space available for dragging files.
- Settings sections keep independent scroll positions. Changes save automatically as they are made.

## Windows commands

| Keys or gesture | Result |
| --- | --- |
| Ctrl+1 through Ctrl+7 | Open Downloads, Transfer, Share, Networks, Speed Test, Library or Settings |
| Ctrl+B | Toggle the sidebar in a wide window |
| Ctrl+L | Open Downloads and focus the link field |
| Ctrl+O | Select a torrent file |
| Ctrl+H | Open download history |
| Ctrl+F | Focus search in Downloads, History or Library. In an empty queue, focus the link field |
| Ctrl+V | Paste normally in an editor. From the Downloads workspace or queue, put clipboard links in an empty link field for review |
| Up, Down, Home, End | Move through the focused queue or sidebar |
| Space | Pause or resume the selected download when available |
| Enter or double-click | Show a completed item in Explorer |
| Right-click | Show the commands available for the pointed download |
| Delete | Request removal of the selected download |
| Escape | Dismiss a dialog, cancel a removal request or clear the queue selection |

The [row commands](../src/downloads_page/rows/actions.rs) serve the selection bar, context menu, keyboard and row shortcut. Resolve each command against the current item ID and state when it runs. A right-click can span a change in download state. Removal always goes through confirmation.

## Surfaces and controls

[Theme tokens](../src/theme.rs) also configure the GPUI component theme, including menus, fields, selections, charts and focus rings. [Windows icon colors](../src/brand.rs) are shared by the title bar's flat 16 px mark and the resource generator in [build.rs](../build.rs), which also embeds the version resource and app identity (`com.hammerscale.siphon`, `Siphon`) used by Explorer, Task Manager and Windows notifications. Both the in-app title bar icon and the native multi-size `.ico` use the flat `#227AF3` Windows tile and white mark, while the README icon uses the glossy Siphon gradient tile.

| Token | Light | Dark | Use |
| --- | --- | --- | --- |
| `sidebar` | `#F4F4F5` | `#202124` | Neutral sidebar and navigation rail |
| `background` | `#FFFFFF` | `#191B21` | Page surface, caption strip and dialogs |
| `card` | `#FFFFFFD9` | `#30343CF2` | Groups and raised surfaces |
| `muted` | `#F3F5F8` | `#272B32` | Secondary controls, search fields and tracks |
| `foreground` | `#162031` | `#F4F6FA` | Main text |
| `muted_foreground` | `#606D81` | `#AAB3C1` | Details and units |
| `primary` | `#1269DE` | `#146ADF` | Main action |
| `primary_foreground` | `#FFFFFF` | `#FFFFFF` | Text on primary buttons |
| `accent_text` | `#125DC8` | `#78B9FF` | Selected navigation, links and accent icons |

Use [shared controls](../src/ui.rs) for consistent focus, text alignment and spacing. Page insets are 32 px, narrowing to 24 px below 994 px of window width and 16 px in narrow or short workspaces. Section gaps are 16 px. Most controls are 36 px high with an 8 px gap. Page headings use 27 px semibold type, section headings 18 px, row titles 15.5 px, and labels 13–14 px with 12 px metadata and compact controls.

| Element | Geometry |
| --- | --- |
| Sidebar header | 35 px high when expanded (matching the right caption strip) with a 16 px `#227AF3` app icon and 12 px name; 58 px high with a 40 px rounded `#227AF3` icon tile in the collapsed rail |
| Sidebar footer | Settings tab with the collapse button beside it, or centered beneath it in the icon rail |
| Sidebar toggle | 41 px rounded square (10 px radius) beside Settings, or full-width at 46 px high in the icon rail, with a 20 px icon |
| Sidebar tab | 41 px high; 46 px in the icon rail |
| Caption button | 48 px wide in the 35 px caption strip |
| List row | 98 px high, 71 px when complete; 35 px rounded-square outlined row actions |
| Button or input | 36 px high, 10 px corner radius |
| Segment strip | 35 px high, 1 px `control_border` outline with 2 px inset around 29 px outlined cells, 1 px gaps |
| Switch | 36 × 21 px track, 17 px thumb, 2 px inset |
| Group or card | 16 px corner radius |
| Dialog | 19 px corner radius |

- Give the main action a blue fill. Secondary actions use neutral fills or flat toolbar labels. Reserve a solid destructive button for irreversible confirmations. Pair state colors with text or an icon.
- Keep the caption strip to native window controls only, flush to the top-right corner. `caption_control` registers native hit-testing for each button and applies the native hover and pressed palette, including the red close state. The sidebar toggle lives beside Settings in the sidebar footer as a rounded inset control rather than sharing the square caption geometry.
- Use `window_action_button` when an action needs the window. Keep focus and hover styling within stable layout bounds. Accessible names and keyboard activation also apply to icon-only controls.
- `text_input` uses GPUI's layout height for a single-line editor. Set the color on the SVG itself when using `svg()`. The `glyph` and `input_icon` helpers handle this. Use `img()` for full-color SVG layers.
- `build.rs` embeds the SVGs under `assets/icons` and `assets/visuals`. The executable needs no separate artwork directory.

## Motion and live data

Short springs animate switches, selected rows, segments and route indicators. The smooth critically damped spring animates the sidebar width and padding when it collapses or expands, and also smooths progress bars and the speedometer. Window resizes snap to the breakpoint rail without animating. Keep numerical readings tied to actual data. The [chart renderer](../src/ui/chart.rs) leaves unsampled time blank. Networks retains up to 60 readings of enabled adapter traffic, collected by the existing one-second poll.

Page changes fade in over 210 ms. Dialogs rise 10 px while fading in over 230 ms. The download arrow reacts to a link and discovery waves settle after a few cycles. Decorative motion ends on its own. The Windows client-area animation preference drives GPUI's reduced-motion setting, including changes while the app is running.

## Verification

Run `cargo test --locked --bin siphon-desktop` with debug assertions enabled. Tests cover keyboard and mouse input, queue and dialog bounds, sidebar transitions and spring animation, settings scroll and appearance behavior, chart sampling, switch alignment, contrast and embedded SVG rendering. Check the caption strip, text truncation, focus and available row actions at 125% scaling and at minimum size.

See [Building Siphon](BUILDING.md) for toolchain and release instructions.
