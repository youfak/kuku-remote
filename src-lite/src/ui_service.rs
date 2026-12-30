//! Startup Services, OS Permissions, Smart OTA Updates & Diagnostics view for `kuku-remote-lite`.

use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, OnceLock};

use cpui::{IconName, Ui};
use kuku_remote_backend::ops;

use crate::state::{LiteAppState, LiteMsg};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum PermRequestKind {
    None = 0,
    Screen = 1,
    Accessibility = 2,
    All = 3,
}

static PENDING_PERM_FEEDBACK: AtomicU8 = AtomicU8::new(0);

pub(crate) fn mark_pending_perm_feedback(kind: PermRequestKind) {
    PENDING_PERM_FEEDBACK.store(kind as u8, Ordering::Release);
}

pub(crate) fn take_pending_perm_feedback() -> PermRequestKind {
    match PENDING_PERM_FEEDBACK.swap(0, Ordering::AcqRel) {
        1 => PermRequestKind::Screen,
        2 => PermRequestKind::Accessibility,
        3 => PermRequestKind::All,
        _ => PermRequestKind::None,
    }
}

fn cached_update_platform_slot() -> &'static str {
    static CACHED_UPDATE_SLOT: OnceLock<String> = OnceLock::new();
    CACHED_UPDATE_SLOT
        .get_or_init(|| ops::current_update_platform_slot().to_owned())
        .as_str()
}

