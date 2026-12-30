use super::*;
impl TransferPage {
    pub(super) fn peer_row(
        &self,
        peer: &Peer,
        theme: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let ip = peer.ip.clone();
        let port = peer.port;
        let ip_text = ip.clone();
        let ip_pair = ip.clone();
        let ip_files = ip.clone();
        let ip_folder = ip.clone();
        let ip_drop = ip.clone();
        let name = peer.name.clone();
        let trusted = peer.trusted;
        let pairing = self.pairs.iter().any(|pair| pair.ip == peer.ip);

        div()
            .id(SharedString::from(format!("peer-{ip}")))
            .debug_selector(|| "peer-row".into())
            .drag_over::<ExternalPaths>(|style, _, _, _| style.bg(palette().control_selected))
            .on_drop(
                cx.listener(move |page, paths: &ExternalPaths, _window, cx| {
                    let paths: Vec<String> = paths
                        .paths()
                        .iter()
                        .map(|path| path.to_string_lossy().to_string())
                        .collect();
                    page.send_paths(ip_drop.clone(), port, paths, cx);
                }),
            )
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(px(14.))
            .min_h(px(68.))
            .py(px(14.))
            .hover(|style| style.bg(theme.surface_hover.opacity(0.35)))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w(px(150.))
                    .items_center()
                    .gap(px(14.))
                    .child(
                        gpui::img("visuals/type-computer.svg")
                            .size(px(54.))
                            .flex_shrink_0(),
                    )
                    .child(
                        div()
                            .flex()
                            .min_w_0()
                            .flex_col()
                            .gap(px(3.))
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(15.5))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(theme.foreground)
                                    .child(peer.name.clone()),
                            )
                            .child(
                                div()
                                    .min_w(px(0.))
                                    .truncate()
                                    .text_size(px(13.))
                                    .text_color(theme.muted_foreground)
                                    .child(format!("{} · {}", kind_label(&peer.kind), peer.ip)),
                            ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        crate::ui::window_icon_tool_button(
                            SharedString::from(format!("text-{ip}")),
                            "visuals/clipboard.svg",
                            "Send text",
                            theme,
                            cx,
                            move |page, window, cx| {
                                page.text_target = Some(TextTarget {
                                    ip: ip_text.clone(),
                                    port,
                                    name: name.clone(),
                                });
                                page.text
                                    .update(cx, |state, cx| state.set_value("", window, cx));
                                page.text.read(cx).focus_handle(cx).focus(window, cx);
                                cx.notify();
                            },
                        )
                        .debug_selector(|| "peer-text".into()),
                    )
                    .child(
                        crate::ui::icon_tool_button(
                            SharedString::from(format!("folder-{ip}")),
                            "icons/folder-open.svg",
                            "Send folder",
                            theme,
                            cx,
                            move |page, cx| page.send_files(ip_folder.clone(), port, true, cx),
                        )
                        .debug_selector(|| "send-folder".into()),
                    )
                    .when(!trusted && !pairing, |el| {
                        el.child(
                            action_button(
                                SharedString::from(format!("pair-{ip}")),
                                icon_label("visuals/link.svg", "Pair"),
                                false,
                                theme,
                                cx,
                                move |page, cx| {
                                    let lan = page.lan.clone();
                                    let ip = ip_pair.clone();
                                    crate::ui::run_async(
                                        cx,
                                        async move { lan::start_pair(&lan, &ip, Some(port)).await },
                                        |page, result, cx| {
                                            match result {
                                                Ok(_) => page.error = None,
                                                Err(err) => page.error = Some(err.into()),
                                            }
                                            page.reload();
                                            cx.notify();
                                        },
                                    );
                                },
                            )
                            .debug_selector(|| "peer-pair".into()),
                        )
                    })
                    .child(
                        action_button(
                            SharedString::from(format!("files-{ip}")),
                            icon_label("icons/up.svg", "Send files"),
                            true,
                            theme,
                            cx,
                            move |page, cx| page.send_files(ip_files.clone(), port, false, cx),
                        )
                        .debug_selector(|| "send-files".into()),
                    ),
            )
            .into_any_element()
    }

    pub(super) fn pairing_row(
        &self,
        prompt: &PairPrompt,
        theme: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = prompt.id.clone();
        let id_cancel = id.clone();
        let awaiting = prompt.stage == "awaiting-you";
        let role = if prompt.role == "incoming" {
            "Incoming request"
        } else {
            "You requested"
        };
        let stage_text = if awaiting {
            if prompt.role == "incoming" {
                "This device wants to pair with you."
            } else {
                "The other device accepted. Confirm pairing on this device."
            }
        } else if prompt.role == "incoming" {
            "Waiting for the other device to confirm…"
        } else {
            "Waiting for the other device to accept…"
        };

        div()
            .debug_selector(|| "pair-request".into())
            .flex()
            .flex_col()
            .gap(px(8.))
            .py(px(12.))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex()
                            .flex_1()
                            .min_w(px(0.))
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div()
                                    .min_w_0()
                                    .text_size(px(12.))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .truncate()
                                    .child(prompt.name.clone()),
                            )
                            .child(muted(
                                format!("{}:{}", prompt.ip, prompt.port),
                                12.,
                                theme,
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(theme.muted_foreground)
                                    .child(role),
                            )
                            .child(
                                div()
                                    .text_size(px(14.))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(theme.accent_text)
                                    .child(format_code(&prompt.code)),
                            ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(muted(stage_text.to_string(), 12., theme))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .when(awaiting, |el| {
                                el.child(crate::ui::start_button(
                                    SharedString::from(format!("pair-accept-{id}")),
                                    icon_label("icons/check.svg", "Accept"),
                                    theme,
                                    cx,
                                    {
                                        let id = id.clone();
                                        move |page, cx| {
                                            let lan = page.lan.clone();
                                            let id = id.clone();
                                            crate::ui::run_async(
                                                cx,
                                                async move { lan::decide_pair(&lan, &id, true).await },
                                                |page, result, cx| {
                                                    match result {
                                                        Ok(_) => page.error = None,
                                                        Err(err) => page.error = Some(err.into()),
                                                    }
                                                    page.reload();
                                                    cx.notify();
                                                },
                                            );
                                        }
                                    },
                                ))
                                .child(crate::ui::stop_button(
                                    SharedString::from(format!("pair-decline-{id}")),
                                    icon_label("icons/close.svg", "Decline"),
                                    theme,
                                    cx,
                                    {
                                        let id = id.clone();
                                        move |page, cx| {
                                            let lan = page.lan.clone();
                                            let id = id.clone();
                                            crate::ui::run_async(
                                                cx,
                                                async move { lan::decide_pair(&lan, &id, false).await },
                                                |page, result, cx| {
                                                    match result {
                                                        Ok(_) => page.error = None,
                                                        Err(err) => page.error = Some(err.into()),
                                                    }
                                                    page.reload();
                                                    cx.notify();
                                                },
                                            );
                                        }
                                    },
                                ))
                            })
                            .when(!awaiting, |el| {
                                el.child(crate::ui::stop_button(
                                    SharedString::from(format!("pair-cancel-{id_cancel}")),
                                    icon_label("icons/stop-circle.svg", "Cancel"),
                                    theme,
                                    cx,
                                    move |page, cx| {
                                        lan::cancel_pair(&page.lan, &id_cancel);
                                        page.reload();
                                        cx.notify();
                                    },
                                ))
                            }),
                    ),
            )
            .into_any_element()
    }

    pub(super) fn offer_row(
        &self,
        offer: &PendingOffer,
        theme: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = offer.id.clone();
        let prefs_now = prefs::snapshot();
        let destination = self
            .offer_destinations
            .get(&offer.id)
            .cloned()
            .unwrap_or(prefs_now.download_dir.clone());
        let policy = self
            .offer_policies
            .get(&offer.id)
            .copied()
            .unwrap_or(prefs_now.conflict_policy);
        let preview: Vec<_> = offer.files.iter().take(6).cloned().collect();
        let extra = offer.files.len().saturating_sub(preview.len());
        let id_decline = id.clone();
        let id_accept = id.clone();
        let id_pick = id.clone();

        div()
            .debug_selector(|| "offer-row".into())
            .flex()
            .flex_col()
            .gap(px(8.))
            .py(px(12.))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex()
                            .flex_1()
                            .min_w(px(0.))
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                div()
                                    .min_w_0()
                                    .text_size(px(12.))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .truncate()
                                    .child(offer.from_name.clone()),
                            )
                            .child(muted(offer.ip.clone(), 12., theme)),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(12.))
                            .text_color(theme.muted_foreground)
                            .child(format!(
                                "{} {}, {}",
                                offer.file_count,
                                if offer.file_count == 1 {
                                    "file"
                                } else {
                                    "files"
                                },
                                format_bytes(offer.total_bytes)
                            )),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .pl(px(16.))
                    .py(px(2.))
                    .children(preview.into_iter().map(|file| {
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.))
                            .text_size(px(12.))
                            .child(div().flex_1().min_w_0().truncate().child(format!(
                                "{}{}",
                                file.name,
                                if file.dir { "/" } else { "" }
                            )))
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .whitespace_nowrap()
                                    .text_size(px(12.))
                                    .text_color(theme.muted_foreground)
                                    .child(if file.dir {
                                        "folder".to_string()
                                    } else {
                                        format_bytes(file.size)
                                    }),
                            )
                    }))
                    .when(extra > 0, |el| {
                        el.child(muted(format!("+{extra} more items"), 12., theme))
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(140.))
                            .truncate()
                            .text_size(px(12.))
                            .text_color(theme.muted_foreground)
                            .child(destination.clone()),
                    )
                    .child(action_button(
                        SharedString::from(format!("offer-pick-{id_pick}")),
                        icon_label("icons/folder-open.svg", "Change"),
                        false,
                        theme,
                        cx,
                        move |page, cx| {
                            let current = page
                                .offer_destinations
                                .get(&id_pick)
                                .cloned()
                                .unwrap_or_else(|| prefs::snapshot().download_dir);
                            let offer_id = id_pick.clone();
                            crate::ui::run_async(
                                cx,
                                async move { platform::pick_folder_async(Some(current)).await },
                                move |page, picked, cx| {
                                    if let Some(picked) = picked {
                                        page.offer_destinations.insert(offer_id.clone(), picked);
                                    }
                                    cx.notify();
                                },
                            );
                        },
                    ))
                    .child(
                        crate::ui::segment_strip(theme)
                            .id(SharedString::from(format!("offer-policy-group-{id}")))
                            .debug_selector(|| "offer-policy-group".into())
                            .role(gpui::Role::RadioGroup)
                            .aria_label("Duplicate file handling")
                            .child(self.policy_option(
                                &id,
                                "Keep both",
                                "Rename incoming files if a file with the same name already exists",
                                ConflictPolicy::KeepBoth,
                                policy,
                                theme,
                                cx,
                            ))
                            .child(self.policy_option(
                                &id,
                                "Replace",
                                "Overwrite existing files with the same name",
                                ConflictPolicy::Replace,
                                policy,
                                theme,
                                cx,
                            ))
                            .child(self.policy_option(
                                &id,
                                "Skip",
                                "Skip incoming files that already exist in the destination folder",
                                ConflictPolicy::Skip,
                                policy,
                                theme,
                                cx,
                            )),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        crate::ui::stop_button(
                            SharedString::from(format!("offer-decline-{id_decline}")),
                            icon_label("icons/close.svg", "Decline"),
                            theme,
                            cx,
                            move |page, cx| {
                                match lan::decline_offer(&page.lan, &id_decline) {
                                    Ok(_) => page.error = None,
                                    Err(err) => page.error = Some(err.into()),
                                }
                                page.reload();
                                cx.notify();
                            },
                        )
                        .debug_selector(|| "offer-decline".into()),
                    )
                    .child(
                        crate::ui::start_button(
                            SharedString::from(format!("offer-accept-{id_accept}")),
                            icon_label("icons/check.svg", "Accept and save"),
                            theme,
                            cx,
                            move |page, cx| {
                                let lan = page.lan.clone();
                                let id = id_accept.clone();
                                let destination = page
                                    .offer_destinations
                                    .get(&id)
                                    .cloned()
                                    .unwrap_or_else(|| prefs::snapshot().download_dir);
                                let policy = page
                                    .offer_policies
                                    .get(&id)
                                    .copied()
                                    .unwrap_or_else(|| prefs::snapshot().conflict_policy);
                                crate::ui::run_async(
                                    cx,
                                    async move {
                                        lan::accept_offer(
                                            &lan,
                                            &id,
                                            Some(destination),
                                            Some(policy),
                                        )
                                        .await
                                    },
                                    |page, result, cx| {
                                        match result {
                                            Ok(_) => page.error = None,
                                            Err(err) => page.error = Some(err.into()),
                                        }
                                        page.reload();
                                        cx.notify();
                                    },
                                );
                            },
                        )
                        .debug_selector(|| "offer-accept".into()),
                    ),
            )
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn policy_option(
        &self,
        offer_id: &str,
        label: &'static str,
        tooltip: &'static str,
        value: ConflictPolicy,
        selected: ConflictPolicy,
        theme: &Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let offer_id = offer_id.to_string();
        crate::ui::choice_button(
            SharedString::from(format!("offer-policy-{offer_id}-{label}")),
            label,
            value == selected,
            theme,
            cx,
            move |page, cx| {
                page.offer_policies.insert(offer_id.clone(), value);
                cx.notify();
            },
        )
        .tooltip(move |window, cx| gpui_component::tooltip::Tooltip::new(tooltip).build(window, cx))
    }

    pub(super) fn transfer_row(
        &self,
        transfer: &TransferItem,
        theme: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let fraction = if transfer.total_bytes > 0 {
            (transfer.transferred_bytes as f32 / transfer.total_bytes as f32).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let id = transfer.id.clone();
        let id_open = id.clone();
        let destination = transfer.destination.clone();
        let finished = transfer_finished(transfer);
        let (direction, dir_icon) = match transfer.direction.as_str() {
            "send" => ("To", "icons/up.svg"),
            "receive" => ("From", "icons/down.svg"),
            other => (other, "icons/transfer.svg"),
        };
        let color = if transfer.error.is_some() || transfer.status == "failed" {
            theme.destructive
        } else if transfer.status == "completed" {
            theme.success
        } else if finished {
            theme.muted_foreground
        } else {
            theme.accent_text
        };

        let percent = (fraction * 100.).round() as u32;
        let peer_kind = self
            .peers
            .iter()
            .find(|peer| peer.ip == transfer.peer_ip)
            .map(|peer| kind_label(&peer.kind))
            .unwrap_or("LAN");
        let title = if transfer.current_file.is_empty() {
            format!("{direction} {}", transfer.peer_name)
        } else {
            transfer.current_file.clone()
        };
        let progress_label = format!("{title} progress");
        let detail = format!("{direction} {} · {peer_kind}", transfer.peer_name);
        let remaining = transfer
            .total_bytes
            .saturating_sub(transfer.transferred_bytes);
        let eta = if !finished && transfer.speed_bps > 0 && remaining > 0 {
            let secs = remaining / transfer.speed_bps;
            if secs >= 60 {
                format!("{}m {}s left", secs / 60, secs % 60)
            } else {
                format!("{secs}s left")
            }
        } else {
            String::new()
        };

        div()
            .flex()
            .flex_col()
            .gap(px(if finished { 8. } else { 0. }))
            .when(finished, |el| el.py(px(10.)))
            .when(!finished, |el| el.pt(px(20.)).pb(px(18.)))
            .min_w(px(0.))
            .min_h(px(if finished { 56. } else { 0. }))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex()
                            .flex_1()
                            .min_w(px(150.))
                            .items_center()
                            .gap(px(if finished { 10. } else { 14. }))
                            .when(transfer.current_file.is_empty(), |el| {
                                el.child(crate::ui::icon_badge(
                                    dir_icon,
                                    if finished { 36. } else { 50. },
                                    theme,
                                ))
                            })
                            .when(!transfer.current_file.is_empty(), |el| {
                                el.child(crate::ui::file_art(
                                    &transfer.current_file,
                                    "icons/file.svg",
                                    if finished { 36. } else { 50. },
                                    theme,
                                ))
                            })
                            .child(
                                div()
                                    .flex()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .flex_col()
                                    .gap(px(2.))
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(if finished { 14. } else { 15.5 }))
                                            .font_weight(gpui::FontWeight::MEDIUM)
                                            .text_color(theme.foreground)
                                            .child(title),
                                    )
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(13.))
                                            .text_color(theme.muted_foreground)
                                            .child(detail),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_shrink_0()
                            .items_center()
                            .gap(px(10.))
                            .when(!finished, |el| {
                                el.child(
                                    div()
                                        .text_size(px(15.))
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(theme.accent_text)
                                        .child(format!("{percent}%")),
                                )
                            })
                            .when(!finished, |el| {
                                el.child(
                                    crate::ui::ghost_icon_button(
                                        SharedString::from(format!("transfer-cancel-{id}")),
                                        "icons/close.svg",
                                        "Cancel transfer",
                                        theme,
                                        cx,
                                        move |page, cx| {
                                            lan::cancel_transfer(&page.lan, &id);
                                            page.reload();
                                            cx.notify();
                                        },
                                    )
                                    .debug_selector(|| "cancel-transfer".into()),
                                )
                            })
                            .when(finished, |el| {
                                el.child(status_text(
                                    if transfer.status == "completed" {
                                        "Completed"
                                    } else if transfer.status == "failed" {
                                        "Failed"
                                    } else {
                                        "Stopped"
                                    },
                                    color,
                                ))
                            })
                            .when(
                                finished
                                    && transfer.status == "completed"
                                    && !destination.is_empty(),
                                |el| {
                                    el.child(
                                        action_button(
                                            SharedString::from(format!("transfer-open-{id_open}")),
                                            icon_label("icons/folder-open.svg", "Open folder"),
                                            false,
                                            theme,
                                            cx,
                                            move |page, cx| {
                                                match platform::open_path(&destination) {
                                                    Ok(()) => page.error = None,
                                                    Err(message) => {
                                                        page.error = Some(message.into())
                                                    }
                                                }
                                                cx.notify();
                                            },
                                        )
                                        .h(px(32.)),
                                    )
                                },
                            ),
                    ),
            )
            .when(!finished, |el| {
                el.child(
                    div()
                        .id(SharedString::from(format!("transfer-bar-{}", transfer.id)))
                        .role(gpui::Role::ProgressIndicator)
                        .aria_label(progress_label)
                        .aria_min_numeric_value(0.)
                        .aria_max_numeric_value(1.)
                        .aria_numeric_value(fraction as f64)
                        .mt(px(13.))
                        .h(px(6.))
                        .rounded(px(crate::ui::PROGRESS_RADIUS))
                        .overflow_hidden()
                        .bg(theme.progress_track)
                        .child(
                            div()
                                .h_full()
                                .rounded(px(crate::ui::PROGRESS_RADIUS))
                                .bg(gpui::linear_gradient(
                                    90.,
                                    gpui::linear_color_stop(
                                        gpui::Hsla::from(gpui::rgb(0x3097ff)),
                                        0.,
                                    ),
                                    gpui::linear_color_stop(theme.chart_5, 1.),
                                ))
                                .with_spring(
                                    SharedString::from(format!(
                                        "transfer-progress-{}",
                                        transfer.id
                                    )),
                                    SpringAnimation::new(crate::ui::SMOOTH_SPRING).to(fraction),
                                    |el, value| {
                                        el.w(gpui::Length::Definite(
                                            gpui::DefiniteLength::Fraction(value.clamp(0.0, 1.0)),
                                        ))
                                    },
                                ),
                        ),
                )
                .child(
                    div()
                        .mt(px(8.))
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(8.))
                        .text_size(px(13.))
                        .text_color(theme.muted_foreground)
                        .child(format!(
                            "{} of {}",
                            format_bytes(transfer.transferred_bytes),
                            format_bytes(transfer.total_bytes)
                        ))
                        .child(div().flex_1())
                        .child(format_speed(transfer.speed_bps))
                        .when(!eta.is_empty(), |el| {
                            el.child(
                                div()
                                    .size(px(2.5))
                                    .rounded_full()
                                    .bg(theme.muted_foreground.opacity(0.8)),
                            )
                            .child(eta)
                        }),
                )
            })
            .when_some(transfer.error.clone(), |el, err| {
                el.child(crate::ui::error_line(err.into(), theme))
            })
            .into_any_element()
    }
}
