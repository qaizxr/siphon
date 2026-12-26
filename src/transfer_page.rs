//! Transfer page: nearby devices, pairing, offers, transfers and text
//! snippets.

use std::collections::HashMap;

use gpui::{
    AnimationExt as _, AnyElement, AppContext as _, ClipboardItem, Context, Entity, ExternalPaths,
    InteractiveElement, IntoElement, ParentElement, Render, SharedString, SpringAnimation, Styled,
    Window, div, prelude::FluentBuilder, px,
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
    action_button, card, empty_state, format_bytes, format_speed, icon_label, item_list, muted,
    page_frame, page_header, row_icon, section_heading, status_text, subscribe_events,
    window_action_button,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Connection {
    Auto,
    Wifi,
    Ethernet,
    Thunderbolt,
}

const CONNECTIONS: [(Connection, &str, &str); 4] = [
    (Connection::Auto, "Auto", "icons/networks.svg"),
    (Connection::Wifi, "Wi-Fi", "icons/wifi.svg"),
    (Connection::Ethernet, "Ethernet", "icons/ethernet.svg"),
    (
        Connection::Thunderbolt,
        "Thunderbolt",
        "icons/thunderbolt.svg",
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
            .find(|(connection, _, _)| *connection == self)
            .map(|(_, label, _)| *label)
            .unwrap_or("Auto")
    }
}

fn kind_label(kind: &str) -> &'static str {
    match kind {
        "wifi" => "Wi-Fi",
        "mobile" => "Mobile",
        "thunderbolt" => "Thunderbolt",
        _ => "Ethernet",
    }
}

