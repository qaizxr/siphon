use super::*;

impl SettingsPage {
    pub(super) fn general_section(
        &self,
        theme: &Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .gap(px(18.))
            .child(crate::ui::page_header("General", None, None, theme))
            .child(Self::group(
                "Application",
                None,
                vec![
                    self.update_row(theme, cx),
                    Self::setting_row(
                        "Device name",
                        None,
                        crate::ui::text_input(Input::new(&self.device_name), theme).w(px(230.)),
                        theme,
                    ),
                    self.toggle_setting_row(
                        "Start with Windows",
                        None,
                        self.draft.start_with_windows,
                        theme,
                        cx,
                        |prefs, value| prefs.start_with_windows = value,
                    ),
                ],
                theme,
            ))
            .child(Self::group(
                "Automation",
                None,
                vec![
                    self.toggle_setting_row(
                        "Watch clipboard for links",
                        None,
                        self.draft.clipboard_watcher,
                        theme,
                        cx,
                        |prefs, value| prefs.clipboard_watcher = value,
                    ),
                    self.toggle_setting_row(
                        "Notify when download completes",
                        None,
                        self.draft.notify_on_complete,
                        theme,
                        cx,
                        |prefs, value| prefs.notify_on_complete = value,
                    ),
                ],
                theme,
            ))
    }

