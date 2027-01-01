//! Transfer page: nearby devices, pairing, offers, transfers and text
//! snippets.

use std::collections::{HashMap, HashSet};

use gpui::{
    AnimationExt as _, AnyElement, AppContext as _, ClipboardItem, Context, Entity, ExternalPaths,
    Focusable as _, InteractiveElement, IntoElement, ParentElement, Render, SharedString,
    SpringAnimation, StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, px,
};
use gpui_component::input::{Input, InputState};
use siphon_core::adapters::{self, Adapter};
use siphon_core::lan::{
    self, LanState, PairPrompt, Peer, PendingOffer, ReceivedSnippet, TransferItem,
};
use siphon_core::platform;
use siphon_core::prefs::{self, ConflictPolicy};

use crate::theme::{Palette, palette};
use crate::ui::{
    action_button, format_bytes, format_speed, icon_label, muted, page_frame, row_icon,
    section_heading, status_text, subscribe_events, window_action_button,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Connection {
    Auto,
    Wifi,
    Ethernet,
    Thunderbolt,
}

const CONNECTIONS: [(Connection, &str, &str, &str); 4] = [
    (
        Connection::Auto,
        "Auto",
        "icons/networks.svg",
        "Auto — Show nearby devices and send transfers over any available network",
    ),
    (
        Connection::Wifi,
        "Wi-Fi",
        "icons/wifi.svg",
        "Wi-Fi — Only show nearby devices and send transfers over Wi-Fi",
    ),
    (
        Connection::Ethernet,
        "Ethernet",
        "icons/ethernet.svg",
        "Ethernet — Only show nearby devices and send transfers over Ethernet",
    ),
    (
        Connection::Thunderbolt,
        "Thunderbolt",
        "icons/thunderbolt.svg",
        "Thunderbolt — Only show nearby devices and send transfers over Thunderbolt",
    ),
];

impl Connection {
    fn kind(self) -> Option<&'static str> {
        match self {
            Self::Auto => None,
            Self::Wifi => Some("wifi"),
            Self::Ethernet => Some("ethernet"),
            Self::Thunderbolt => Some("thunderbolt"),
        }
    }

    fn label(self) -> &'static str {
        CONNECTIONS
            .iter()
            .find(|(connection, _, _, _)| *connection == self)
            .map(|(_, label, _, _)| *label)
            .unwrap_or("Auto")
    }
}

fn kind_label(kind: &str) -> &'static str {
    match kind {
        "wifi" => "Wi-Fi",
        "mobile" => "Mobile",
        "network" => "Network",
        "thunderbolt" => "Thunderbolt",
        _ => "Ethernet",
    }
}

fn format_when(when: u64) -> String {
    if when == 0 {
        return "—".into();
    }
    let datetime = chrono::DateTime::<chrono::Local>::from(
        std::time::UNIX_EPOCH + std::time::Duration::from_secs(when),
    );
    datetime.format("%b %e, %H:%M").to_string()
}

fn format_code(code: &str) -> String {
    if code.len() == 6 && code.chars().all(|c| c.is_ascii_digit()) {
        format!("{} {}", &code[..3], &code[3..])
    } else {
        code.to_string()
    }
}

fn transfer_finished(item: &TransferItem) -> bool {
    item.finished_at.is_some()
        || matches!(
            item.status.as_str(),
            "completed" | "failed" | "declined" | "cancelled"
        )
}

#[derive(Clone)]
struct TextTarget {
    ip: String,
    port: u16,
    name: String,
}

pub struct TransferPage {
    lan: LanState,
    peers: Vec<Peer>,
    adapters: Vec<Adapter>,
    device_name: String,
    disabled_adapters: Vec<String>,
    pairs: Vec<PairPrompt>,
    offers: Vec<PendingOffer>,
    transfers: Vec<TransferItem>,
    snippets: Vec<ReceivedSnippet>,
    connection: Connection,
    text_target: Option<TextTarget>,
    text: Entity<InputState>,
    copied_snippet: Option<String>,
    offer_destinations: HashMap<String, String>,
    offer_policies: HashMap<String, ConflictPolicy>,
    error: Option<SharedString>,
}

