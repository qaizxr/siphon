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
            .gap(px(28.))
            .child(Self::group(
                "Application",
                None,
                vec![
                    self.update_row(theme, cx),
                    Self::setting_row(
                        "Device name",
                        Some("Shown to nearby devices during transfers.".into()),
                        Self::input(&self.device_name, "Device name", 230., theme),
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
                    self.appearance_setting_row(theme, cx),
                ],
                theme,
            ))
            .child(Self::group(
                "Automation",
                None,
                vec![
                    self.toggle_setting_row(
                        "Watch clipboard for links",
                        Some("Suggest copied links in Downloads."),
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

    fn input(
        state: &Entity<InputState>,
        label: &'static str,
        width: f32,
        theme: &Palette,
    ) -> Input {
        crate::ui::text_input(Input::new(state).aria_label(label), theme).w(px(width))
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
            .gap(px(28.))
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
                                            page.autosave(cx);
                                        } else {
                                            cx.notify();
                                        }
                                    },
                                );
                            },
                        )
                        .map(Self::control_focus),
                        theme,
                    ),
                    Self::setting_row(
                        "Duplicate files",
                        None,
                        self.options(
                            "Duplicate files",
                            [
                                ("policy-keep-both", "Keep both", ConflictPolicy::KeepBoth),
                                ("policy-replace", "Replace", ConflictPolicy::Replace),
                                ("policy-skip", "Skip", ConflictPolicy::Skip),
                            ],
                            self.draft.conflict_policy,
                            theme,
                            cx,
                            |page, policy, _, _| page.draft.conflict_policy = policy,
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
                        )
                        .map(Self::control_focus),
                        theme,
                    ),
                    Self::setting_row(
                        "Max simultaneous downloads",
                        Some("0 = unlimited".into()),
                        Self::input(
                            &self.max_concurrent,
                            "Max simultaneous downloads",
                            88.,
                            theme,
                        ),
                        theme,
                    ),
                    Self::setting_row(
                        "Download speed limit",
                        Some("0 = unlimited".into()),
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(Self::input(
                                &self.speed_limit,
                                "Download speed limit",
                                88.,
                                theme,
                            ))
                            .child(self.options(
                                "Download speed unit",
                                [
                                    ("speed-unit-kb", "KB/s", SpeedUnit::Kb),
                                    ("speed-unit-mb", "MB/s", SpeedUnit::Mb),
                                    ("speed-unit-gb", "GB/s", SpeedUnit::Gb),
                                ],
                                self.speed_unit,
                                theme,
                                cx,
                                Self::set_speed_unit,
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
        Self::group(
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
                        .child(Self::input(
                            &self.upload_limit,
                            "Upload speed limit",
                            88.,
                            theme,
                        ))
                        .child(self.options(
                            "Upload speed unit",
                            [
                                ("upload-unit-kb", "KB/s", SpeedUnit::Kb),
                                ("upload-unit-mb", "MB/s", SpeedUnit::Mb),
                                ("upload-unit-gb", "GB/s", SpeedUnit::Gb),
                            ],
                            self.upload_unit,
                            theme,
                            cx,
                            Self::set_upload_unit,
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
        )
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
                    .py(px(14.))
                    .text_size(px(13.))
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
                        .gap(px(14.))
                        .flex_shrink_0()
                        .min_w(px(0.))
                        .min_h(px(68.))
                        .py(px(14.))
                        .child(
                            div()
                                .flex()
                                .flex_1()
                                .min_w(px(0.))
                                .flex_col()
                                .gap(px(3.))
                                .child(
                                    div()
                                        .relative()
                                        .top(crate::ui::text_offset())
                                        .truncate()
                                        .text_size(px(15.5))
                                        .line_height(px(21.))
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(theme.foreground)
                                        .child(peer.name.clone()),
                                )
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(13.))
                                        .line_height(px(18.))
                                        .text_color(theme.muted_foreground)
                                        .child(format!(
                                            "{}:{} · paired {}",
                                            peer.ip,
                                            peer.port,
                                            format_when(peer.paired_at)
                                        )),
                                ),
                        )
                        .child(
                            crate::ui::ghost_danger_button(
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
                            )
                            .map(Self::control_focus),
                        )
                        .into_any_element()
                })
                .collect()
        };

        div()
            .flex()
            .flex_col()
            .gap(px(28.))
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
            .map(Self::control_focus)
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
                )
                .map(Self::control_focus)
                .min_w(px(96.)),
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
                )
                .map(Self::control_focus)
                .min_w(px(96.)),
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
            .gap(px(28.))
            .child(Self::group(
                "LAN listener",
                None,
                vec![Self::setting_row(
                    "Transfer port",
                    Some("1024–65535".into()),
                    Self::input(&self.port, "Transfer port", 110., theme),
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
                    .map(Self::control_focus)
                    .min_w(px(108.))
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
                "Support",
                None,
                vec![Self::setting_row(
                    "Diagnostics report",
                    None,
                    action_button(
                        "export-diagnostics",
                        "Export",
                        false,
                        theme,
                        cx,
                        |page, cx| page.export_diagnostics(cx),
                    )
                    .map(Self::control_focus),
                    theme,
                )],
                theme,
            ))
    }

    fn license_row(name: &'static str, license: &'static str, theme: &Palette) -> gpui::AnyElement {
        div()
            .debug_selector(move || format!("settings-license-{name}"))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(14.))
            .min_w(px(0.))
            .py(px(12.))
            .child(
                div()
                    .min_w(px(0.))
                    .truncate()
                    .text_size(px(14.))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(theme.foreground)
                    .child(name),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .whitespace_nowrap()
                    .text_size(px(12.5))
                    .text_color(theme.muted_foreground)
                    .child(license),
            )
            .into_any_element()
    }

    pub(super) fn about_section(
        &self,
        theme: &Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let licenses = [
            ("GPUI & GPUI Component", "Apache-2.0"),
            ("Tokio", "MIT"),
            ("librqbit", "Apache-2.0"),
            ("reqwest", "MIT OR Apache-2.0"),
            ("rustls", "ISC"),
            ("aws-lc-rs", "ISC AND (Apache-2.0 OR ISC)"),
            ("Serde", "MIT OR Apache-2.0"),
            ("zip", "MIT"),
            ("qrcode", "MIT OR Apache-2.0"),
            ("IBM Plex Sans", "SIL OFL 1.1"),
            ("Fluent System Icons", "MIT"),
            ("yt-dlp, FFmpeg, Node.js", "Installed separately"),
        ];
        let license_rows = licenses
            .into_iter()
            .map(|(name, license)| Self::license_row(name, license, theme))
            .collect::<Vec<_>>();

        div()
            .flex()
            .flex_col()
            .gap(px(28.))
            .child(Self::group(
                "Siphon",
                None,
                vec![
                    Self::setting_row(
                        "Version",
                        Some("Semantic versioning, with signed automatic updates.".into()),
                        crate::ui::status_text(
                            format!("v{}", env!("CARGO_PKG_VERSION")),
                            theme.muted_foreground,
                        )
                        .debug_selector(|| "about-version".into()),
                        theme,
                    ),
                    Self::setting_row(
                        "License",
                        Some("Free and open source under the MIT License.".into()),
                        crate::ui::status_text("MIT", theme.muted_foreground)
                            .debug_selector(|| "about-license".into()),
                        theme,
                    ),
                    Self::setting_row(
                        "Source code",
                        Some("Browse the source, releases and issue tracker on GitHub.".into()),
                        action_button(
                            "open-source-code",
                            crate::ui::icon_label("icons/link.svg", "GitHub"),
                            false,
                            theme,
                            cx,
                            |_page, cx| cx.open_url("https://github.com/qaizxr/siphon"),
                        )
                        .map(Self::control_focus)
                        .debug_selector(|| "open-source-code".into()),
                        theme,
                    ),
                ],
                theme,
            ))
            .child(Self::group(
                "Open-source licenses",
                None,
                license_rows,
                theme,
            ))
            .child(
                div()
                    .debug_selector(|| "about-hammerscale".into())
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(2.))
                    .pt(px(4.))
                    .pb(px(10.))
                    .child(
                        div()
                            .text_size(px(13.))
                            .text_color(theme.muted_foreground)
                            .child("Built by Hammerscale"),
                    )
                    .child(
                        div()
                            .id("about-hammerscale-link")
                            .debug_selector(|| "about-hammerscale-link".into())
                            .role(gpui::Role::Link)
                            .aria_label("hammerscale.net")
                            .tab_index(0)
                            .cursor_pointer()
                            .rounded(px(6.))
                            .px(px(6.))
                            .text_size(px(13.))
                            .text_color(theme.accent_text)
                            .hover(|style| style.underline())
                            .focus_visible(|style| style.shadow(crate::ui::focus_ring(theme)))
                            .on_click(cx.listener(|_, _, _, cx| {
                                cx.open_url("https://hammerscale.net");
                            }))
                            .child("hammerscale.net"),
                    )
                    .child(
                        div()
                            .id("about-hammerscale-logo")
                            .debug_selector(|| "about-hammerscale-logo".into())
                            .role(gpui::Role::Link)
                            .aria_label("Hammerscale")
                            .tab_index(0)
                            .cursor_pointer()
                            .mt(px(10.))
                            .rounded(px(12.))
                            .px(px(12.))
                            .py(px(8.))
                            .hover(|style| style.bg(theme.surface_hover.opacity(0.5)))
                            .focus_visible(|style| style.shadow(crate::ui::focus_ring(theme)))
                            .on_click(cx.listener(|_, _, _, cx| {
                                cx.open_url("https://hammerscale.net");
                            }))
                            .text_color(theme.foreground)
                            .child(svg().path("visuals/hammerscale.svg").w(px(150.)).h(px(41.))),
                    ),
            )
    }
}