fn kind_icon(kind: &str) -> &'static str {
    match kind {
        "wifi" => "icons/wifi.svg",
        "mobile" => "icons/mobile.svg",
        "thunderbolt" => "icons/thunderbolt.svg",
        _ => "icons/ethernet.svg",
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
        subscribe_events(
            cx,
            &[
                "peers-updated",
                "pairing-updated",
                "offers-updated",
                "transfers-updated",
                "snippets-updated",
            ],
            |page, _payload, cx| {
                page.reload();
                cx.notify();
            },
        );
        subscribe_events(cx, &["prefs-updated"], |page, _payload, cx| {
            let snap = prefs::snapshot();
            page.device_name = snap.device_name;
            page.disabled_adapters = snap.disabled_adapters;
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
        self.peers = lan::peers_list(&self.lan);
        self.pairs = lan::pairs_list(&self.lan);
        self.offers = lan::offers_list(&self.lan);
        self.transfers = lan::transfers_list(&self.lan);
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
        if self.connection != Connection::Auto && self.local_ip().is_none() {
            self.error =
                Some(format!("No {} network is connected.", self.connection.label()).into());
            cx.notify();
            return;
        }
        let local_ip = self.local_ip();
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
        if self.connection != Connection::Auto && self.local_ip().is_none() {
            self.error =
                Some(format!("No {} network is connected.", self.connection.label()).into());
            cx.notify();
            return;
        }
        let local_ip = self.local_ip();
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
impl Render for TransferPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = palette();
        let peers = self
            .matching_peers()
            .into_iter()
            .cloned()
            .collect::<Vec<_>>();
        let pairs = self.pairs.clone();
        let offers = self.offers.clone();
        let transfers = self.transfers.clone();
        let snippets = self.snippets.clone();
        let active: Vec<_> = transfers
            .iter()
            .filter(|item| !transfer_finished(item))
            .cloned()
            .collect();
        let recent: Vec<_> = transfers
            .iter()
            .filter(|item| transfer_finished(item))
            .cloned()
            .collect();
        let connection = self.connection;
        let scanning = connection == Connection::Auto || self.local_ip().is_some();
        let text_target = self.text_target.as_ref().map(|target| target.name.clone());

        let sidebar = crate::ui::sidebar_shell(theme)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .gap(px(2.))
                    .p(px(12.))
                    .child(crate::ui::sidebar_heading("Connection", theme))
                    .children(CONNECTIONS.into_iter().enumerate().map(
                        |(idx, (option, label, icon))| {
                            let active = connection == option;
                            crate::ui::sidebar_nav_row(
                                SharedString::from(format!("connection-{label}")),
                                ("spring-connection", idx),
                                Some(icon),
                                label,
                                None,
                                active,
                                false,
                                theme,
                                cx.listener(move |page, _, _, cx| {
                                    page.connection = option;
                                    page.error = None;
                                    page.refresh_adapters(cx);
                                    cx.notify();
                                }),
                                None,
                            )
                        },
                    )),
            )
            .child(
                crate::ui::sidebar_footer(theme)
                    .flex_col()
                    .items_start()
                    .justify_center()
                    .gap(px(3.))
                    .child(muted(
                        if scanning {
                            "Visible on LAN"
                        } else {
                            "Offline"
                        }
                        .into(),
                        12.,
                        theme,
                    ))
                    .child(
                        div()
                            .truncate()
                            .w_full()
                            .text_size(px(13.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(theme.foreground)
                            .child(self.device_name.clone()),
                    ),
            );

        let completely_empty = peers.is_empty()
            && pairs.is_empty()
            && offers.is_empty()
            && active.is_empty()
            && recent.is_empty()
            && snippets.is_empty()
            && text_target.is_none();

        let discovery_message = || {
            if scanning {
                empty_state(
                    "Looking for nearby devices…",
                    "Open Siphon on another computer on this network.",
                    theme,
                )
            } else {
                empty_state(
                    "No network connection",
                    "Connect to Wi-Fi or Ethernet to find nearby devices.",
                    theme,
                )
            }
        };
        div()
            .flex()
            .flex_row()
            .size_full()
            .min_h_0()
            .bg(theme.background)
            .text_color(theme.foreground)
            .text_size(px(13.))
            .child(sidebar)
            .child(
                page_frame("transfer-scroll", theme)
                    .px(px(28.))
                    .py(px(22.))
                    .gap(px(18.))
                    .child(page_header(
                        "LAN Transfer",
                        Some("Send files, folders, or text to nearby Siphon devices."),
                        None,
                        theme,
                    ))
                    .when_some(self.error.clone(), |el, error| {
                        el.child(crate::ui::error_line(error, theme))
                    })
                    .when(completely_empty, |el| el.child(discovery_message()))
                    .when(!completely_empty, |el| {
                        el.when_some(text_target, |el, name| {
                            el.child(
                                card(theme)
                                    .child(section_heading(
                                        "Send text",
                                        Some(format!("to {name}")),
                                        theme,
                                    ))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(8.))
                                            .child(crate::ui::text_input(
                                                Input::new(&self.text).flex_1().min_w_0(),
                                                theme,
                                            ))
                                            .child(window_action_button(
                                                "send-text",
                                                "Send",
                                                true,
                                                theme,
                                                cx,
                                                |page, window, cx| {
                                                    if let Some(target) = page.text_target.clone() {
                                                        page.send_text(
                                                            target.ip.clone(),
                                                            target.port,
                                                            window,
                                                            cx,
                                                        );
                                                    }
                                                },
                                            ))
                                            .child(window_action_button(
                                                "cancel-text",
                                                "Cancel",
                                                false,
                                                theme,
                                                cx,
                                                |page, window, cx| {
                                                    page.text_target = None;
                                                    page.text.update(cx, |state, cx| {
                                                        state.set_value("", window, cx)
                                                    });
                                                    cx.notify();
                                                },
                                            )),
                                    ),
                            )
                        })
                        .when(!pairs.is_empty(), |el| {
                            el.child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(8.))
                                    .child(section_heading("Pairing", None, theme))
                                    .child(
                                        div()
                                            .border_t_1()
                                            .border_color(theme.border)
                                            .overflow_hidden()
                                            .child(item_list(
                                                theme,
                                                pairs
                                                    .iter()
                                                    .map(|pair| self.pairing_row(pair, theme, cx)),
                                            )),
                                    ),
                            )
                        })
                        .when(!offers.is_empty(), |el| {
                            el.child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(8.))
                                    .child(section_heading("Incoming offers", None, theme))
                                    .child(
                                        div()
                                            .border_t_1()
                                            .border_color(theme.border)
                                            .overflow_hidden()
                                            .child(item_list(
                                                theme,
                                                offers
                                                    .iter()
                                                    .map(|offer| self.offer_card(offer, theme, cx)),
                                            )),
                                    ),
                            )
                        })
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(8.))
                                .child(section_heading(
                                    "Nearby devices",
                                    (!peers.is_empty()).then(|| peers.len().to_string()),
                                    theme,
                                ))
                                .when(peers.is_empty(), |el| el.child(discovery_message()))
                                .when(!peers.is_empty(), |el| {
                                    el.child(
                                        div()
                                            .border_t_1()
                                            .border_color(theme.border)
                                            .overflow_hidden()
                                            .child(item_list(
                                                theme,
                                                peers
                                                    .iter()
                                                    .map(|peer| self.peer_row(peer, theme, cx)),
                                            )),
                                    )
                                }),
                        )
                        .when(!active.is_empty(), |el| {
                            el.child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(8.))
                                    .child(section_heading(
                                        "Active transfers",
                                        Some(active.len().to_string()),
                                        theme,
                                    ))
                                    .children(
                                        active
                                            .iter()
                                            .map(|transfer| self.transfer_row(transfer, theme, cx)),
                                    ),
                            )
                        })
                        .when(!recent.is_empty(), |el| {
                            el.child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(8.))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .child(section_heading(
                                                "Recent transfers",
                                                Some(recent.len().to_string()),
                                                theme,
                                            ))
                                            .child(action_button(
                                                "clear-finished",
                                                icon_label("icons/delete.svg", "Clear finished"),
                                                false,
                                                theme,
                                                cx,
                                                |page, cx| {
                                                    lan::clear_finished_transfers(&page.lan);
                                                    page.reload();
                                                    cx.notify();
                                                },
                                            )),
                                    )
                                    .children(
                                        recent
                                            .iter()
                                            .map(|transfer| self.transfer_row(transfer, theme, cx)),
                                    ),
                            )
                        })
                        .when(!snippets.is_empty(), |el| {
                            el.child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(8.))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .child(section_heading(
                                                "Received text",
                                                Some(snippets.len().to_string()),
                                                theme,
                                            ))
                                            .child(action_button(
                                                "clear-snippets",
                                                icon_label("icons/delete.svg", "Clear"),
                                                false,
                                                theme,
                                                cx,
                                                |page, cx| {
                                                    lan::clear_snippets(&page.lan);
                                                    page.reload();
                                                    cx.notify();
                                                },
                                            )),
                                    )
                                    .children(snippets.into_iter().map(|snippet| {
                                        let snippet_id = snippet.id.clone();
                                        let snippet_text = snippet.text.clone();
                                        let copied = self.copied_snippet.as_deref()
                                            == Some(snippet_id.as_str());
                                        div()
                                            .flex()
                                            .items_start()
                                            .justify_between()
                                            .gap(px(12.))
                                            .border_b_1()
                                            .border_color(theme.border)
                                            .px(px(14.))
                                            .py(px(12.))
                                            .child(
                                                div()
                                                    .flex()
                                                    .min_w(px(0.))
                                                    .flex_1()
                                                    .flex_col()
                                                    .gap(px(4.))
                                                    .child(
                                                        div()
                                                            .flex()
                                                            .items_center()
                                                            .gap(px(8.))
                                                            .text_size(px(12.))
                                                            .text_color(theme.muted_foreground)
                                                            .child(
                                                                div()
                                                                    .font_weight(
                                                                        gpui::FontWeight::MEDIUM,
                                                                    )
                                                                    .text_color(theme.foreground)
                                                                    .child(
                                                                        snippet.from_name.clone(),
                                                                    ),
                                                            )
                                                            .child(format_when(
                                                                snippet.received_at,
                                                            )),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_size(px(14.))
                                                            .child(snippet.text.clone()),
                                                    ),
                                            )
                                            .child(
                                                action_button(
                                                    SharedString::from(format!(
                                                        "copy-snippet-{}",
                                                        snippet.id
                                                    )),
                                                    icon_label(
                                                        if copied {
                                                            "icons/check.svg"
                                                        } else {
                                                            "icons/copy.svg"
                                                        },
                                                        if copied { "Copied" } else { "Copy" },
                                                    ),
                                                    false,
                                                    theme,
                                                    cx,
                                                    move |page, cx| {
                                                        cx.write_to_clipboard(
                                                            ClipboardItem::new_string(
                                                                snippet_text.clone(),
                                                            ),
                                                        );
                                                        page.copied_snippet =
                                                            Some(snippet_id.clone());
                                                        cx.notify();
                                                    },
                                                )
                                                .min_w(px(84.)),
                                            )
                                    })),
                            )
                        })
                    }),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext, VisualTestContext};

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

        for connection in [
            Connection::Wifi,
            Connection::Ethernet,
            Connection::Thunderbolt,
            Connection::Auto,
        ] {
            page.update_in(&mut cx, |page, _window, cx| {
                page.connection = connection;
                cx.notify();
            });
            cx.update(|window, cx| window.draw(cx).clear(cx));
        }
    }
}
