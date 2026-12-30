use super::*;

fn preview_label(value: &str, max_chars: usize) -> String {
    if value.chars().count() > max_chars {
        let prefix: String = value.chars().take(max_chars).collect();
        format!("{prefix}…")
    } else {
        value.to_string()
    }
}

// Only the options scroll, keeping both the close button and primary action visible.
fn options_scroll(id: &'static str) -> gpui::Stateful<gpui::Div> {
    div().id(id).flex().flex_col().min_h_0().overflow_y_scroll()
}

impl DownloadsPage {
    pub(super) fn media_modal(
        &self,
        pending: PendingMedia,
        theme: &Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        crate::ui::modal_card(theme)
            .id("media-options-card")
            .debug_selector(|| "media-options-card".into())
            .shadow_lg()
            .on_click(|_, _, cx| cx.stop_propagation())
            .w(px(620.))
            .max_w(gpui::DefiniteLength::Fraction(0.92))
            .max_h(gpui::DefiniteLength::Fraction(0.94))
            .gap(px(16.))
            .child(crate::ui::modal_header(
                "close-media-modal",
                "Media download",
                Some(preview_label(&pending.url, 64)),
                theme,
                cx,
                |page, window, cx| page.close_add_dialog(window, cx),
            ))
            .child(
                options_scroll("media-options-scroll")
                    .child(self.media_options(&pending, theme, cx)),
            )
            .when_some(self.error.clone(), |el, error| {
                el.child(error_line(error, theme))
            })
            .child(
                crate::ui::modal_footer(theme)
                    .child(window_action_button(
                        "cancel-media",
                        "Cancel",
                        false,
                        theme,
                        cx,
                        |page, window, cx| page.close_add_dialog(window, cx),
                    ))
                    .child(
                        window_action_button(
                            "add-media",
                            crate::ui::icon_label("icons/download.svg", "Download media"),
                            true,
                            theme,
                            cx,
                            |page, window, cx| page.add_pending_media(window, cx),
                        )
                        .debug_selector(|| "add-media".into()),
                    ),
            )
    }