impl TransferPage {
    pub fn new(window: &mut Window, cx: &mut Context<Self>, lan: LanState) -> Self {
        let text =
            cx.new(|cx| InputState::new(window, cx).placeholder("Paste a link or short note…"));
        subscribe_events(cx, &["pairing-updated"], |page, _payload, cx| {
            page.reload_pairs();
            cx.notify();
        });
        subscribe_events(cx, &["offers-updated"], |page, _payload, cx| {
            page.reload_offers();
            cx.notify();
        });
        subscribe_events(cx, &["transfers-updated"], |page, _payload, cx| {
            page.reload_transfers();
            cx.notify();
        });
        subscribe_events(cx, &["snippets-updated"], |page, _payload, cx| {
            page.reload_snippets();
            cx.notify();
        });
        subscribe_events(cx, &["peers-updated"], |page, _payload, cx| {
            page.reload_peers();
            page.refresh_adapters(cx);
            cx.notify();
        });
        subscribe_events(cx, &["adapters-updated"], |page, _payload, cx| {
            page.refresh_adapters(cx);
            cx.notify();
        });
        subscribe_events(cx, &["prefs-updated"], |page, _payload, cx| {
            let snap = prefs::snapshot();
            page.device_name = snap.device_name;
            page.disabled_adapters = snap.disabled_adapters;
            page.reload();
            page.refresh_adapters(cx);
            cx.notify();
        });
        subscribe_events(cx, &["pair-result"], |page, payload, cx| {
            if payload.get("ok").and_then(|v| v.as_bool()) == Some(false)
                && let Some(msg) = payload
                    .get("message")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
            {
                page.error = Some(msg.to_string().into());
            } else if payload.get("ok").and_then(|v| v.as_bool()) == Some(true) {
                page.error = None;
            }
            page.reload();
            cx.notify();
        });
        let initial_prefs = prefs::snapshot();
        let mut page = Self {
            lan,
            peers: Vec::new(),
            adapters: Vec::new(),
            device_name: initial_prefs.device_name,
            disabled_adapters: initial_prefs.disabled_adapters,
            pairs: Vec::new(),
            offers: Vec::new(),
            transfers: Vec::new(),
            snippets: Vec::new(),
            connection: Connection::Auto,
            text_target: None,
            text,
            copied_snippet: None,
            offer_destinations: HashMap::new(),
            offer_policies: HashMap::new(),
            error: None,
        };
        page.reload();
        page.refresh_adapters(cx);
        page
    }

    fn reload(&mut self) {
        self.reload_peers();
        self.reload_pairs();
        self.reload_offers();
        self.reload_transfers();
        self.reload_snippets();
    }

    fn reload_peers(&mut self) {
        self.peers = lan::peers_list(&self.lan);
    }

    fn reload_pairs(&mut self) {
        self.pairs = lan::pairs_list(&self.lan);
    }

    fn reload_offers(&mut self) {
        self.offers = lan::offers_list(&self.lan);
        let offer_ids: HashSet<&str> = self.offers.iter().map(|offer| offer.id.as_str()).collect();
        self.offer_destinations
            .retain(|id, _| offer_ids.contains(id.as_str()));
        self.offer_policies
            .retain(|id, _| offer_ids.contains(id.as_str()));
    }

    fn reload_transfers(&mut self) {
        self.transfers = lan::transfers_list(&self.lan);
    }

    fn reload_snippets(&mut self) {
        self.snippets = lan::snippets_list(&self.lan);
    }

