//! USB Portable Mode, Hardware PIV Lock Screen Gate, Two-Plane Sync & Provisioning UI
//! for `kuku-remote-lite` (`docs/22` §3–§6).

use std::sync::Arc;
use std::time::Duration;

use cpui::{IconName, Ui};
#[cfg(feature = "cloud")]
use kuku_proto::SyncPolicy;
#[cfg(feature = "cloud")]
use kuku_remote_backend::piv_auth::PivProvisionRequest;
use kuku_remote_backend::piv_auth::{self, PivUnlockRequest};

use crate::state::{Lang, LiteAppState, LiteMsg};

fn trigger_piv_detect(state: &mut LiteAppState, now_ms: u64) {
    state.last_piv_poll_ms = now_ms;
    state.set_busy("piv_detect", true);
    state.spawn_backend(async move {
        LiteMsg::PivCard(piv_auth::detect_piv_card_async().await)
    });
}

fn trigger_piv_unlock(state: &mut LiteAppState, backend: &Arc<kuku_remote_backend::RemoteAppState>) {
    let pin = state.piv_pin_input.clone();
    kuku_remote::zeroize_string(&mut state.piv_pin_input);
    let force_retry = state.piv_force_retry;
    let pass = (!state.piv_sync_passphrase.trim().is_empty())
        .then(|| state.piv_sync_passphrase.clone());
    let b = Arc::clone(backend);
    state.set_busy("piv_unlock", true);
    state.spawn_backend(async move {
        let res = piv_auth::unlock_with_piv(
            &b,
            Arc::clone(&b) as Arc<dyn piv_auth::PivStateHost>,
            PivUnlockRequest {
                pin,
                force_retry,
                passphrase_opt: pass,
                cloud_url_override: None,
            },
        )
        .await;
        LiteMsg::PivUnlocked(res)
    });
}

#[cfg(feature = "cloud")]
fn format_last_sync_summary(lang: Lang, last_sync_at_ms: u64) -> String {
    if last_sync_at_ms == 0 {
        return lang.pick("尚未执行云同步", "Never synced").to_owned();
    }
    let elapsed_secs = kuku_remote::now_epoch_ms()
        .saturating_sub(last_sync_at_ms)
        / 1000;
    if elapsed_secs < 5 {
        lang.pick("刚刚已同步", "Just now").to_owned()
    } else if elapsed_secs < 60 {
        if lang == Lang::ZhCn {
            format!("{elapsed_secs} 秒前")
        } else {
            format!("{elapsed_secs}s ago")
        }
    } else if elapsed_secs < 3600 {
        let mins = elapsed_secs / 60;
        if lang == Lang::ZhCn {
            format!("{mins} 分钟前")
        } else {
            format!("{mins}m ago")
        }
    } else {
        let hours = elapsed_secs / 3600;
        if lang == Lang::ZhCn {
            format!("{hours} 小时前")
        } else {
            format!("{hours}h ago")
        }
    }
}