    fn media_options(
        &self,
        pending: &PendingMedia,
        theme: &Palette,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        div().flex().flex_col().flex_shrink_0().gap(px(16.)).child(
            div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(muted("Format".to_string(), 12., theme))
                .child(
                    div().flex().child(
                        segment_strip(theme)
                            .debug_selector(|| "media-format-group".into())
                            .max_w_full()
                            .children(MEDIA_FORMATS.into_iter().map(|(value, label)| {
                                choice_button(
                                    format!("media-format-{value}"),
                                    label,
                                    pending.format == value,
                                    theme,
                                    cx,
                                    move |page, cx| {
                                        if let Some(pending) = page.dialog.media_mut() {
                                            pending.format = value;
                                            if !media_qualities(value)
                                                .iter()
                                                .any(|(quality, _)| *quality == pending.quality)
                                            {
                                                pending.quality = "best";
                                            }
                                        }
                                        cx.notify();
                                    },
                                )
                                .debug_selector(move || format!("media-format-{value}"))
                            })),
                    ),
                )
                .child(muted("Quality".to_string(), 12., theme))
                .child(
                    div().flex().child(
                        segment_strip(theme)
                            .debug_selector(|| "media-quality-group".into())
                            .max_w_full()
                            .children(media_qualities(pending.format).iter().map(
                                |(value, label)| {
                                    let value = *value;
                                    choice_button(
                                        format!("media-quality-{value}"),
                                        label,
                                        pending.quality == value,
                                        theme,
                                        cx,
                                        move |page, cx| {
                                            if let Some(pending) = page.dialog.media_mut() {
                                                pending.quality = value;
                                            }
                                            cx.notify();
                                        },
                                    )
                                    .debug_selector(move || format!("media-quality-{value}"))
                                },
                            )),
                    ),
                )
                .child(muted("Subtitles".to_string(), 12., theme))
                .child(
                    div().flex().child(
                        segment_strip(theme)
                            .debug_selector(|| "media-subtitles-group".into())
                            .max_w_full()
                            .children(MEDIA_SUBTITLES.into_iter().map(|(value, label)| {
                                choice_button(
                                    format!("media-subtitles-{value}"),
                                    label,
                                    pending.subtitles == value,
                                    theme,
                                    cx,
                                    move |page, cx| {
                                        if let Some(pending) = page.dialog.media_mut() {
                                            pending.subtitles = value;
                                        }
                                        cx.notify();
                                    },
                                )
                                .debug_selector(move || format!("media-subtitles-{value}"))
                            })),
                    ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .min_h(px(28.))
                        .child(
                            div()
                                .relative()
                                .top(crate::ui::text_offset())
                                .text_size(px(12.))
                                .child("Download full playlist"),
                        )
                        .child(toggle(
                            "media-playlist".into(),
                            pending.playlist,
                            theme,
                            cx,
                            |page, cx| {
                                if let Some(pending) = page.dialog.media_mut() {
                                    pending.playlist = !pending.playlist;
                                }
                                cx.notify();
                            },
                        )),
                )
                .when(pending.playlist, |el| {
                    el.child(crate::ui::text_input(Input::new(&self.media_items), theme).w_full())
                })
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .min_h(px(28.))
                        .child(
                            div()
                                .relative()
                                .top(crate::ui::text_offset())
                                .text_size(px(12.))
                                .child("Embed metadata"),
                        )
                        .child(toggle(
                            "media-metadata".into(),
                            pending.metadata,
                            theme,
                            cx,
                            |page, cx| {
                                if let Some(pending) = page.dialog.media_mut() {
                                    pending.metadata = !pending.metadata;
                                }
                                cx.notify();
                            },
                        )),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .min_h(px(28.))
                        .child(
                            div()
                                .relative()
                                .top(crate::ui::text_offset())
                                .text_size(px(12.))
                                .child("Save thumbnail"),
                        )
                        .child(toggle(
                            "media-thumbnail".into(),
                            pending.thumbnail,
                            theme,
                            cx,
                            |page, cx| {
                                if let Some(pending) = page.dialog.media_mut() {
                                    pending.thumbnail = !pending.thumbnail;
                                }
                                cx.notify();
                            },
                        )),
                ),
        )
    }

    pub(super) fn torrent_modal(
        &self,
        pending: PendingTorrent,
        theme: &Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        crate::ui::modal_card(theme)
            .id("torrent-options-card")
            .debug_selector(|| "torrent-options-card".into())
            .shadow_lg()
            .on_click(|_, _, cx| cx.stop_propagation())
            .w(px(640.))
            .max_w(gpui::DefiniteLength::Fraction(0.92))
            .max_h(gpui::DefiniteLength::Fraction(0.94))
            .gap(px(16.))
            .child(crate::ui::modal_header(
                "close-torrent-modal",
                "Add torrent",
                Some(preview_label(&pending.source, 64)),
                theme,
                cx,
                |page, window, cx| page.close_add_dialog(window, cx),
            ))
            .child(
                options_scroll("torrent-options-scroll")
                    .child(self.torrent_options(&pending, theme, cx)),
            )
            .when_some(self.error.clone(), |el, error| {
                el.child(error_line(error, theme))
            })
            .child(
                crate::ui::modal_footer(theme)
                    .child(window_action_button(
                        "cancel-pending-torrent",
                        "Cancel",
                        false,
                        theme,
                        cx,
                        |page, window, cx| page.close_add_dialog(window, cx),
                    ))
                    .child(
                        window_action_button(
                            "add-pending-torrent",
                            crate::ui::icon_label(
                                "icons/magnet.svg",
                                if pending.adding {
                                    "Adding…"
                                } else {
                                    "Add torrent"
                                },
                            ),
                            true,
                            theme,
                            cx,
                            |page, window, cx| page.add_pending_torrent(window, cx),
                        )
                        .debug_selector(|| "add-pending-torrent".into())
                        .min_w(px(114.)),
                    ),
            )
    }