    fn refresh_adapters(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let adapters = cx
                .background_executor()
                .spawn(async { adapters::list().unwrap_or_default() })
                .await;
            this.update(cx, |page, cx| {
                let changed = page
                    .adapters
                    .iter()
                    .map(|a| (&a.id, &a.ip, a.speed))
                    .ne(adapters.iter().map(|a| (&a.id, &a.ip, a.speed)));
                if changed {
                    page.adapters = adapters;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn local_ip(&self) -> Option<String> {
        let kind = self.connection.kind()?;
        self.adapters
            .iter()
            .filter(|adapter| {
                adapter.kind == kind && !adapters::is_disabled(adapter, &self.disabled_adapters)
            })
            .max_by_key(|adapter| adapter.speed)
            .map(|adapter| adapter.ip.clone())
    }

    fn local_ip_for(&self, target_ip: &str) -> Option<String> {
        let kind = self.connection.kind();
        let matches_kind = |adapter: &&Adapter| {
            !adapters::is_disabled(adapter, &self.disabled_adapters)
                && kind.is_none_or(|kind| adapter.kind == kind)
        };
        if let Ok(target) = target_ip.trim().parse::<std::net::Ipv4Addr>() {
            let target = u32::from(target);
            if let Some(adapter) = self
                .adapters
                .iter()
                .filter(matches_kind)
                .filter(|adapter| {
                    adapter
                        .ip
                        .parse::<std::net::Ipv4Addr>()
                        .ok()
                        .is_some_and(|local| {
                            let mask = !u32::MAX.checked_shr(adapter.prefix as u32).unwrap_or(0);
                            (u32::from(local) & mask) == (target & mask)
                        })
                })
                .max_by_key(|adapter| adapter.speed)
            {
                return Some(adapter.ip.clone());
            }
        }
        self.adapters
            .iter()
            .filter(matches_kind)
            .max_by_key(|adapter| adapter.speed)
            .map(|adapter| adapter.ip.clone())
    }

    fn matching_peers(&self) -> Vec<&Peer> {
        let disabled_names: Vec<&str> = self
            .adapters
            .iter()
            .filter(|adapter| adapters::is_disabled(adapter, &self.disabled_adapters))
            .map(|adapter| adapter.name.as_str())
            .collect();
        self.peers
            .iter()
            .filter(|peer| {
                peer.online
                    && !disabled_names.iter().any(|name| peer.adapter == *name)
                    && self
                        .connection
                        .kind()
                        .map(|kind| peer.kind == kind)
                        .unwrap_or(true)
            })
            .collect()
    }

    fn send_text(&mut self, ip: String, port: u16, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.text.read(cx).value().trim().to_string();
        if text.is_empty() {
            return;
        }
        let local_ip = self.local_ip_for(&ip);
        if self.connection != Connection::Auto && local_ip.is_none() {
            self.error =
                Some(format!("No {} network is connected.", self.connection.label()).into());
            cx.notify();
            return;
        }
        let lan = self.lan.clone();
        let target_ip = ip.clone();
        crate::ui::run_async_in(
            window,
            cx,
            async move { lan::send_text(lan, ip, Some(port), text, local_ip).await },
            move |page, window, result, cx| {
                if let Err(err) = result {
                    page.error = Some(err.into());
                } else {
                    if page
                        .text_target
                        .as_ref()
                        .is_some_and(|t| t.ip == target_ip && t.port == port)
                    {
                        page.text_target = None;
                        page.text
                            .update(cx, |state, cx| state.set_value("", window, cx));
                    }
                    page.error = None;
                }
                page.reload();
                cx.notify();
            },
        );
    }

    fn send_files(&mut self, ip: String, port: u16, folder: bool, cx: &mut Context<Self>) {
        let target = ip.clone();
        crate::ui::run_async(
            cx,
            async move {
                if folder {
                    platform::pick_folder_async(None)
                        .await
                        .map(|path| vec![path])
                        .unwrap_or_default()
                } else {
                    platform::pick_files_async("Choose files to send", true).await
                }
            },
            move |page, paths, cx| page.send_paths(target.clone(), port, paths, cx),
        );
    }

    fn send_paths(&mut self, ip: String, port: u16, paths: Vec<String>, cx: &mut Context<Self>) {
        if paths.is_empty() {
            return;
        }
        let local_ip = self.local_ip_for(&ip);
        if self.connection != Connection::Auto && local_ip.is_none() {
            self.error =
                Some(format!("No {} network is connected.", self.connection.label()).into());
            cx.notify();
            return;
        }
        let lan = self.lan.clone();
        crate::ui::run_async(
            cx,
            async move {
                lan::send(lan, ip, Some(port), paths, local_ip)
                    .await
                    .map(|_| ())
            },
            |page, result, cx| {
                match result {
                    Ok(()) => page.error = None,
                    Err(err) => page.error = Some(err.into()),
                }
                page.reload();
                cx.notify();
            },
        );
    }
}
mod views;

fn panel(theme: &Palette) -> gpui::Div {
    crate::ui::group_frame(theme)
        .flex()
        .flex_col()
        .flex_shrink_0()
        .min_w_0()
        .px(px(20.))
        .overflow_hidden()
}

fn section_title_row(title: &'static str, hint: Option<String>, theme: &Palette) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .flex_shrink_0()
        .min_w(px(0.))
        .gap(px(10.))
        .child(section_heading(title, None, theme))
        .child(div().flex_1())
        .when_some(hint, |el, hint| {
            el.child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(px(12.))
                    .text_color(theme.muted_foreground)
                    .child(hint),
            )
        })
}

impl TransferPage {
    fn device_button(&self, theme: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("transfer-device")
            .tab_index(0)
            .cursor_pointer()
            .role(gpui::Role::Button)
            .aria_label(format!("Device settings for {}", self.device_name))
            .debug_selector(|| "transfer-device".into())
            .flex()
            .items_center()
            .flex_shrink_0()
            .gap(px(7.))
            .h(px(36.))
            .max_w(px(240.))
            .px(px(14.))
            .rounded(px(crate::ui::CONTROL_RADIUS))
            .border_1()
            .border_color(theme.control_border)
            .bg(theme.card)
            .shadow(crate::ui::emboss_shadow(theme))
            .text_size(px(14.))
            .font_weight(gpui::FontWeight::MEDIUM)
            .text_color(theme.foreground)
            .hover(|style| style.bg(theme.muted))
            .focus_visible(|style| style.shadow(crate::ui::focus_ring(theme)))
            .tooltip(|window, cx| {
                gpui_component::tooltip::Tooltip::new(
                    "Open Settings to rename this device or configure transfers",
                )
                .build(window, cx)
            })
            .on_click(cx.listener(|_, _, window, cx| {
                window.dispatch_action(Box::new(crate::shell::NavigateSettings), cx);
            }))
            .child(row_icon("visuals/controls.svg", theme).size(px(16.)))
            .child(div().min_w_0().truncate().child(self.device_name.clone()))
    }

    fn connection_strip(
        &self,
        narrow: bool,
        theme: &Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        crate::ui::segment_strip(theme)
            .id("transfer-connections")
            .debug_selector(|| "transfer-connections".into())
            .role(gpui::Role::RadioGroup)
            .aria_label("Transfer network")
            .children(
                CONNECTIONS
                    .into_iter()
                    .map(|(option, label, icon, description)| {
                        let selected = self.connection == option;
                        crate::ui::segment(
                            SharedString::from(format!("connection-{label}")),
                            selected,
                            theme,
                        )
                        .debug_selector(move || label.to_owned())
                        .aria_label(description)
                        .tooltip(move |window, cx| {
                            gpui_component::tooltip::Tooltip::new(description).build(window, cx)
                        })
                        .px(px(if narrow { 6. } else { 13. }))
                        .on_click(cx.listener(move |page, _, _, cx| {
                            page.select_connection(option, cx);
                        }))
                        .child(
                            row_icon(icon, theme)
                                .size(px(14.))
                                .when(selected, |el| el.text_color(theme.accent_text)),
                        )
                        .child(crate::ui::active_label(label))
                    }),
            )
    }

    fn connection_bar(
        &self,
        window: &Window,
        theme: &Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let narrow = crate::shell::workspace_width(window, cx) < px(660.);
        div()
            .flex()
            .flex_shrink_0()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(px(12.))
            .child(
                div()
                    .id("transfer-network-label")
                    .debug_selector(|| "local-device".into())
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(7.))
                    .h(px(35.))
                    .tooltip(|window, cx| {
                        gpui_component::tooltip::Tooltip::new(
                            "Filter nearby devices and route outgoing transfers over this network",
                        )
                        .build(window, cx)
                    })
                    .child(row_icon("visuals/networks.svg", theme).size(px(15.)))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(theme.muted_foreground)
                            .child("Transfer network"),
                    ),
            )
            .child(self.connection_strip(narrow, theme, cx))
    }

    fn select_connection(&mut self, option: Connection, cx: &mut Context<Self>) {
        self.connection = option;
        self.error = None;
        self.refresh_adapters(cx);
        cx.notify();
    }

    fn composer(
        &self,
        target: &TextTarget,
        theme: &Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        div()
            .debug_selector(|| "send-text-row".into())
            .flex()
            .flex_col()
            .gap(px(8.))
            .py(px(12.))
            .child(section_heading(
                "Send text",
                Some(format!("to {}", target.name)),
                theme,
            ))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.))
                    .child(crate::ui::text_input(
                        Input::new(&self.text).flex_1().min_w(px(160.)),
                        theme,
                    ))
                    .child(
                        window_action_button(
                            "send-text",
                            "Send",
                            true,
                            theme,
                            cx,
                            |page, window, cx| {
                                if let Some(target) = page.text_target.clone() {
                                    page.send_text(target.ip, target.port, window, cx);
                                }
                            },
                        )
                        .debug_selector(|| "send-text".into()),
                    )
                    .child(
                        window_action_button(
                            "cancel-text",
                            "Cancel",
                            false,
                            theme,
                            cx,
                            |page, window, cx| {
                                page.text_target = None;
                                page.text
                                    .update(cx, |state, cx| state.set_value("", window, cx));
                                cx.notify();
                            },
                        )
                        .debug_selector(|| "cancel-text".into()),
                    ),
            )
    }

    fn snippet_row(
        &self,
        snippet: &ReceivedSnippet,
        theme: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = snippet.id.clone();
        let text = snippet.text.clone();
        let copied = self.copied_snippet.as_deref() == Some(id.as_str());
        div()
            .flex()
            .items_start()
            .gap(px(8.))
            .py(px(12.))
            .child(
                div()
                    .flex()
                    .min_w_0()
                    .flex_1()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div()
                                    .truncate()
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .child(snippet.from_name.clone()),
                            )
                            .child(status_text(
                                format_when(snippet.received_at),
                                theme.muted_foreground,
                            )),
                    )
                    .child(div().text_size(px(12.)).child(text.clone())),
            )
            .child(if copied {
                crate::ui::start_button(
                    SharedString::from(format!("copy-snippet-{id}")),
                    icon_label("icons/check.svg", "Copied"),
                    theme,
                    cx,
                    move |page, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                        page.copied_snippet = Some(id.clone());
                        cx.notify();
                    },
                )
                .min_w(px(108.))
                .into_any_element()
            } else {
                action_button(
                    SharedString::from(format!("copy-snippet-{id}")),
                    icon_label("icons/copy.svg", "Copy"),
                    false,
                    theme,
                    cx,
                    move |page, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                        page.copied_snippet = Some(id.clone());
                        cx.notify();
                    },
                )
                .min_w(px(108.))
                .into_any_element()
            })
            .into_any_element()
    }
}