pub fn render_piv_lock_screen(state: &mut LiteAppState, ui: &mut Ui<'_>) {
    let lang = state.lang;
    let theme = ui.theme();
    let backend = Arc::clone(&state.backend);
    let piv_st = state.piv_status.clone();
    let card_opt = state.piv_card.clone();
    let busy_unlock = state.is_busy("piv_unlock");
    let busy_detect = state.is_busy("piv_detect");
    let busy = busy_unlock || busy_detect;

    let now_ms = kuku_remote::now_epoch_ms();
    let card_missing = card_opt.as_ref().is_none_or(|c| !c.present);
    if !busy_detect
        && (state.last_piv_poll_ms == 0
            || (card_missing && now_ms.saturating_sub(state.last_piv_poll_ms) >= 2_000))
    {
        trigger_piv_detect(state, now_ms);
    }
    if card_missing {
        ui.request_repaint_after(Duration::from_secs(2));
    }

    let low_retries_remaining = card_opt
        .as_ref()
        .and_then(|c| c.pin_retries_remaining)
        .filter(|&n| n <= 2);
    if low_retries_remaining.is_none() {
        state.piv_force_retry = false;
    }

    ui.column()
        .fill()
        .p(28)
        .items_center()
        .justify_center()
        .children(|ui| {
            ui.card().w(520).p(24).children(|ui| {
                ui.column().w_fill().gap(12).children(|ui| {
                    ui.row().w_fill().gap(10).items_center().children(|ui| {
                        ui.icon(IconName::ShieldCheck).size(24).text_color(theme.accent);
                        ui.heading(lang.pick(
                            "KuKu 远程绿色便携版 · 硬件安全密钥锁屏",
                            "KuKu Remote Portable · Hardware PIV Lock",
                        ));
                        ui.spacer();
                        if piv_st.read_only_ram {
                            ui.badge(lang.pick("只读内存态", "Read-Only RAM")).warning();
                        } else {
                            ui.badge(lang.pick("便携同目录", "USB Portable")).primary();
                        }
                    });

                    if let Some(ref reason) = piv_st.lock_reason {
                        ui.text(reason).text_sm().muted();
                    }

                    ui.row()
                        .w_fill()
                        .p(10)
                        .bg_muted()
                        .rounded_md()
                        .items_center()
                        .gap(10)
                        .children(|ui| {
                            if let Some(ref card) = card_opt {
                                if card.present {
                                    ui.column().w_fill().min_w(0).gap(3).children(|ui| {
                                        ui.text(format!(
                                            "{}: {}",
                                            lang.pick("已连接安全密钥", "Security Key"),
                                            card.reader_name.as_deref().unwrap_or("PC/SC")
                                        ))
                                        .font_semibold()
                                        .truncate();
                                        let slot_info = format!(
                                            "Key={} · Slot {}/{} · PIN 剩余={}",
                                            card.enrolled_key_id.as_deref().unwrap_or("-"),
                                            card.auth_slot,
                                            card.km_slot,
                                            card.pin_retries_remaining
                                                .map(|n| n.to_string())
                                                .unwrap_or_else(|| "?".into())
                                        );
                                        ui.text(slot_info).text_sm().muted().mono().truncate();
                                        if card.corporate_slot_conflict {
                                            ui.row().gap(6).items_center().children(|ui| {
                                                ui.badge(lang.pick(
                                                    "企业卡槽位占用 · 已自动回退 82/83",
                                                    "Corp 9A/9D Conflict · 82/83 Fallback",
                                                ))
                                                .warning();
                                            });
                                        }
                                    });
                                } else {
                                    ui.text(
                                        card.error.as_deref().unwrap_or(lang.pick(
                                            "未检测到硬件安全密钥，请插入 YubiKey / CanoKey / Nitrokey",
                                            "No security key detected. Please insert your PIV key.",
                                        )),
                                    )
                                    .text_sm()
                                    .muted();
                                }
                            } else {
                                ui.text(lang.pick(
                                    "正在自动检测硬件安全密钥...",
                                    "Scanning PC/SC readers...",
                                ))
                                .text_sm()
                                .muted();
                            }
                            ui.spacer();
                            if ui
                                .button(if busy_detect {
                                    lang.pick("检测中...", "Detecting...")
                                } else {
                                    lang.pick("检测读卡器", "Detect")
                                })
                                .outline()
                                .small()
                                .disabled(busy)
                                .clicked()
                            {
                                trigger_piv_detect(state, now_ms);
                            }
                        });

                    if let Some(retries) = low_retries_remaining {
                        ui.row()
                            .w_fill()
                            .p(10)
                            .bg_muted()
                            .rounded_md()
                            .gap(8)
                            .items_center()
                            .children(|ui| {
                                ui.icon(IconName::Warning)
                                    .size(16)
                                    .text_color(theme.danger);
                                ui.text(if lang == Lang::ZhCn {
                                    format!(
                                        "警告：当前硬件密钥 PIN 仅剩 {retries} 次尝试机会，连续输错将锁定芯片！确认无误后请勾选下方强制重试。"
                                    )
                                } else {
                                    format!(
                                        "Danger: Only {retries} PIN attempt(s) left before token lockout. Confirm Force Retry below to proceed."
                                    )
                                })
                                .text_sm()
                                .text_color(theme.danger);
                            });
                    }

                    ui.text(lang.pick(
                        "PIV PIN 码（仅在安全芯片内验证，绝不落盘，按 Enter 立即解锁）",
                        "PIV PIN (verified on hardware token only — press Enter to unlock)",
                    ))
                    .text_sm()
                    .font_medium();
                    let pin_submitted = ui
                        .text_input(&mut state.piv_pin_input)
                        .password()
                        .revealable()
                        .placeholder(lang.pick("输入 6–8 位安全密钥 PIN", "Enter 6–8 digit PIV PIN"))
                        .w_fill()
                        .submitted();

                    if low_retries_remaining.is_some() {
                        ui.switch(
                            &mut state.piv_force_retry,
                            lang.pick(
                                "强制重试（确认 PIN 正确，避免误锁卡保护拦截）",
                                "Force retry (confirm PIN to bypass low-retry guard)",
                            ),
                        );
                    }

                    let mut should_unlock =
                        pin_submitted && !busy && !state.piv_pin_input.trim().is_empty();

                    ui.row().w_fill().gap(8).items_center().children(|ui| {
                        if ui
                            .button(if busy_unlock {
                                lang.pick("正在鉴权与解封...", "Unlocking...")
                            } else {
                                lang.pick("安全密钥解锁并登录", "Unlock with PIV Key")
                            })
                            .primary()
                            .icon(IconName::ShieldCheck)
                            .disabled(busy || state.piv_pin_input.trim().is_empty())
                            .clicked()
                        {
                            should_unlock = true;
                        }

                        let mut selected_lang = lang;
                        let lang_opts: [(Lang, &'static str); 10] =
                            Lang::ALL.map(|l| (l, l.native_name()));
                        if ui.select(&mut selected_lang, &lang_opts).changed()
                            && selected_lang != lang
                        {
                            state.lang = selected_lang;
                            ui.set_locale(selected_lang.cpui_locale());
                        }

                        ui.spacer();
                        if ui
                            .button(lang.pick("退出程序", "Exit"))
                            .icon(IconName::Power)
                            .outline()
                            .clicked()
                        {
                            let _ = state.tx.send(LiteMsg::RequestExit(0));
                            if let Some(ref w) = state.waker {
                                w.wake();
                            }
                        }
                    });

                    if should_unlock {
                        trigger_piv_unlock(state, &backend);
                    }
                });
            });
        });
}

#[cfg(feature = "cloud")]
pub fn render_piv_portable_panel(state: &mut LiteAppState, ui: &mut Ui<'_>) {
    let lang = state.lang;
    let theme = ui.theme();
    let backend = Arc::clone(&state.backend);
    let piv_st = state.piv_status.clone();
    let busy_sync = state.is_busy("piv_sync");
    let busy_prov = state.is_busy("piv_provision");

    ui.card().w_fill().children(|ui| {
        ui.column().w_fill().gap(10).children(|ui| {
            ui.row().w_fill().gap(8).items_center().children(|ui| {
                ui.icon(IconName::ShieldCheck).size(18).text_color(theme.accent);
                ui.heading(lang.pick(
                    "便携模式 · 硬件安全密钥 (PIV) 与双平面 E2EE 同步",
                    "Portable Mode · Hardware PIV & Two-Plane E2EE Sync",
                ));
                ui.spacer();
                if piv_st.portable_mode {
                    if piv_st.read_only_ram {
                        ui.badge(lang.pick("只读内存态", "Read-Only RAM")).warning();
                    } else {
                        ui.badge(lang.pick("绿色便携版", "Portable")).success();
                    }
                } else {
                    ui.badge(lang.pick("标准安装版", "Standard")).primary();
                }
            });

            let sync_policy_label = match piv_st.sync_policy {
                SyncPolicy::PivOrPassphrase => {
                    lang.pick("piv_or_passphrase（双平面协同）", "piv_or_passphrase (Two-Plane)")
                }
                SyncPolicy::HardwareOnly => {
                    lang.pick("hardware_only（仅限硬件密钥）", "hardware_only (Hardware-Only)")
                }
            };
            let last_sync_label = format_last_sync_summary(lang, piv_st.last_sync_at_ms);

            if let Some(ref kid) = piv_st.unlocked_key_id {
                ui.text(format!(
                    "{}: {} ({}/{}) · {}: {} · {}: {}",
                    lang.pick("当前硬件密钥", "Active PIV Key"),
                    kid,
                    piv_st.auth_slot.as_deref().unwrap_or("9A"),
                    piv_st.km_slot.as_deref().unwrap_or("9D"),
                    lang.pick("同步策略", "Sync Policy"),
                    sync_policy_label,
                    lang.pick("上次同步", "Last Sync"),
                    last_sync_label,
                ))
                .text_sm()
                .mono()
                .muted();
            } else {
                ui.text(format!(
                    "{}: {} · {}: {}",
                    lang.pick("同步策略", "Sync Policy"),
                    sync_policy_label,
                    lang.pick("上次同步", "Last Sync"),
                    last_sync_label,
                ))
                .text_sm()
                .muted();
            }

            if piv_st.pending_dek_rotation {
                ui.row()
                    .w_fill()
                    .p(10)
                    .bg_muted()
                    .rounded_md()
                    .gap(8)
                    .items_center()
                    .children(|ui| {
                        ui.icon(IconName::Warning)
                            .size(16)
                            .text_color(theme.warning);
                        ui.badge(lang.pick("待轮换同步密钥", "Pending DEK Rotation"))
                            .warning();
                        ui.text(lang.pick(
                            "检测到曾吊销过同步设备/钥匙，点击「双向加密同步」将自动轮换云端数据加密密钥 (DEK)。",
                            "A revoked key/device requires rotating the E2EE sync DEK on next sync.",
                        ))
                        .text_sm()
                        .muted();
                    });
            }

            if let Some(ref err) = piv_st.last_sync_error {
                ui.text(format!("{}: {err}", lang.pick("同步提示", "Sync note")))
                    .text_sm()
                    .muted();
            }

            ui.row().w_fill().gap(8).items_center().children(|ui| {
                ui.text_input(&mut state.piv_sync_passphrase)
                    .password()
                    .revealable()
                    .placeholder(lang.pick(
                        "可选：云同步恢复口令（无安全密钥端互通 Plane B 用）",
                        "Optional sync passphrase (for non-PIV devices)",
                    ))
                    .w_fill();

                if ui
                    .button(if busy_sync {
                        lang.pick("同步中...", "Syncing...")
                    } else {
                        lang.pick("双向加密同步", "Sync Now")
                    })
                    .primary()
                    .small()
                    .disabled(busy_sync || !state.account.signed_in)
                    .clicked()
                {
                    let b = Arc::clone(&backend);
                    let pass = (!state.piv_sync_passphrase.trim().is_empty())
                        .then(|| state.piv_sync_passphrase.clone());
                    state.set_busy("piv_sync", true);
                    state.spawn_backend(async move {
                        LiteMsg::PivSyncDone(
                            piv_auth::trigger_two_plane_sync(&b, pass.as_deref()).await,
                        )
                    });
                }

                if piv_st.unlocked_key_id.is_some()
                    && ui
                        .button(lang.pick("立即锁屏", "Lock Now"))
                        .danger()
                        .small()
                        .clicked()
                {
                    state.shutdown_all_remotes();
                    piv_auth::lock_and_zeroize(
                        &backend,
                        lang.pick("用户手动锁定便携工作台", "Locked manually by user"),
                    );
                    state.piv_status = backend.piv.status();
                    state.account = kuku_remote_backend::ops::get_account_session(&backend);
                    state.zeroize_sensitive_ram();
                }
            });

            if state.account.signed_in {
                ui.separator();
                ui.text(lang.pick(
                    "制作安全便携 U 盘（检测企业卡冲突自动回退 82/83 槽位）",
                    "Provision USB Portable Edition (auto-fallback 82/83 on corporate cert conflict)",
                ))
                .text_sm()
                .font_semibold();

                ui.row().w_fill().gap(8).children(|ui| {
                    ui.text_input(&mut state.piv_provision_dir)
                        .placeholder(lang.pick("U 盘目标目录 (如 E:\\KuKu-Portable)", "USB target dir"))
                        .w_fill();
                    ui.text_input(&mut state.piv_provision_label)
                        .placeholder(lang.pick("钥匙别名 (如 办公YubiKey)", "Key label"))
                        .w(180);
                });
                ui.row().w_fill().gap(8).items_center().children(|ui| {
                    ui.text_input(&mut state.piv_provision_pin_input)
                        .password()
                        .revealable()
                        .placeholder(lang.pick("硬件 PIV PIN（严禁 123456）", "PIV PIN (non-default)"))
                        .w_fill();
                    if ui
                        .button(if busy_prov {
                            lang.pick("写入芯片中...", "Provisioning...")
                        } else {
                            lang.pick("生成便携 U 盘并写卡", "Provision USB + PIV")
                        })
                        .outline()
                        .small()
                        .disabled(
                            busy_prov
                                || state.piv_provision_dir.trim().is_empty()
                                || state.piv_provision_pin_input.trim().is_empty(),
                        )
                        .clicked()
                    {
                        let b = Arc::clone(&backend);
                        let req = PivProvisionRequest {
                            target_dir: state.piv_provision_dir.clone(),
                            label: state.piv_provision_label.clone(),
                            pin: state.piv_provision_pin_input.clone(),
                            sync_passphrase: (!state.piv_sync_passphrase.trim().is_empty())
                                .then(|| state.piv_sync_passphrase.clone()),
                            recovery_passphrase: (!state.piv_sync_passphrase.trim().is_empty())
                                .then(|| state.piv_sync_passphrase.clone()),
                            require_piv_to_unlock: true,
                            touch_policy: "cached_15s".into(),
                            removal_policy: "lock_and_disconnect".into(),
                        };
                        kuku_remote::zeroize_string(&mut state.piv_provision_pin_input);
                        state.set_busy("piv_provision", true);
                        state.spawn_backend(async move {
                            LiteMsg::PivProvisioned(piv_auth::provision_portable_usb(&b, req).await)
                        });
                    }
                });
            }
        });
    });
}