pub fn render_service_tab(state: &mut LiteAppState, ui: &mut Ui<'_>) {
    let lang = state.lang;
    let backend = Arc::clone(&state.backend);
    let theme = ui.theme();

    ui.column().w_fill().gap(14).children(|ui| {
        // Card 1: Window Close Behavior & Startup Preferences
        ui.card().w_fill().children(|ui| {
            ui.column().w_fill().gap(10).children(|ui| {
                ui.row().w_fill().gap(8).items_center().children(|ui| {
                    ui.icon(IconName::Settings)
                        .size(18)
                        .text_color(theme.accent);
                    ui.heading(lang.pick("窗口、启动与后台驻留配置", "Window, Startup & Tray"));
                });

                ui.row()
                    .w_fill()
                    .p(10)
                    .gap(10)
                    .bg_muted()
                    .rounded_md()
                    .items_center()
                    .children(|ui| {
                        if ui
                            .switch(
                                &mut state.lite_hide_to_tray,
                                lang.pick(
                                    "关闭主窗口时最小化到托盘（关闭此项则点右上角关闭按钮直接退出）",
                                    "Minimize to tray on window close (off = exit on close)",
                                ),
                            )
                            .changed()
                        {
                            let hide_to_tray = state.lite_hide_to_tray;
                            state.close_to_tray_toggle = hide_to_tray;
                            backend.agent_backend.set_host_preferences(
                                None,
                                Some(hide_to_tray),
                                None,
                            );
                            ops::sync_ui_preferences_patch(
                                kuku_remote_backend::UiPreferencesPatch {
                                    lite_hide_to_tray: Some(hide_to_tray),
                                    ..Default::default()
                                },
                                &backend,
                            );
                            let b = Arc::clone(&backend);
                            state.spawn_backend(async move {
                                LiteMsg::HostStatus(Ok(ops::get_agent_host_status_inner(&b)))
                            });
                        }
                    });

                let mut changed = false;
                ui.row().w_fill().gap(16).flex_wrap().children(|ui| {
                    if ui
                        .switch(
                            &mut state.launch_at_login_toggle,
                            lang.pick("开机自动启动", "Launch at login"),
                        )
                        .changed()
                    {
                        changed = true;
                    }
                    if ui
                        .switch(
                            &mut state.silent_autostart_toggle,
                            lang.pick("自启时静默隐藏窗口", "Silent autostart"),
                        )
                        .changed()
                    {
                        changed = true;
                    }
                    if ui
                        .switch(
                            &mut state.remember_hosting_toggle,
                            lang.pick("重启后自动恢复被控服务", "Auto-restore hosting on restart"),
                        )
                        .changed()
                    {
                        changed = true;
                    }
                });
                if changed {
                    let b = Arc::clone(&backend);
                    let rem = Some(state.remember_hosting_toggle);
                    let lal = Some(state.launch_at_login_toggle);
                    let ctt = Some(state.close_to_tray_toggle);
                    let sa = Some(state.silent_autostart_toggle);
                    state.spawn_backend(async move {
                        LiteMsg::HostStatus(
                            ops::set_agent_host_preferences(rem, lal, ctt, sa, None, None, &b)
                                .await,
                        )
                    });
                }
            });
        });

        // Card 2: System Pre-Login Service & OS Permissions
        ui.card().w_fill().children(|ui| {
            ui.column().w_fill().gap(10).children(|ui| {
                ui.row().w_fill().gap(8).items_center().children(|ui| {
                    ui.icon(IconName::Shield)
                        .size(18)
                        .text_color(theme.accent);
                    ui.heading(lang.pick("系统服务与权限自检", "System Service & Permissions"));
                });

                if let Some(ref perm) = state.permissions {
                    ui.row().w_fill().gap(8).flex_wrap().items_center().children(|ui| {
                        ui.badge(format!(
                            "{}: {}",
                            lang.pick("录屏权限", "Screen"),
                            if perm.screen_capture_granted { "OK" } else { "NO" }
                        ));
                        ui.badge(format!(
                            "{}: {}",
                            lang.pick("输入控制", "Input"),
                            if perm.input_control_granted { "OK" } else { "NO" }
                        ));
                        ui.badge(format!(
                            "{}: {}",
                            lang.pick("管理员提权", "Admin"),
                            if perm.is_elevated {
                                lang.pick("已提权", "Elevated")
                            } else if perm.service_bridge_ready {
                                lang.pick("服务托管", "Service")
                            } else {
                                lang.pick("未提权", "No")
                            }
                        ));
                        if let Some(ref stype) = perm.session_type {
                            ui.badge(format!("Session: {stype}"));
                        }
                        if let Some(ref cap) = perm.capture_backend {
                            ui.badge(format!("Capture: {cap}"));
                        }
                        if let Some(ref inp) = perm.input_backend {
                            ui.badge(format!("Input: {inp}"));
                        }
                        if perm.wayland_restore_token_saved == Some(true) {
                            ui.badge(lang.pick("RestoreToken: 已保存", "RestoreToken: Saved"))
                                .success();
                        }
                    });
                    if perm.platform == "linux"
                        && let Some(ref hint) = perm.permission_hint
                    {
                        ui.text(hint.clone()).text_sm().muted();
                    }
                    ui.row().gap(8).flex_wrap().children(|ui| {
                        if !perm.screen_capture_granted
                            && ui
                                .button(lang.pick("请求录屏权限", "Grant Screen"))
                                .outline()
                                .small()
                                .clicked()
                        {
                            let b = Arc::clone(&backend);
                            state.spawn_backend(async move {
                                let res =
                                    ops::request_desktop_permission("screen".to_owned(), &b).await;
                                mark_pending_perm_feedback(PermRequestKind::Screen);
                                LiteMsg::DesktopPermissions(res)
                            });
                        }
                        if !perm.input_control_granted
                            && ui
                                .button(lang.pick("请求辅助输入权限", "Grant Input"))
                                .outline()
                                .small()
                                .clicked()
                        {
                            let b = Arc::clone(&backend);
                            state.spawn_backend(async move {
                                let res = ops::request_desktop_permission(
                                    "accessibility".to_owned(),
                                    &b,
                                )
                                .await;
                                mark_pending_perm_feedback(PermRequestKind::Accessibility);
                                LiteMsg::DesktopPermissions(res)
                            });
                        }
                        if !perm.is_elevated
                            && !perm.service_bridge_ready
                            && cfg!(target_os = "windows")
                            && ui
                                .button(lang.pick("以管理员权限重启", "Restart as Admin"))
                                .outline()
                                .small()
                                .clicked()
                        {
                            let b = Arc::clone(&backend);
                            state.spawn_backend(async move {
                                LiteMsg::DesktopPermissions(
                                    ops::request_desktop_permission("admin".to_owned(), &b).await,
                                )
                            });
                        }
                        if perm.platform == "linux"
                            && (perm.session_type.as_deref() == Some("wayland")
                                || perm.wayland_restore_token_saved == Some(true))
                        {
                            if ui
                                .button(lang.pick("重置 Wayland 屏幕授权", "Reset Wayland Auth"))
                                .outline()
                                .small()
                                .clicked()
                            {
                                let b = Arc::clone(&backend);
                                state.spawn_backend(async move {
                                    LiteMsg::DesktopPermissions(
                                        ops::reset_linux_wayland_portal_token(&b).await,
                                    )
                                });
                            }
                            if ui
                                .button(lang.pick("重新弹窗授权 Wayland Portal", "Re-authorize Wayland Portal"))
                                .outline()
                                .small()
                                .clicked()
                            {
                                let b = Arc::clone(&backend);
                                state.spawn_backend(async move {
                                    let res =
                                        ops::request_desktop_permission("all".to_owned(), &b).await;
                                    mark_pending_perm_feedback(PermRequestKind::All);
                                    LiteMsg::DesktopPermissions(res)
                                });
                            }
                        }
                    });
                }

                if let Some(ref ws) = state.windows_prelogin
                    && ws.supported
                {
                    ui.separator();
                    ui.row().w_fill().gap(8).items_center().flex_wrap().children(|ui| {
                        ui.column().w_fill().min_w(0).children(|ui| {
                            ui.text(format!(
                                "{}: {}  ·  {}: {}",
                                lang.pick("Windows 登录前服务", "Win Pre-login Service"),
                                if ws.service_installed {
                                    if ws.service_running {
                                        "Installed & Running"
                                    } else {
                                        "Installed (Stopped)"
                                    }
                                } else {
                                    "Not Installed"
                                },
                                lang.pick("SAS Ctrl+Alt+Del", "SAS Enabled"),
                                if ws.sas_enabled { "Yes" } else { "No" }
                            ))
                            .text_sm()
                            .truncate();
                        });
                        if !ws.service_installed {
                            if ui
                                .button(lang.pick("安装系统服务", "Install Service"))
                                .primary()
                                .small()
                                .clicked()
                            {
                                let b = Arc::clone(&backend);
                                state.spawn_backend(async move {
                                    LiteMsg::WindowsPrelogin(
                                        ops::install_windows_prelogin_service(&b).await,
                                    )
                                });
                            }
                        } else if ui
                            .button(lang.pick("卸载系统服务", "Uninstall Service"))
                            .danger()
                            .small()
                            .clicked()
                        {
                            state.spawn_backend(async move {
                                LiteMsg::WindowsPrelogin(
                                    ops::uninstall_windows_prelogin_service().await,
                                )
                            });
                        }
                    });
                }

                if let Some(ref ms) = state.macos_prelogin
                    && ms.supported
                {
                    ui.separator();
                    ui.row().w_fill().gap(8).items_center().flex_wrap().children(|ui| {
                        ui.column().w_fill().min_w(0).children(|ui| {
                            ui.text(format!(
                                "{}: {}",
                                lang.pick("macOS 登录界面守护进程", "macOS LoginWindow Daemon"),
                                if ms.service_installed {
                                    "Installed"
                                } else {
                                    "Not Installed"
                                }
                            ))
                            .text_sm()
                            .truncate();
                        });
                        if !ms.service_installed {
                            if ui
                                .button(lang.pick("安装守护服务", "Install Daemon"))
                                .primary()
                                .small()
                                .clicked()
                            {
                                let b = Arc::clone(&backend);
                                state.spawn_backend(async move {
                                    LiteMsg::MacosPrelogin(
                                        ops::install_macos_prelogin_service(&b).await,
                                    )
                                });
                            }
                        } else if ui
                            .button(lang.pick("卸载守护服务", "Uninstall Daemon"))
                            .danger()
                            .small()
                            .clicked()
                        {
                            state.spawn_backend(async move {
                                LiteMsg::MacosPrelogin(
                                    ops::uninstall_macos_prelogin_service().await,
                                )
                            });
                        }
                    });
                }

                if let Some(ref ls) = state.linux_prelogin.clone()
                    && ls.supported
                {
                    ui.separator();
                    ui.column().w_fill().gap(8).children(|ui| {
                        ui.row().w_fill().gap(8).items_center().flex_wrap().children(|ui| {
                            ui.column().w_fill().min_w(0).children(|ui| {
                                ui.text(format!(
                                    "{}: {}  ·  DRM CRTC: {}  ·  uinput: {}  ·  Helper: {}",
                                    lang.pick("Linux DRM/KMS 登录前服务", "Linux Pre-Login DRM Service"),
                                    if ls.service_installed {
                                        if ls.service_running {
                                            "Running"
                                        } else {
                                            "Installed (Stopped)"
                                        }
                                    } else {
                                        "Not Installed"
                                    },
                                    ls.active_crtc_count,
                                    if ls.uinput_ready { "OK" } else { "No" },
                                    if ls.helper_connected { "Connected" } else { "Idle" },
                                ))
                                .text_sm()
                                .truncate();
                            });
                            if !ls.service_installed {
                                if ui
                                    .button(lang.pick("安装 Linux 登录前服务", "Install Linux Service"))
                                    .primary()
                                    .small()
                                    .disabled(ls.is_appimage)
                                    .clicked()
                                {
                                    let b = Arc::clone(&backend);
                                    state.spawn_backend(async move {
                                        LiteMsg::LinuxPrelogin(
                                            ops::install_linux_prelogin_service(&b).await,
                                        )
                                    });
                                }
                            } else if ui
                                .button(lang.pick("卸载 Linux 系统服务", "Uninstall Service"))
                                .danger()
                                .small()
                                .clicked()
                            {
                                state.spawn_backend(async move {
                                    LiteMsg::LinuxPrelogin(
                                        ops::uninstall_linux_prelogin_service().await,
                                    )
                                });
                            }
                        });
                        if ls.is_appimage {
                            ui.text(lang.pick(
                                "当前以 AppImage 临时路径运行，不支持安装开机系统服务；请改用 .deb 或系统包管理器安装后再启用。",
                                "Running from an ephemeral AppImage path; install via .deb or your system package manager before enabling the pre-login systemd service.",
                            ))
                            .text_sm()
                            .text_color(theme.warning);
                        }
                        if let Some(ref dm) = ls.active_display_manager {
                            ui.text(format!("Display Manager: {dm}")).text_sm().muted();
                        }
                        if !ls.nvidia_modeset_ok {
                            ui.text(lang.pick(
                                "NVIDIA DRM KMS 未开启（nvidia_drm.modeset=1），请添加内核参数后重启以启用 DRM 采集。",
                                "NVIDIA DRM KMS is disabled (nvidia_drm.modeset=1); enable it in kernel params for DRM capture.",
                            ))
                            .text_sm()
                            .text_color(theme.warning);
                        }
                        let mut prefer_drm = ls.prefer_drm_capture;
                        if ui
                            .switch(
                                &mut prefer_drm,
                                lang.pick(
                                    "已登录桌面优先使用 Root DRM/KMS 硬件采集（跳过 Wayland 弹窗）",
                                    "Prefer Root DRM/KMS when logged in (skip Wayland prompt)",
                                ),
                            )
                            .changed()
                        {
                            if ls.service_installed {
                                let b = Arc::clone(&backend);
                                state.spawn_backend(async move {
                                    LiteMsg::LinuxPrelogin(
                                        ops::set_linux_prefer_drm_capture(prefer_drm, &b).await,
                                    )
                                });
                            } else {
                                state.toast(
                                    lang.pick(
                                        "请先安装上方的 Linux 登录前 DRM/KMS 系统服务，方可启用该策略。",
                                        "Install the Linux Pre-Login DRM/KMS system service above before enabling this preference.",
                                    ),
                                    true,
                                );
                            }
                        }
                        if !ls.service_installed {
                            ui.text(lang.pick(
                                "需先安装 Linux 登录前系统服务，方可开启 Root DRM/KMS 优先采集。",
                                "Install the Linux Pre-Login service above to enable Prefer Root DRM/KMS.",
                            ))
                            .text_sm()
                            .muted();
                        }
                        if let Some(ref detail) = ls.detail {
                            ui.text(detail.clone()).text_sm().muted();
                        }
                    });
                }
            });
        });

        // Card 3: Smart OTA Check & In-Place Upgrade
        ui.card().w_fill().children(|ui| {
            ui.column().w_fill().gap(10).children(|ui| {
                ui.row().w_fill().gap(8).items_center().children(|ui| {
                    ui.icon(IconName::Download)
                        .size(18)
                        .text_color(theme.accent);
                    ui.heading(lang.pick("版本信息与在线更新", "Version & Smart Updates"));
                    ui.spacer();
                    ui.badge(format!("v{}", kuku_proto::app_display_version())).primary();
                });
                ui.text(format!(
                    "{}: {}  ·  {}: {}",
                    lang.pick("更新槽位", "Update Slot"),
                    cached_update_platform_slot(),
                    lang.pick("数据目录", "Data Dir"),
                    state.backend.data_dir.display()
                ))
                .text_sm()
                .muted()
                .mono()
                .truncate();

                #[cfg(feature = "cloud")]
                let is_skipped_update = state.update_check.as_ref().is_some_and(|chk| {
                    chk.has_update
                        && crate::state::is_update_version_skipped(
                            &chk.latest_version,
                            state.skipped_update_version.as_deref(),
                        )
                });
                #[cfg(feature = "cloud")]
                ui.row().gap(8).flex_wrap().children(|ui| {
                    if ui
                        .button(lang.pick("检查更新", "Check Updates"))
                        .icon(IconName::Refresh)
                        .outline()
                        .small()
                        .clicked()
                    {
                        let b = Arc::clone(&backend);
                        state.spawn_backend(async move {
                            LiteMsg::UpdateCheck(ops::check_app_update(&b).await)
                        });
                    }
                    let update_action = state
                        .update_check
                        .as_ref()
                        .filter(|chk| chk.has_update)
                        .map(|chk| (chk.latest_version.clone(), chk.download_url.clone()));
                    if let Some((latest_ver, raw_url)) = update_action {
                        if ui
                            .button(lang.pick("前往下载新版", "Download new version"))
                            .icon(IconName::Download)
                            .primary()
                            .small()
                            .clicked()
                        {
                            if is_skipped_update {
                                crate::state::clear_skipped_update_version(&state.backend.data_dir);
                                state.skipped_update_version = None;
                            }
                            let trimmed_url = raw_url.trim();
                            let target_url = if trimmed_url.is_empty() {
                                "https://github.com/kukuvm/kuku-remote/releases/latest".to_owned()
                            } else {
                                trimmed_url.to_owned()
                            };
                            match ops::open_external_url(state.ui_port.as_ref(), target_url) {
                                Ok(()) => state.toast(
                                    lang.pick(
                                        "已在浏览器打开新版 Lite 下载页面，请下载后退出程序再覆盖安装",
                                        "Opened the new Lite download in your browser — quit KuKu Lite before installing",
                                    ),
                                    false,
                                ),
                                Err(err) => state.toast(err, true),
                            }
                        }
                        if is_skipped_update {
                            if ui
                                .button(lang.pick("恢复提醒", "Restore Reminder"))
                                .outline()
                                .small()
                                .clicked()
                            {
                                crate::state::clear_skipped_update_version(&state.backend.data_dir);
                                state.skipped_update_version = None;
                            }
                        } else if ui
                            .button(lang.pick("该版本不再提醒", "Skip This Version"))
                            .outline()
                            .small()
                            .clicked()
                        {
                            let saved = crate::state::save_skipped_update_version(
                                &state.backend.data_dir,
                                &latest_ver,
                            );
                            state.skipped_update_version = saved;
                            state.toast(
                                if lang == crate::state::Lang::ZhCn {
                                    format!(
                                        "已忽略 v{latest_ver} 的更新提醒，发布更高版本后将自动恢复提醒"
                                    )
                                } else {
                                    format!(
                                        "Skipped reminder for v{latest_ver}. You'll be notified again on a newer release."
                                    )
                                },
                                false,
                            );
                        }
                    }
                });

                #[cfg(not(feature = "cloud"))]
                let _ = &backend;

                #[cfg(feature = "cloud")]
                if let Some(ref chk) = state.update_check {
                    ui.text(if chk.has_update && is_skipped_update {
                        if lang == crate::state::Lang::ZhCn {
                            format!(
                                "已设置不再提醒 v{}，仍可点击上方按钮手动下载更新",
                                chk.latest_version
                            )
                        } else {
                            format!(
                                "Reminders for v{} are muted. You can still download it manually above.",
                                chk.latest_version
                            )
                        }
                    } else if chk.has_update {
                        format!(
                            "{}: v{} — {}",
                            lang.pick("发现新版本", "Update available"),
                            chk.latest_version,
                            lang.pick(
                                "请点击上方按钮前往浏览器下载新版 Lite",
                                "Click above to download the new Lite release in your browser",
                            )
                        )
                    } else {
                        format!(
                            "{}: v{}",
                            lang.pick("已是最新版本", "Up to date"),
                            chk.current_version
                        )
                    })
                    .text_sm();
                }

                if let Some(ref prog) = state.update_progress {
                    ui.progress(Some(f64::from(prog.percent) / 100.0));
                    ui.text(format!(
                        "{} ({}%) — {}",
                        prog.stage, prog.percent, prog.detail
                    ))
                    .text_sm()
                    .muted();
                }
            });
        });

        // Card 4: Diagnostics Logs
        ui.card().w_fill().children(|ui| {
            ui.column().w_fill().gap(10).children(|ui| {
                ui.row().w_fill().gap(8).items_center().flex_wrap().children(|ui| {
                    ui.icon(IconName::FileText)
                        .size(18)
                        .text_color(theme.accent);
                    ui.heading(lang.pick("运行日志与诊断", "Diagnostics & Logs"));
                    ui.spacer();
                    if ui
                        .switch(&mut state.diag_warn_only, lang.pick("仅警告/错误", "Warn/Err only"))
                        .changed()
                    {
                        state.diag_snapshot = Some(ops::get_diagnostic_log_snapshot(
                            Some(120),
                            Some(state.diag_warn_only),
                        ));
                    }
                    if ui
                        .button(lang.pick("刷新", "Refresh"))
                        .outline()
                        .small()
                        .clicked()
                    {
                        state.diag_snapshot = Some(ops::get_diagnostic_log_snapshot(
                            Some(120),
                            Some(state.diag_warn_only),
                        ));
                    }
                    if ui
                        .button(lang.pick("复制诊断日志", "Copy Logs"))
                        .outline()
                        .small()
                        .clicked()
                    {
                        let snap = state.diag_snapshot.clone().unwrap_or_else(|| {
                            ops::get_diagnostic_log_snapshot(Some(200), Some(state.diag_warn_only))
                        });
                        ui.copy_text(&snap.log_text);
                        state.toast(lang.pick("诊断日志已复制", "Diagnostics copied"), false);
                    }
                    if ui
                        .button(lang.pick("导出日志 (.zip)", "Export (.zip)"))
                        .outline()
                        .small()
                        .clicked()
                    {
                        match ops::export_diagnostic_logs_zip(&state.backend, None) {
                            Ok(exported) => state.toast(
                                format!(
                                    "{}: {}",
                                    lang.pick("日志包已导出", "Logs exported"),
                                    exported.zip_path
                                ),
                                false,
                            ),
                            Err(err) => state.toast(err, true),
                        }
                    }
                    if ui
                        .button(lang.pick("清空", "Clear"))
                        .danger()
                        .small()
                        .clicked()
                    {
                        ops::clear_diagnostic_logs();
                        state.diag_snapshot = Some(ops::get_diagnostic_log_snapshot(
                            Some(120),
                            Some(state.diag_warn_only),
                        ));
                    }
                });
                if let Some(ref snap) = state.diag_snapshot {
                    ui.text(format!(
                        "{}: {} ({}: {}, {}: {})",
                        lang.pick("日志文件", "Log file"),
                        snap.log_file_path,
                        lang.pick("行数", "Lines"),
                        snap.total_lines,
                        lang.pick("告警", "Warn/Err"),
                        snap.warn_error_count
                    ))
                    .text_sm()
                    .muted()
                    .truncate();
                    let mut preview = snap
                        .log_text
                        .lines()
                        .rev()
                        .take(36)
                        .collect::<Vec<_>>()
                        .into_iter()
                        .rev()
                        .collect::<Vec<_>>()
                        .join("\n");
                    if preview.trim().is_empty() {
                        ui.text(lang.pick(
                            "暂无符合筛选条件的运行日志。",
                            "No diagnostic log lines match the current filter yet.",
                        ))
                        .text_sm()
                        .muted();
                    } else {
                        ui.textarea(&mut preview)
                            .multiline(14)
                            .read_only()
                            .mono()
                            .w_fill();
                    }
                } else {
                    ui.text(lang.pick(
                        "正在加载运行日志...",
                        "Loading diagnostic logs...",
                    ))
                    .text_sm()
                    .muted();
                }
            });
        });
    });
}