    pub(super) fn downloads_section(
        &self,
        theme: &Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let download_dir = self.draft.download_dir.clone();
        div()
            .flex()
            .flex_col()
            .gap(px(18.))
            .child(crate::ui::page_header("Downloads", None, None, theme))
            .child(Self::group(
                "Storage",
                None,
                vec![
                    Self::setting_row(
                        "Download folder",
                        Some(download_dir),
                        action_button(
                            "pick-download-dir",
                            crate::ui::icon_label("icons/folder-open.svg", "Change"),
                            false,
                            theme,
                            cx,
                            |page, cx| {
                                let current = page.draft.download_dir.clone();
                                crate::ui::run_async(
                                    cx,
                                    async move { platform::pick_folder_async(Some(current)).await },
                                    |page, folder, cx| {
                                        if let Some(folder) = folder {
                                            page.draft.download_dir = folder;
                                        }
                                        page.saved_message = None;
                                        cx.notify();
                                    },
                                );
                            },
                        ),
                        theme,
                    ),
                    Self::setting_row(
                        "Duplicate files",
                        None,
                        crate::ui::segmented_group(
                            theme,
                            div()
                                .flex()
                                .items_center()
                                .gap(px(2.))
                                .child(self.option_button(
                                    "policy-keep-both",
                                    "Keep both",
                                    self.draft.conflict_policy == ConflictPolicy::KeepBoth,
                                    theme,
                                    cx,
                                    |page, _, _| {
                                        page.draft.conflict_policy = ConflictPolicy::KeepBoth
                                    },
                                ))
                                .child(self.option_button(
                                    "policy-replace",
                                    "Replace",
                                    self.draft.conflict_policy == ConflictPolicy::Replace,
                                    theme,
                                    cx,
                                    |page, _, _| {
                                        page.draft.conflict_policy = ConflictPolicy::Replace
                                    },
                                ))
                                .child(self.option_button(
                                    "policy-skip",
                                    "Skip",
                                    self.draft.conflict_policy == ConflictPolicy::Skip,
                                    theme,
                                    cx,
                                    |page, _, _| page.draft.conflict_policy = ConflictPolicy::Skip,
                                )),
                        ),
                        theme,
                    ),
                    self.toggle_setting_row(
                        "Extract ZIP files automatically",
                        None,
                        self.draft.extract_zip,
                        theme,
                        cx,
                        |prefs, value| prefs.extract_zip = value,
                    ),
                ],
                theme,
            ))
            .child(Self::group(
                "Queue & bandwidth",
                None,
                vec![
                    Self::setting_row(
                        "Network merging",
                        Some(self.merge_summary()),
                        window_action_button(
                            "settings-open-networks",
                            "Manage",
                            false,
                            theme,
                            cx,
                            |_page, window, cx| {
                                window
                                    .dispatch_action(Box::new(crate::shell::NavigateNetworks), cx);
                            },
                        ),
                        theme,
                    ),
                    Self::setting_row(
                        "Max simultaneous downloads",
                        Some("0 = unlimited".into()),
                        crate::ui::text_input(Input::new(&self.max_concurrent), theme).w(px(88.)),
                        theme,
                    ),
                    Self::setting_row(
                        "Download speed limit",
                        Some("0 = unlimited".into()),
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                crate::ui::text_input(Input::new(&self.speed_limit), theme)
                                    .w(px(88.)),
                            )
                            .child(crate::ui::segmented_group(
                                theme,
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(2.))
                                    .child(self.option_button(
                                        "speed-unit-kb",
                                        "KB/s",
                                        self.speed_unit == SpeedUnit::Kb,
                                        theme,
                                        cx,
                                        |page, window, cx| {
                                            page.set_speed_unit(SpeedUnit::Kb, window, cx)
                                        },
                                    ))
                                    .child(self.option_button(
                                        "speed-unit-mb",
                                        "MB/s",
                                        self.speed_unit == SpeedUnit::Mb,
                                        theme,
                                        cx,
                                        |page, window, cx| {
                                            page.set_speed_unit(SpeedUnit::Mb, window, cx)
                                        },
                                    ))
                                    .child(self.option_button(
                                        "speed-unit-gb",
                                        "GB/s",
                                        self.speed_unit == SpeedUnit::Gb,
                                        theme,
                                        cx,
                                        |page, window, cx| {
                                            page.set_speed_unit(SpeedUnit::Gb, window, cx)
                                        },
                                    )),
                            )),
                        theme,
                    ),
                ],
                theme,
            ))
    }

    pub(super) fn torrents_section(
        &self,
        theme: &Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .gap(px(18.))
            .child(crate::ui::page_header("Torrents", None, None, theme))
            .child(Self::group(
                "Seeding & limits",
                None,
                vec![
                    Self::setting_row(
                        "Upload speed limit",
                        Some("0 = unlimited".into()),
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                crate::ui::text_input(Input::new(&self.upload_limit), theme)
                                    .w(px(88.)),
                            )
                            .child(crate::ui::segmented_group(
                                theme,
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(2.))
                                    .child(self.option_button(
                                        "upload-unit-kb",
                                        "KB/s",
                                        self.upload_unit == SpeedUnit::Kb,
                                        theme,
                                        cx,
                                        |page, window, cx| {
                                            page.set_upload_unit(SpeedUnit::Kb, window, cx)
                                        },
                                    ))
                                    .child(self.option_button(
                                        "upload-unit-mb",
                                        "MB/s",
                                        self.upload_unit == SpeedUnit::Mb,
                                        theme,
                                        cx,
                                        |page, window, cx| {
                                            page.set_upload_unit(SpeedUnit::Mb, window, cx)
                                        },
                                    ))
                                    .child(self.option_button(
                                        "upload-unit-gb",
                                        "GB/s",
                                        self.upload_unit == SpeedUnit::Gb,
                                        theme,
                                        cx,
                                        |page, window, cx| {
                                            page.set_upload_unit(SpeedUnit::Gb, window, cx)
                                        },
                                    )),
                            )),
                        theme,
                    ),
                    self.toggle_setting_row(
                        "Don't seed torrents",
                        None,
                        self.draft.dont_seed_torrents,
                        theme,
                        cx,
                        |prefs, value| prefs.dont_seed_torrents = value,
                    ),
                    self.toggle_setting_row(
                        "Remove torrent after completion",
                        Some("Keeps downloaded files on disk."),
                        self.draft.remove_completed_torrents,
                        theme,
                        cx,
                        |prefs, value| prefs.remove_completed_torrents = value,
                    ),
                ],
                theme,
            ))
    }

    pub(super) fn transfers_section(
        &self,
        theme: &Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let trusted = self.saved.trusted.clone();
        let peer_rows: Vec<gpui::AnyElement> = if trusted.is_empty() {
            vec![
                div()
                    .px(px(14.))
                    .py(px(14.))
                    .text_size(px(12.))
                    .text_color(theme.muted_foreground)
                    .child("No paired devices yet.")
                    .into_any_element(),
            ]
        } else {
            trusted
                .iter()
                .map(|peer| {
                    let ip = peer.ip.clone();
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(12.))
                        .min_h(px(48.))
                        .px(px(14.))
                        .py(px(10.))
                        .child(
                            div()
                                .flex()
                                .flex_1()
                                .min_w_0()
                                .flex_col()
                                .gap(px(2.))
                                .child(
                                    div()
                                        .relative()
                                        .top(crate::ui::text_offset())
                                        .truncate()
                                        .text_size(px(13.))
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .child(peer.name.clone()),
                                )
                                .child(muted(
                                    format!(
                                        "{}:{} · paired {}",
                                        peer.ip,
                                        peer.port,
                                        format_when(peer.paired_at)
                                    ),
                                    12.,
                                    theme,
                                )),
                        )
                        .child(crate::ui::ghost_danger_button(
                            SharedString::from(format!("forget-{}", peer.ip)),
                            crate::ui::icon_label("icons/delete.svg", "Forget"),
                            theme,
                            cx,
                            move |page, cx| {
                                match prefs::remove_trusted(&ip) {
                                    Ok(updated) => {
                                        page.saved = updated;
                                        page.error = None;
                                    }
                                    Err(message) => page.error = Some(message.into()),
                                }
                                cx.notify();
                            },
                        ))
                        .into_any_element()
                })
                .collect()
        };

        div()
            .flex()
            .flex_col()
            .gap(px(18.))
            .child(crate::ui::page_header("Transfers", None, None, theme))
            .child(Self::group(
                "Incoming transfers",
                None,
                vec![self.toggle_setting_row(
                    "Auto-accept files from paired devices",
                    None,
                    self.draft.auto_accept,
                    theme,
                    cx,
                    |prefs, value| prefs.auto_accept = value,
                )],
                theme,
            ))
            .child(Self::group(
                format!("Paired devices ({})", trusted.len()),
                None,
                peer_rows,
                theme,
            ))
    }

    pub(super) fn advanced_section(
        &self,
        theme: &Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let ffmpeg_ready = self
            .deps
            .as_ref()
            .is_some_and(|deps| deps.ffmpeg.available && deps.ffprobe.available);
        let node_ready = self.deps.as_ref().is_some_and(|deps| deps.node.available);
        let ffmpeg_missing = self
            .deps
            .as_ref()
            .is_some_and(|deps| !deps.ffmpeg.available || !deps.ffprobe.available);
        let node_missing = self.deps.as_ref().is_some_and(|deps| !deps.node.available);
        let ytdlp_update = self
            .ytdlp
            .as_ref()
            .map(|status| status.update_available)
            .unwrap_or(false);
        let ytdlp_installed = self
            .ytdlp
            .as_ref()
            .map(|status| status.installed_version.is_some())
            .unwrap_or(false);
        let ytdlp_label = if self.ytdlp_busy {
            "Working…"
        } else if ytdlp_update {
            if ytdlp_installed { "Update" } else { "Install" }
        } else {
            "Check"
        };
        let version = env!("CARGO_PKG_VERSION");

        let mut tool_rows = vec![Self::setting_row(
            "yt-dlp",
            Some(self.ytdlp_summary()),
            action_button(
                "ytdlp-action",
                ytdlp_label,
                ytdlp_update,
                theme,
                cx,
                |page, cx| {
                    if page
                        .ytdlp
                        .as_ref()
                        .map(|status| status.update_available)
                        .unwrap_or(false)
                    {
                        page.update_ytdlp(cx);
                    } else {
                        page.check_ytdlp(cx);
                    }
                },
            )
            .min_w(px(84.)),
            theme,
        )];
        if ffmpeg_missing {
            tool_rows.push(Self::setting_row(
                "FFmpeg",
                Some(self.ffmpeg_summary()),
                action_button(
                    "ffmpeg-install",
                    if self.installing == Some("ffmpeg") {
                        "Installing…"
                    } else {
                        "Install"
                    },
                    false,
                    theme,
                    cx,
                    |page, cx| page.install_media_tool("ffmpeg", cx),
                ),
                theme,
            ));
        } else if ffmpeg_ready {
            tool_rows.push(Self::setting_row(
                "FFmpeg",
                Some(self.ffmpeg_summary()),
                crate::ui::status_text("Ready", theme.success),
                theme,
            ));
        } else {
            tool_rows.push(Self::setting_row(
                "FFmpeg",
                Some(self.ffmpeg_summary()),
                div(),
                theme,
            ));
        }
        if node_missing {
            tool_rows.push(Self::setting_row(
                "Node.js",
                Some(self.node_summary()),
                action_button(
                    "node-install",
                    if self.installing == Some("node") {
                        "Installing…"
                    } else {
                        "Install"
                    },
                    false,
                    theme,
                    cx,
                    |page, cx| page.install_media_tool("node", cx),
                ),
                theme,
            ));
        } else if node_ready {
            tool_rows.push(Self::setting_row(
                "Node.js",
                Some(self.node_summary()),
                crate::ui::status_text("Ready", theme.success),
                theme,
            ));
        } else {
            tool_rows.push(Self::setting_row(
                "Node.js",
                Some(self.node_summary()),
                div(),
                theme,
            ));
        }

        div()
            .flex()
            .flex_col()
            .gap(px(18.))
            .child(crate::ui::page_header("Advanced", None, None, theme))
            .child(Self::group(
                "LAN listener",
                None,
                vec![Self::setting_row(
                    "Transfer port",
                    Some("1024–65535".into()),
                    crate::ui::text_input(Input::new(&self.port), theme).w(px(110.)),
                    theme,
                )],
                theme,
            ))
            .child(Self::group(
                "Media tools",
                Some(
                    action_button(
                        "recheck-media",
                        crate::ui::icon_label(
                            "icons/refresh.svg",
                            if self.deps_busy {
                                "Checking…"
                            } else {
                                "Recheck"
                            },
                        ),
                        false,
                        theme,
                        cx,
                        |page, cx| page.refresh_dependencies(cx),
                    )
                    .h(px(24.))
                    .px(px(8.))
                    .text_size(px(12.))
                    .into_any_element(),
                ),
                tool_rows,
                theme,
            ))
            .when_some(self.tool_error.clone(), |el, error| {
                el.child(error_line(error, theme))
            })
            .when_some(self.tool_message.clone(), |el, message| {
                el.child(muted(message.to_string(), 12., theme))
            })
            .child(Self::group(
                "Diagnostics & about",
                None,
                vec![
                    Self::setting_row(
                        "Diagnostics report",
                        None,
                        action_button(
                            "export-diagnostics",
                            "Export",
                            false,
                            theme,
                            cx,
                            |page, cx| page.export_diagnostics(cx),
                        ),
                        theme,
                    ),
                    Self::setting_row(
                        "App version",
                        None,
                        div()
                            .text_size(px(12.))
                            .text_color(theme.muted_foreground)
                            .child(crate::ui::label(format!("Siphon {version}"))),
                        theme,
                    ),
                ],
                theme,
            ))
    }
}