impl Render for TransferPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = palette();
        let peers = self.matching_peers();
        let (recent, active): (Vec<_>, Vec<_>) = self
            .transfers
            .iter()
            .partition(|item| transfer_finished(item));
        let scanning = self.connection == Connection::Auto || self.local_ip().is_some();
        let mut peer_elements = Vec::with_capacity(peers.len() * 2);
        let mut target_on_peer = false;
        for peer in peers {
            let targets_peer = self
                .text_target
                .as_ref()
                .is_some_and(|target| target.ip == peer.ip && target.port == peer.port);
            if targets_peer {
                target_on_peer = true;
                if let Some(target) = self.text_target.as_ref() {
                    peer_elements.push(self.composer(target, theme, cx).into_any_element());
                }
            }
            peer_elements.push(self.peer_row(peer, theme, cx));
        }
        let orphan_target = if target_on_peer {
            None
        } else {
            self.text_target.clone()
        };

        let tall = window.viewport_size().height >= px(640.);
        page_frame("transfer-scroll", theme)
            .size_full()
            .bg(theme.background)
            .p(px(16.))
            .pt(px(0.))
            .px(crate::ui::page_inset(window, cx))
            .gap(px(if window.viewport_size().height < px(500.) {
                8.
            } else {
                24.
            }))
            .when(tall, |el| {
                el.child(crate::ui::page_header_row(
                    "Transfer",
                    "",
                    self.device_button(theme, cx),
                    theme,
                ))
            })
            .child(self.connection_bar(window, theme, cx))
            .when_some(self.error.clone(), |el, error| {
                el.child(crate::ui::error_line(error, theme))
            })
            .when(!self.pairs.is_empty(), |el| {
                el.child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_shrink_0()
                        .gap(px(8.))
                        .child(section_title_row(
                            "Pairing",
                            Some("Check that the codes match on both devices.".into()),
                            theme,
                        ))
                        .child(panel(theme).children(self.pairs.iter().enumerate().map(
                            |(index, pair)| {
                                div()
                                    .when(index > 0, |el| {
                                        el.border_t_1().border_color(theme.border)
                                    })
                                    .child(self.pairing_row(pair, theme, cx))
                            },
                        ))),
                )
            })
            .when(!self.offers.is_empty(), |el| {
                el.child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_shrink_0()
                        .gap(px(8.))
                        .child(section_title_row("Incoming offers", None, theme))
                        .child(panel(theme).children(self.offers.iter().enumerate().map(
                            |(index, offer)| {
                                div()
                                    .when(index > 0, |el| {
                                        el.border_t_1().border_color(theme.border)
                                    })
                                    .child(self.offer_row(offer, theme, cx))
                            },
                        ))),
                )
            })
            .when(!active.is_empty(), |el| {
                el.child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_shrink_0()
                        .gap(px(12.))
                        .child(section_title_row("Sending", None, theme))
                        .child(panel(theme).children(active.into_iter().enumerate().map(
                            |(index, item)| {
                                div()
                                    .when(index > 0, |el| {
                                        el.border_t_1().border_color(theme.border)
                                    })
                                    .child(self.transfer_row(item, theme, cx))
                            },
                        ))),
                )
            })
            .when_some(orphan_target, |el, target| {
                el.child(panel(theme).child(self.composer(&target, theme, cx)))
            })
            .when(peer_elements.is_empty(), |el| {
                let (title, hint) = if scanning {
                    (
                        "Looking for nearby devices…",
                        "Open Siphon on another computer on the same network.",
                    )
                } else {
                    (
                        "No network connection",
                        "Connect to the selected network or choose Auto.",
                    )
                };
                let compact = window.viewport_size().height < px(640.);
                let vacant = self.transfers.is_empty()
                    && self.pairs.is_empty()
                    && self.offers.is_empty()
                    && self.snippets.is_empty()
                    && self.text_target.is_none();
                if !vacant {
                    return el.child(crate::ui::empty_state(title, hint, theme).flex_shrink_0());
                }
                el.child(
                    crate::ui::welcome(
                        crate::ui::art::Scene::Discovery { scanning },
                        compact,
                        title,
                        hint,
                        theme,
                    )
                    .child(
                        window_action_button(
                            "discovery-action",
                            icon_label(
                                if scanning {
                                    "visuals/share.svg"
                                } else {
                                    "visuals/networks.svg"
                                },
                                if scanning {
                                    "Share via browser"
                                } else {
                                    "Check networks"
                                },
                            ),
                            false,
                            theme,
                            cx,
                            move |_, window, cx| {
                                if scanning {
                                    window
                                        .dispatch_action(Box::new(crate::shell::NavigateShare), cx);
                                } else {
                                    window.dispatch_action(
                                        Box::new(crate::shell::NavigateNetworks),
                                        cx,
                                    );
                                }
                            },
                        )
                        .mt(px(10.))
                        .debug_selector(|| "discovery-action".into()),
                    ),
                )
            })
            .when(!peer_elements.is_empty(), |el| {
                el.child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_shrink_0()
                        .gap(px(12.))
                        .child(section_title_row(
                            "Nearby devices",
                            Some("Drop files on a device to send".into()),
                            theme,
                        ))
                        .child(
                            panel(theme).children(peer_elements.into_iter().enumerate().map(
                                |(index, row)| {
                                    div()
                                        .when(index > 0, |el| {
                                            el.border_t_1().border_color(theme.border)
                                        })
                                        .child(row)
                                },
                            )),
                        ),
                )
            })
            .when(!recent.is_empty(), |el| {
                el.child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_shrink_0()
                        .gap(px(8.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .child(section_heading(
                                    "Recent transfers",
                                    Some(recent.len().to_string()),
                                    theme,
                                ))
                                .child(div().flex_1())
                                .child(crate::ui::ghost_danger_button(
                                    "clear-finished",
                                    icon_label("icons/delete.svg", "Clear finished"),
                                    theme,
                                    cx,
                                    |page, cx| {
                                        lan::clear_finished_transfers(&page.lan);
                                        page.reload();
                                        cx.notify();
                                    },
                                )),
                        )
                        .child(panel(theme).children(recent.into_iter().enumerate().map(
                            |(index, item)| {
                                div()
                                    .when(index > 0, |el| {
                                        el.border_t_1().border_color(theme.border)
                                    })
                                    .child(self.transfer_row(item, theme, cx))
                            },
                        ))),
                )
            })
            .when(!self.snippets.is_empty(), |el| {
                el.child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_shrink_0()
                        .gap(px(8.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .child(section_heading(
                                    "Received text",
                                    Some(self.snippets.len().to_string()),
                                    theme,
                                ))
                                .child(div().flex_1())
                                .child(crate::ui::ghost_danger_button(
                                    "clear-snippets",
                                    icon_label("icons/delete.svg", "Clear"),
                                    theme,
                                    cx,
                                    |page, cx| {
                                        lan::clear_snippets(&page.lan);
                                        page.reload();
                                        cx.notify();
                                    },
                                )),
                        )
                        .child(panel(theme).children(self.snippets.iter().enumerate().map(
                            |(index, snippet)| {
                                div()
                                    .when(index > 0, |el| {
                                        el.border_t_1().border_color(theme.border)
                                    })
                                    .child(self.snippet_row(snippet, theme, cx))
                            },
                        ))),
                )
            })
            .map(|frame| crate::ui::with_scrollbar(frame, window, cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext, VisualTestContext};
    use siphon_core::lan::OfferFile;

    #[gpui::test]
    async fn renders_and_switches_connections(cx: &mut TestAppContext) {
        let window = cx
            .update(|cx| {
                gpui_component::init(cx);
                cx.open_window(Default::default(), |window, cx| {
                    cx.new(|cx| TransferPage::new(window, cx, LanState::default()))
                })
            })
            .await
            .unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        let page = window.root(&mut cx).unwrap();

        assert_eq!(format_code("123456"), "123 456");
        assert_eq!(format_code("abc"), "abc");

        cx.simulate_scale_factor_change(1.25);
        for width in [744., 760., 1180.] {
            cx.simulate_resize(gpui::size(px(width), px(460.)));
            cx.update(|window, cx| window.draw(cx).clear(cx));

            let device = cx.debug_bounds("local-device").unwrap();
            let track = cx.debug_bounds("transfer-connections").unwrap();
            // The border and insets snap to physical pixels at fractional scale.
            assert!((device.left() - px(16.)).abs() <= px(0.8));
            assert!(
                track.left() >= device.right() && track.right() <= px(width - 16.),
                "connection track at {width}: {track:?}"
            );
            let mut prev_right = track.left();
            for (_, label, _, _) in CONNECTIONS {
                let filter = cx.debug_bounds(label).unwrap();
                assert!(
                    filter.left() > prev_right
                        && filter.right() < track.right()
                        && filter.top() > track.top()
                        && filter.bottom() < track.bottom(),
                    "{label} at {width}: {filter:?} in {track:?}"
                );
                prev_right = filter.right();
            }
        }
        cx.simulate_resize(gpui::size(px(744.), px(460.)));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let device = cx.debug_bounds("local-device").unwrap();
        for (option, label, _, _) in CONNECTIONS.into_iter().cycle().skip(1).take(4) {
            let filter = cx.debug_bounds(label).unwrap();
            assert!(filter.left() >= device.right() && filter.right() <= px(728.));
            cx.simulate_click(filter.center(), Default::default());
            cx.update(|window, cx| window.draw(cx).clear(cx));
            assert!(page.read_with(&cx, |page, _| page.connection == option));
            assert_eq!(cx.debug_bounds(label).unwrap(), filter);
        }

        page.update(&mut cx, |page, cx| {
            page.device_name = "Long device name ".repeat(12);
            page.peers.push(Peer {
                id: "peer".into(),
                name: "Work laptop ".repeat(20),
                ip: "192.168.1.10".into(),
                port: 9000,
                kind: "wifi".into(),
                adapter: "Wi-Fi".into(),
                trusted: false,
                online: true,
                last_seen: 0,
            });
            page.pairs.push(PairPrompt {
                id: "request".into(),
                role: "incoming".into(),
                ip: "192.168.1.10".into(),
                name: "Work laptop ".repeat(20),
                port: 9000,
                code: "123456".into(),
                stage: "awaiting-you".into(),
            });
            page.transfers.push(TransferItem {
                id: "active".into(),
                direction: "send".into(),
                peer_ip: "192.168.1.11".into(),
                peer_name: "Desktop".into(),
                status: "sending".into(),
                total_bytes: 1024,
                transferred_bytes: 512,
                speed_bps: 100,
                file_count: 1,
                current_file: "archive.zip".into(),
                destination: String::new(),
                error: None,
                started_at: 0,
                finished_at: None,
            });
            cx.notify();
        });
        for (width, height) in [(592., 360.), (744., 460.), (1280., 780.)] {
            cx.simulate_resize(gpui::size(px(width), px(height)));
            cx.update(|window, cx| window.draw(cx).clear(cx));
            let device = cx.debug_bounds("local-device").unwrap();
            let filters = cx.debug_bounds("Thunderbolt").unwrap();
            let pair = cx.debug_bounds("pair-request").unwrap();
            let cancel = cx.debug_bounds("cancel-transfer").unwrap();
            assert!(filters.bottom() <= pair.top() && pair.bottom() <= cancel.top());
            assert!(cancel.bottom() <= px(height), "{cancel:?}");
            for control in [
                device,
                filters,
                pair,
                cancel,
                cx.debug_bounds("send-folder").unwrap(),
            ] {
                assert!(control.right() <= px(width - 16.), "{control:?} at {width}");
            }
        }

        cx.simulate_resize(gpui::size(px(592.), px(360.)));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.simulate_event(gpui::ScrollEvent {
            position: gpui::point(px(300.), px(180.)),
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-1000.))),
            ..Default::default()
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let peer = cx.debug_bounds("peer-row").unwrap();
        let text = cx.debug_bounds("peer-text").unwrap();
        let folder = cx.debug_bounds("send-folder").unwrap();
        assert!(peer.bottom() <= px(360.), "{peer:?}");
        assert!(text.bottom() <= px(360.) && folder.bottom() <= px(360.));
        assert!(folder.left() >= px(16.) && folder.right() <= px(576.));

        cx.simulate_click(text.center(), Default::default());
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(page.read_with(&cx, |page, _| page.text_target.is_some()));
        assert!(cx.update(|window, cx| {
            let page = page.read(cx);
            page.text.read(cx).focus_handle(cx).is_focused(window)
        }));
        let cancel_text = cx.debug_bounds("cancel-text").unwrap();
        assert!(
            cancel_text.top() >= px(0.) && cancel_text.bottom() <= px(360.),
            "{cancel_text:?}"
        );
        cx.simulate_click(cancel_text.center(), Default::default());
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(page.read_with(&cx, |page, _| page.text_target.is_none()));

        page.update(&mut cx, |page, cx| {
            page.connection = Connection::Wifi;
            page.adapters.clear();
            page.error = None;
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let position = cx.debug_bounds("peer-row").unwrap().center();
        let dropped = tempfile::NamedTempFile::new().unwrap();
        let paths = ExternalPaths([dropped.path().to_path_buf()].into_iter().collect());
        cx.simulate_event(gpui::FileDropEvent::Entered { position, paths });
        cx.simulate_event(gpui::FileDropEvent::Pending { position });
        cx.simulate_event(gpui::FileDropEvent::Submit { position });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert_eq!(
            page.read_with(&cx, |page, _| page.error.clone()).as_deref(),
            Some("No Wi-Fi network is connected.")
        );

        page.update(&mut cx, |page, cx| {
            page.error = None;
            page.offers.push(PendingOffer {
                id: "offer".into(),
                from_name: "Long sender ".repeat(16),
                ip: "192.168.1.12".into(),
                files: (0..8)
                    .map(|index| OfferFile {
                        name: format!("very-long-file-name-{index}.zip"),
                        size: 1024,
                        dir: false,
                    })
                    .collect(),
                file_count: 8,
                total_bytes: 8192,
            });
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.simulate_event(gpui::ScrollEvent {
            position: gpui::point(px(300.), px(180.)),
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(1000.))),
            ..Default::default()
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.simulate_event(gpui::ScrollEvent {
            position: gpui::point(px(300.), px(180.)),
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-240.))),
            ..Default::default()
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let offer = cx.debug_bounds("offer-row").unwrap();
        let accept = cx.debug_bounds("offer-accept").unwrap();
        let decline = cx.debug_bounds("offer-decline").unwrap();
        assert!(
            offer.left() >= px(16.) && offer.right() <= px(576.),
            "{offer:?}"
        );
        assert!(accept.right() <= px(576.) && decline.right() <= px(576.));
        assert!(
            accept.top() >= px(0.) && accept.bottom() <= px(360.),
            "{accept:?}"
        );
    }

    #[gpui::test]
    async fn header_and_labeled_connection_buttons_never_shift(cx: &mut TestAppContext) {
        let window = cx
            .update(|cx| {
                gpui_component::init(cx);
                cx.open_window(Default::default(), |window, cx| {
                    cx.new(|cx| TransferPage::new(window, cx, LanState::default()))
                })
            })
            .await
            .unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        let page = window.root(&mut cx).unwrap();
        page.update(&mut cx, |page, cx| {
            page.adapters.clear();
            page.connection = Connection::Auto;
            cx.notify();
        });

        for (width, height) in [(960., 720.), (1180., 760.), (1280., 780.)] {
            cx.simulate_resize(gpui::size(px(width), px(height)));
            cx.update(|window, cx| window.draw(cx).clear(cx));

            let initial_device = cx.debug_bounds("transfer-device").unwrap();
            let initial_track = cx.debug_bounds("transfer-connections").unwrap();
            let initial_label = cx.debug_bounds("local-device").unwrap();
            let initial_buttons = CONNECTIONS.map(|(_, label, _, _)| {
                let bounds = cx.debug_bounds(label).unwrap();
                // Visible text labels make each segment wider than an icon-only button.
                assert!(
                    bounds.size.width >= px(52.),
                    "{label} appears collapsed to icon-only at {width}x{height}: {bounds:?}"
                );
                bounds
            });

            // Switching the active network must not shift the device button or
            // any labeled connection button.
            for (option, label, _, _) in CONNECTIONS.into_iter().cycle().skip(1).take(4) {
                let target = cx.debug_bounds(label).unwrap();
                cx.simulate_click(target.center(), Default::default());
                cx.update(|window, cx| window.draw(cx).clear(cx));
                assert!(page.read_with(&cx, |page, _| page.connection == option));
                assert_eq!(
                    cx.debug_bounds("transfer-device").unwrap(),
                    initial_device,
                    "device button shifted when selecting {label} at {width}x{height}"
                );
                assert_eq!(
                    cx.debug_bounds("transfer-connections").unwrap(),
                    initial_track,
                    "connection strip shifted when selecting {label} at {width}x{height}"
                );
                assert_eq!(
                    cx.debug_bounds("local-device").unwrap(),
                    initial_label,
                    "network label shifted when selecting {label} at {width}x{height}"
                );
                for (index, (_, name, _, _)) in CONNECTIONS.iter().enumerate() {
                    assert_eq!(
                        cx.debug_bounds(name).unwrap(),
                        initial_buttons[index],
                        "{name} button shifted when selecting {label} at {width}x{height}"
                    );
                }
            }
        }
    }
}