    fn torrent_options(
        &self,
        pending: &PendingTorrent,
        theme: &Palette,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .gap(px(16.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(24.))
                    .child(
                        div()
                            .flex()
                            .flex_1()
                            .min_w(px(0.))
                            .flex_col()
                            .gap(px(2.))
                            .child(div().text_size(px(12.)).child("Download folder"))
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(12.))
                                    .text_color(theme.muted_foreground)
                                    .child(pending.directory.clone()),
                            ),
                    )
                    .child(action_button(
                        "torrent-dir",
                        crate::ui::icon_label("icons/folder-open.svg", "Change"),
                        false,
                        theme,
                        cx,
                        |page, cx| {
                            let Some(active) = page.dialog.torrent() else {
                                return;
                            };
                            let current = active.directory.clone();
                            let id = active.id.clone();
                            run_async(
                                cx,
                                async move { platform::pick_folder_async(Some(current)).await },
                                move |page, picked, cx| {
                                    if let (Some(picked), Some(pending)) =
                                        (picked, page.dialog.current(&id))
                                    {
                                        pending.directory = picked;
                                    }
                                    cx.notify();
                                },
                            );
                        },
                    )),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .min_h(px(28.))
                    .child(
                        div()
                            .relative()
                            .top(crate::ui::text_offset())
                            .text_size(px(12.))
                            .child("Start paused"),
                    )
                    .child(toggle(
                        "torrent-paused".into(),
                        pending.paused,
                        theme,
                        cx,
                        |page, cx| {
                            if let Some(pending) = page.dialog.torrent_mut() {
                                pending.paused = !pending.paused;
                            }
                            cx.notify();
                        },
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(theme.muted_foreground)
                            .child("Extra trackers"),
                    )
                    .child(
                        crate::ui::text_input(Input::new(&self.torrent_trackers), theme).w_full(),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(theme.muted_foreground)
                            .child(match &pending.preview {
                                Some(preview) => format!(
                                    "{}, {} files, {}",
                                    preview.name,
                                    preview.files.len(),
                                    format_bytes(preview.total_bytes)
                                ),
                                None => "All files will be downloaded.".to_string(),
                            }),
                    )
                    .child(
                        action_button(
                            "inspect-torrent",
                            if pending.inspecting {
                                "Inspecting…"
                            } else if pending.preview.is_some() {
                                "Re-inspect"
                            } else {
                                "Inspect files"
                            },
                            false,
                            theme,
                            cx,
                            |page, cx| page.inspect_pending_torrent(cx),
                        )
                        .min_w(px(108.)),
                    ),
            )
            .when_some(pending.preview.clone(), |el, preview| {
                el.child(
                    div()
                        .id("torrent-preview-files")
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .max_h(px(260.))
                        .overflow_y_scroll()
                        .children(preview.files.iter().map(|file| {
                            let index = file.index;
                            let selected = pending.selected.contains(&index);
                            div()
                                .id(SharedString::from(format!("preview-file-{index}")))
                                .flex()
                                .items_center()
                                .gap(px(12.))
                                .min_h(px(28.))
                                .px(px(8.))
                                .py(px(3.))
                                .rounded(px(crate::ui::SEGMENT_RADIUS))
                                .tab_index(0)
                                .role(gpui::Role::CheckBox)
                                .aria_label(file.name.clone())
                                .aria_toggled(selected.into())
                                .focus_visible(|style| style.bg(theme.control_selected))
                                .flex_shrink_0()
                                .hover(|style| style.bg(theme.accent))
                                .on_click(cx.listener(move |page, _, _, cx| {
                                    page.toggle_torrent_preview_file(index, cx)
                                }))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .size(px(14.))
                                        .flex_shrink_0()
                                        .rounded(px(crate::ui::CHECKBOX_RADIUS))
                                        .bg(if selected { theme.primary } else { theme.muted })
                                        .when(selected, |el| {
                                            el.child(
                                                svg()
                                                    .path("icons/check.svg")
                                                    .size(px(11.))
                                                    .text_color(theme.primary_foreground),
                                            )
                                        }),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(px(0.))
                                        .truncate()
                                        .text_size(px(12.))
                                        .child(file.name.clone()),
                                )
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .whitespace_nowrap()
                                        .text_size(px(12.))
                                        .text_color(theme.muted_foreground)
                                        .child(format_bytes(file.size)),
                                )
                        })),
                )
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .min_h(px(28.))
                    .child(
                        div()
                            .relative()
                            .top(crate::ui::text_offset())
                            .text_size(px(12.))
                            .child("Sequential download"),
                    )
                    .child(toggle(
                        "torrent-sequential".into(),
                        pending.sequential,
                        theme,
                        cx,
                        |page, cx| {
                            if let Some(pending) = page.dialog.torrent_mut() {
                                pending.sequential = !pending.sequential;
                            }
                            cx.notify();
                        },
                    )),
            )
    }

    pub(super) fn edit_controls(
        &self,
        panel: gpui::Div,
        theme: &Palette,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        panel
            .when_some(self.files_target.clone(), |el, target| {
                el.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .py(px(16.))
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .items_center()
                                .justify_between()
                                .gap(px(8.))
                                .child(div().flex_1().min_w(px(160.)).child(section_heading(
                                    "Torrent files",
                                    Some(target.name.clone()),
                                    theme,
                                )))
                                .child(
                                    div()
                                        .flex()
                                        .flex_wrap()
                                        .items_center()
                                        .gap(px(6.))
                                        .child(action_button(
                                            "torrent-files-all",
                                            "Select all",
                                            false,
                                            theme,
                                            cx,
                                            |page, cx| {
                                                if let Some(target) = page.files_target.as_mut() {
                                                    target.selected = target
                                                        .files
                                                        .iter()
                                                        .map(|file| file.index)
                                                        .collect();
                                                }
                                                cx.notify();
                                            },
                                        ))
                                        .child(action_button(
                                            "torrent-files-none",
                                            "Select none",
                                            false,
                                            theme,
                                            cx,
                                            |page, cx| {
                                                if let Some(target) = page.files_target.as_mut() {
                                                    target.selected.clear();
                                                }
                                                cx.notify();
                                            },
                                        ))
                                        .child(action_button(
                                            "close-torrent-files",
                                            "Close",
                                            false,
                                            theme,
                                            cx,
                                            |page, cx| {
                                                page.files_target = None;
                                                cx.notify();
                                            },
                                        )),
                                ),
                        )
                        .child(
                            div()
                                .id("torrent-files-list")
                                .flex()
                                .flex_col()
                                .gap(px(2.))
                                .max_h(px(260.))
                                .overflow_y_scroll()
                                .children(target.files.iter().map(|file| {
                                    let index = file.index;
                                    let selected = target.selected.contains(&index);
                                    div()
                                        .id(SharedString::from(format!("torrent-file-{index}")))
                                        .flex()
                                        .items_center()
                                        .gap(px(12.))
                                        .min_h(px(28.))
                                        .px(px(8.))
                                        .py(px(4.))
                                        .rounded(px(crate::ui::SEGMENT_RADIUS))
                                        .tab_index(0)
                                        .role(gpui::Role::CheckBox)
                                        .aria_label(file.name.clone())
                                        .aria_toggled(selected.into())
                                        .focus_visible(|style| style.bg(theme.control_selected))
                                        .flex_shrink_0()
                                        .hover(|style| style.bg(theme.accent))
                                        .on_click(cx.listener(move |page, _, _, cx| {
                                            page.toggle_torrent_file(index, cx)
                                        }))
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .size(px(14.))
                                                .flex_shrink_0()
                                                .rounded(px(crate::ui::CHECKBOX_RADIUS))
                                                .bg(if selected {
                                                    theme.primary
                                                } else {
                                                    theme.muted
                                                })
                                                .when(selected, |el| {
                                                    el.child(
                                                        svg()
                                                            .path("icons/check.svg")
                                                            .size(px(11.))
                                                            .text_color(theme.primary_foreground),
                                                    )
                                                }),
                                        )
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w(px(0.))
                                                .truncate()
                                                .text_size(px(12.))
                                                .child(file.name.clone()),
                                        )
                                        .child(
                                            div()
                                                .flex_shrink_0()
                                                .whitespace_nowrap()
                                                .text_size(px(12.))
                                                .text_color(theme.muted_foreground)
                                                .child(if file.downloaded > 0 {
                                                    format!(
                                                        "{} / {}",
                                                        format_bytes(file.downloaded),
                                                        format_bytes(file.size)
                                                    )
                                                } else {
                                                    format_bytes(file.size)
                                                }),
                                        )
                                })),
                        )
                        .child(div().flex().justify_end().child(action_button(
                            "apply-torrent-files",
                            "Apply selection",
                            true,
                            theme,
                            cx,
                            |page, cx| page.apply_torrent_files(cx),
                        ))),
                )
            })
            .when_some(self.link_target.clone(), |el, target| {
                let current = match &target {
                    LinkTarget::Download(id) => self
                        .items
                        .iter()
                        .find(|item| &item.id == id)
                        .map(|item| item.url.clone())
                        .unwrap_or_default(),
                    LinkTarget::Torrent { id, .. } => self
                        .torrent_items
                        .iter()
                        .find(|item| item.id == *id)
                        .map(|item| item.name.clone())
                        .unwrap_or_default(),
                };
                el.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .py(px(16.))
                        .child(section_heading("Update link", None, theme))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(px(12.))
                                .text_color(theme.muted_foreground)
                                .child(current),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .child(crate::ui::text_input(
                                    Input::new(&self.link_input).flex_1().min_w_0(),
                                    theme,
                                ))
                                .child(window_action_button(
                                    "save-link",
                                    "Save",
                                    true,
                                    theme,
                                    cx,
                                    |page, window, cx| page.save_link(window, cx),
                                ))
                                .child(window_action_button(
                                    "cancel-link",
                                    "Cancel",
                                    false,
                                    theme,
                                    cx,
                                    |page, window, cx| {
                                        page.link_target = None;
                                        page.link_input.update(cx, |state, cx| {
                                            state.set_value("", window, cx)
                                        });
                                        cx.notify();
                                    },
                                )),
                        ),
                )
            })
            .when_some(self.verify_target.clone(), |el, (_, computed)| {
                let expected = self.verify_input.read(cx).value().trim().to_lowercase();
                let matches = !expected.is_empty() && expected == computed.to_lowercase();
                el.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .py(px(16.))
                        .child(section_heading("Verify hash", None, theme))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(px(12.))
                                .text_color(theme.muted_foreground)
                                .child(computed.clone()),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .child(crate::ui::text_input(
                                    Input::new(&self.verify_input).flex_1().min_w_0(),
                                    theme,
                                ))
                                .when(matches, |el| {
                                    el.child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(4.))
                                            .flex_shrink_0()
                                            .text_size(px(12.))
                                            .text_color(theme.success)
                                            .child(
                                                svg()
                                                    .path("icons/check.svg")
                                                    .size(px(12.))
                                                    .text_color(theme.success),
                                            )
                                            .child("Match"),
                                    )
                                })
                                .when(!expected.is_empty() && !matches, |el| {
                                    el.child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(4.))
                                            .flex_shrink_0()
                                            .text_size(px(12.))
                                            .text_color(theme.destructive)
                                            .child(
                                                svg()
                                                    .path("icons/close.svg")
                                                    .size(px(12.))
                                                    .text_color(theme.destructive),
                                            )
                                            .child("No match"),
                                    )
                                })
                                .child(window_action_button(
                                    "close-verify",
                                    "Close",
                                    false,
                                    theme,
                                    cx,
                                    |page, window, cx| {
                                        page.verify_target = None;
                                        page.verify_input.update(cx, |state, cx| {
                                            state.set_value("", window, cx)
                                        });
                                        cx.notify();
                                    },
                                )),
                        ),
                )
            })
    }
}
