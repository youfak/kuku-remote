//! Official Relays, Self-Hosted Relays, Private Cloud & Network Proxy view for `kuku-remote-lite`.

use std::collections::HashMap;
use std::sync::Arc;

use cpui::{IconName, Ui};
use kuku_remote::system_proxy::NetworkProxyMode;
use kuku_remote_backend::ops;

use crate::state::{Lang, LiteAppState, LiteMsg};

#[cfg(feature = "cloud")]
fn relay_pool_tag(node_id: &str, lang: Lang) -> (u8, &'static str) {
    if let Some(meta) = kuku_remote::cached_official_relay_pool_meta(node_id) {
        if meta.pool_tier.eq_ignore_ascii_case("premium") {
            return (0, lang.pick("优质节点池", "Premium Pool"));
        }
        if meta.pool_kind.eq_ignore_ascii_case("community_contributed") {
            if meta.pool_tier.eq_ignore_ascii_case("onboarding") {
                return (3, lang.pick("新节点", "Onboarding"));
            }
            return (2, lang.pick("社区节点", "Community"));
        }
    }
    (1, lang.pick("官方节点", "Official"))
}

fn format_rtt_suffix(rtts: &HashMap<String, Option<u32>>, id: &str, lang: Lang) -> String {
    match rtts.get(id) {
        Some(Some(ms)) => format!(" · {ms} ms"),
        Some(None) => format!(" · {}", lang.pick("超时", "Timeout")),
        None => String::new(),
    }
}

fn render_rtt_badge(
    ui: &mut Ui<'_>,
    rtts: &HashMap<String, Option<u32>>,
    id: &str,
    lang: Lang,
) {
    match rtts.get(id) {
        Some(Some(ms)) if *ms < 60 => {
            ui.badge(format!("{ms} ms")).success();
        }
        Some(Some(ms)) if *ms < 150 => {
            ui.badge(format!("{ms} ms")).warning();
        }
        Some(Some(ms)) => {
            ui.badge(format!("{ms} ms"));
        }
        Some(None) => {
            ui.badge(lang.pick("测速超时", "Timeout")).danger();
        }
        None => {}
    }
}

pub fn render_relay_tab(state: &mut LiteAppState, ui: &mut Ui<'_>) {
    let lang = state.lang;
    let backend = Arc::clone(&state.backend);
    let theme = ui.theme();
    let probing = state.is_busy("relay_probe");
    let probing_single = state.is_busy("relay_probe_single");
    let effective_sh_id = state.effective_self_hosted_relay_id();
    let has_sh = !state.self_hosted_relays.is_empty();

    ui.column().w_fill().gap(14).children(|ui| {
        // Card 0: Active Relay Routing & Transport Controls
        ui.card().w_fill().children(|ui| {
            ui.column().w_fill().gap(10).children(|ui| {
                ui.row().w_fill().gap(8).items_center().children(|ui| {
                    ui.icon(IconName::Globe).size(18).text_color(theme.accent);
                    ui.heading(lang.pick("中继节点选择与传输路由", "Relay Routing & Transport"));
                    ui.spacer();
                    ui.badge(state.active_relay_summary()).primary();
                });
                ui.text(lang.pick(
                    "选择全局优先使用的中继通道与具体官方中继节点；若已配置自建中继，可切换为「使用官方签名中继节点」以走官方加速线路。",
                    "Choose your preferred relay channel and specific official relay node. Switch channel to Official Relays to bypass self-hosted defaults.",
                ))
                .text_sm()
                .muted();

                if has_sh {
                    let sh_opts: Vec<(String, String)> = state
                        .self_hosted_relays
                        .iter()
                        .map(|sh| {
                            let suffix = format_rtt_suffix(&state.relay_rtts, &sh.id, lang);
                            (
                                sh.id.clone(),
                                format!(
                                    "{}: {}{suffix}",
                                    lang.pick("自建", "Self-Hosted"),
                                    sh.name
                                ),
                            )
                        })
                        .chain(std::iter::once((
                            kuku_remote::OFFICIAL_RELAY_OVERRIDE_ID.to_owned(),
                            lang.pick(
                                "使用官方签名中继节点（忽略自建默认）",
                                "Use Official Signed Relays (override self-hosted)",
                            )
                            .to_owned(),
                        )))
                        .collect();
                    let mut selected_sh = effective_sh_id.clone();
                    ui.row().w_fill().gap(8).items_center().children(|ui| {
                        ui.text(lang.pick("优先中继通道", "Relay Channel"))
                            .text_sm()
                            .font_semibold()
                            .w(115);
                        if ui.select(&mut selected_sh, &sh_opts).changed() {
                            state.select_preferred_self_hosted_relay(selected_sh);
                            state.toast(
                                lang.pick("优先中继通道已保存", "Relay channel preference saved"),
                                false,
                            );
                        }
                    });
                }

                #[cfg(feature = "cloud")]
                {
                    let mut off_opts: Vec<(String, String)> = vec![(
                        String::new(),
                        lang.pick(
                            "自动选择最低延迟官方节点（推荐）",
                            "Auto (Lowest Latency · Recommended)",
                        )
                        .to_owned(),
                    )];
                    let mut sorted_relays = state.official_relays.clone();
                    sorted_relays.sort_by(|a, b| {
                        let oa = relay_pool_tag(&a.node_id, lang).0;
                        let ob = relay_pool_tag(&b.node_id, lang).0;
                        oa.cmp(&ob).then_with(|| a.display_name.cmp(&b.display_name))
                    });
                    for node in &sorted_relays {
                        let (_, pool_lbl) = relay_pool_tag(&node.node_id, lang);
                        let suffix = format_rtt_suffix(&state.relay_rtts, &node.node_id, lang);
                        off_opts.push((
                            node.node_id.clone(),
                            format!("[{pool_lbl}] {} ({}){suffix}", node.display_name, node.region),
                        ));
                    }
                    if !state.preferred_official_relay_id.is_empty()
                        && !off_opts
                            .iter()
                            .any(|(id, _)| id == &state.preferred_official_relay_id)
                    {
                        let id = state.preferred_official_relay_id.clone();
                        off_opts.push((id.clone(), format!("{id} ({})", lang.pick("已保存", "Saved"))));
                    }
                    let mut selected_off = state.preferred_official_relay_id.clone();
                    ui.row().w_fill().gap(8).items_center().flex_wrap().children(|ui| {
                        ui.text(lang.pick("官方中继节点", "Official Node"))
                            .text_sm()
                            .font_semibold()
                            .w(115);
                        if ui.select(&mut selected_off, &off_opts).changed() {
                            state.select_preferred_official_relay(selected_off);
                        }
                        if ui
                            .button(lang.pick("节点测速", "Probe Latency"))
                            .icon(IconName::Zap)
                            .outline()
                            .small()
                            .loading(probing)
                            .clicked()
                        {
                            state.probe_all_relay_rtts();
                        }
                        if ui
                            .button(lang.pick("刷新官方节点", "Refresh"))
                            .icon(IconName::Refresh)
                            .outline()
                            .small()
                            .clicked()
                        {
                            let b = Arc::clone(&backend);
                            state.spawn_backend(async move {
                                LiteMsg::OfficialRelays(ops::list_official_relay_nodes(&b).await)
                            });
                        }
                    });

                    if ui
                        .switch(
                            &mut state.prefer_official_relay_only,
                            lang.pick(
                                "仅使用官方直管骨干中继（跳过第三方/社区贡献节点）",
                                "Official managed backbone only (skip community-contributed relays)",
                            ),
                        )
                        .changed()
                    {
                        let only = state.prefer_official_relay_only;
                        let saved = ops::sync_ui_preferences_patch(
                            kuku_remote_backend::UiPreferencesPatch {
                                prefer_official_relay_only: Some(only),
                                ..Default::default()
                            },
                            &backend,
                        );
                        state.sync_relay_prefs_from_ui_prefs(&saved);
                    }

                    ui.separator();
                }
                let route_opts = [
                    (
                        "p2p_first".to_owned(),
                        lang.pick("优先 P2P 直连，失败再走中继", "P2P First (Relay Fallback)")
                            .to_owned(),
                    ),
                    (
                        "force_relay".to_owned(),
                        lang.pick("强制全程走中继（跳过直连探测）", "Force Relay Always")
                            .to_owned(),
                    ),
                ];
                let transport_opts = [
                    (
                        "auto".to_owned(),
                        lang.pick("自动选择最佳传输协议", "Auto Transport")
                            .to_owned(),
                    ),
                    (
                        "tcp_ws_only".to_owned(),
                        lang.pick("仅 TCP/WSS（禁 QUIC/UDP 限流环境）", "TCP/WSS Only")
                            .to_owned(),
                    ),
                ];
                ui.row().w_fill().gap(8).items_center().flex_wrap().children(|ui| {
                    if ui
                        .select(&mut state.connection_route_mode, &route_opts)
                        .changed()
                    {
                        let mode = state.connection_route_mode.clone();
                        let saved = ops::sync_ui_preferences_patch(
                            kuku_remote_backend::UiPreferencesPatch {
                                connection_route_mode: Some(&mode),
                                ..Default::default()
                            },
                            &backend,
                        );
                        state.sync_relay_prefs_from_ui_prefs(&saved);
                    }
                    if ui
                        .select(&mut state.relay_transport_mode, &transport_opts)
                        .changed()
                    {
                        let tmode = state.relay_transport_mode.clone();
                        let saved = ops::sync_ui_preferences_patch(
                            kuku_remote_backend::UiPreferencesPatch {
                                relay_transport_mode: Some(&tmode),
                                ..Default::default()
                            },
                            &backend,
                        );
                        state.sync_relay_prefs_from_ui_prefs(&saved);
                    }
                    if ui
                        .switch(
                            &mut state.relay_disable_dscp,
                            lang.pick("关闭 DSCP QoS 标记", "Disable DSCP"),
                        )
                        .changed()
                    {
                        let no_dscp = state.relay_disable_dscp;
                        let saved = ops::sync_ui_preferences_patch(
                            kuku_remote_backend::UiPreferencesPatch {
                                relay_disable_dscp: Some(no_dscp),
                                ..Default::default()
                            },
                            &backend,
                        );
                        state.sync_relay_prefs_from_ui_prefs(&saved);
                    }
                });
            });
        });

        // Card 1: Self-Hosted Relay Nodes & Bundle Sync
        ui.card().w_fill().children(|ui| {
            ui.column().w_fill().gap(10).children(|ui| {
                ui.row().w_fill().gap(8).items_center().children(|ui| {
                    ui.icon(IconName::Server)
                        .size(18)
                        .text_color(theme.accent);
                    ui.heading(format!(
                        "{} ({})",
                        lang.pick("自建中继节点", "Self-Hosted Relays"),
                        state.self_hosted_relays.len()
                    ));
                    ui.spacer();
                    if ui
                        .button(lang.pick("节点测速", "Probe Latency"))
                        .icon(IconName::Zap)
                        .outline()
                        .small()
                        .loading(probing)
                        .clicked()
                    {
                        state.probe_all_relay_rtts();
                    }
                    if ui
                        .button(lang.pick("刷新列表", "Refresh"))
                        .icon(IconName::Refresh)
                        .outline()
                        .small()
                        .clicked()
                    {
                        state.self_hosted_relays = ops::list_self_hosted_relays(&backend);
                        state.private_cloud = ops::get_private_cloud_config(&backend);
                    }
                });

                // Live Self-Hosted Standby Telemetry Bar
                let standby = state.private_cloud.clone();
                ui.column()
                    .w_fill()
                    .px(12)
                    .py(10)
                    .gap(4)
                    .bg_muted()
                    .rounded_md()
                    .children(|ui| {
                        ui.row().w_fill().gap(8).items_center().flex_wrap().children(|ui| {
                            ui.text(lang.pick("自建中继待命状态", "Self-Hosted Standby"))
                                .text_sm()
                                .font_semibold();
                            match standby.connection_state.as_str() {
                                "online" => {
                                    ui.badge(lang.pick("已在线", "Online")).success();
                                }
                                "connecting" => {
                                    ui.badge(lang.pick("连接中", "Connecting")).primary();
                                }
                                "degraded" => {
                                    ui.badge(lang.pick("异常/降级", "Degraded")).danger();
                                }
                                "mobile_controller_only" => {
                                    ui.badge(lang.pick("仅控制端", "Controller Only")).warning();
                                }
                                "paused_lan_only" | "paused_shield" => {
                                    ui.badge(lang.pick("已暂停", "Paused")).warning();
                                }
                                _ => {
                                    ui.badge(lang.pick("未启用", "Disabled"));
                                }
                            }
                            if let Some(ref ver) = standby.server_version {
                                ui.badge(format!("v{ver}"));
                            }
                            if standby.enabled {
                                if standby.pubkey_pinned {
                                    ui.badge(lang.pick("公钥已固定", "Pubkey Pinned")).success();
                                } else {
                                    ui.badge(lang.pick("未固定公钥", "Pubkey Unpinned")).warning();
                                }
                            }
                            if let Some(rtt) = standby.rtt_ms {
                                ui.badge(format!("{rtt} ms")).primary();
                            }
                            ui.spacer();
                            ui.text(format!(
                                "{}: {}",
                                lang.pick("本机 9 位识别码", "Peer ID"),
                                standby.peer_code
                            ))
                            .text_sm()
                            .mono()
                            .font_semibold();
                        });
                        if !standby.ws_url.is_empty() {
                            ui.text(format!(
                                "{}: {}",
                                standby.node_name.as_deref().unwrap_or("Self-Hosted"),
                                standby.ws_url
                            ))
                            .text_sm()
                            .muted()
                            .mono()
                            .truncate();
                        }
                        if let Some(ref err) = standby.last_error {
                            ui.text(err).text_sm().truncate();
                        }
                        ui.text(lang.pick(
                            "支持免登录通过自建中继接入：输入对方 9 位连接码直连，连接成功后会自动保存到本地书签（中继不提供设备列表枚举）。",
                            "Connect login-free by 9-digit Peer ID via your self-hosted relay; connected peers are saved locally as bookmarks (relay discovery is disabled).",
                        ))
                        .text_sm()
                        .muted();
                    });

                if state.self_hosted_relays.is_empty() {
                    ui.text(lang.pick(
                        "尚未配置自建中继节点。",
                        "No self-hosted relay nodes configured yet.",
                    ))
                    .text_sm()
                    .muted();
                } else {
                    let relays = state.self_hosted_relays.clone();
                    for node in relays {
                        let node_probe = state.relay_probe_results.get(&node.id).cloned();
                        ui.column()
                            .w_fill()
                            .px(12)
                            .py(10)
                            .gap(6)
                            .bg_muted()
                            .rounded_md()
                            .children(|ui| {
                                ui.row()
                                    .w_fill()
                                    .gap(10)
                                    .items_center()
                                    .flex_wrap()
                                    .children(|ui| {
                                        ui.column().w_fill().min_w(0).gap(3).children(|ui| {
                                            ui.row()
                                                .w_fill()
                                                .min_w(0)
                                                .gap(6)
                                                .items_center()
                                                .flex_wrap()
                                                .children(|ui| {
                                                    ui.text(&node.name).font_semibold().truncate();
                                                    ui.badge(
                                                        node.connection_mode
                                                            .as_deref()
                                                            .unwrap_or("auto"),
                                                    )
                                                    .primary();
                                                    if node.id == effective_sh_id {
                                                        ui.badge(lang.pick("当前默认", "Active"))
                                                            .success();
                                                    }
                                                    if node
                                                        .server_pubkey_hex
                                                        .as_deref()
                                                        .is_some_and(|s| !s.trim().is_empty())
                                                    {
                                                        ui.badge(lang.pick("已Pin公钥", "Pinned"))
                                                            .success();
                                                    }
                                                    render_rtt_badge(
                                                        ui,
                                                        &state.relay_rtts,
                                                        &node.id,
                                                        lang,
                                                    );
                                                });
                                            ui.text(&node.ws_url)
                                                .text_sm()
                                                .muted()
                                                .mono()
                                                .truncate();
                                        });
                                        ui.row().gap(6).items_center().flex_wrap().children(|ui| {
                                            if node.id != effective_sh_id
                                                && ui
                                                    .button(lang.pick("设为默认", "Set Default"))
                                                    .primary()
                                                    .small()
                                                    .clicked()
                                            {
                                                state.select_preferred_self_hosted_relay(
                                                    node.id.clone(),
                                                );
                                                state.toast(
                                                    lang.pick(
                                                        "已设为默认优先中继",
                                                        "Default relay updated",
                                                    ),
                                                    false,
                                                );
                                            }
                                            if ui
                                                .button(lang.pick("探测", "Probe"))
                                                .icon(IconName::Zap)
                                                .outline()
                                                .small()
                                                .loading(probing_single)
                                                .clicked()
                                            {
                                                let nid = node.id.clone();
                                                let b = Arc::clone(&backend);
                                                state.set_busy("relay_probe_single", true);
                                                state.spawn_backend(async move {
                                                    let res = ops::probe_self_hosted_relay(
                                                        Some(nid.clone()),
                                                        None,
                                                        None,
                                                        None,
                                                        &b,
                                                    )
                                                    .await;
                                                    LiteMsg::RelayProbed(nid, res)
                                                });
                                            }
                                            if ui
                                                .button(lang.pick("编辑", "Edit"))
                                                .outline()
                                                .small()
                                                .clicked()
                                            {
                                                state.editing_relay_id = Some(node.id.clone());
                                                state.new_relay_name = node.name.clone();
                                                state.new_relay_url = node.ws_url.clone();
                                                state.new_relay_token.clear();
                                                state.new_relay_pubkey =
                                                    node.server_pubkey_hex.clone().unwrap_or_default();
                                                state.new_relay_conn_mode = node
                                                    .connection_mode
                                                    .clone()
                                                    .unwrap_or_else(|| "auto".to_owned());
                                                state.new_relay_link_mode = node
                                                    .link_mode
                                                    .clone()
                                                    .unwrap_or_else(|| "auto".to_owned());
                                            }
                                            let next_conn =
                                                if node.connection_mode.as_deref()
                                                    == Some("relay_only")
                                                {
                                                    "auto"
                                                } else {
                                                    "relay_only"
                                                };
                                            if ui
                                                .button(format!(
                                                    "{}: {}",
                                                    lang.pick("路由", "Route"),
                                                    node.connection_mode
                                                        .as_deref()
                                                        .unwrap_or("auto")
                                                ))
                                                .outline()
                                                .small()
                                                .clicked()
                                            {
                                                match ops::update_self_hosted_relay(
                                                    node.id.clone(),
                                                    None,
                                                    None,
                                                    None,
                                                    None,
                                                    None,
                                                    Some(next_conn.to_owned()),
                                                    None,
                                                    &backend,
                                                ) {
                                                    Ok(updated) => {
                                                        state.self_hosted_relays = updated;
                                                        state.private_cloud =
                                                            ops::get_private_cloud_config(&backend);
                                                    }
                                                    Err(err) => state.toast(err, true),
                                                }
                                            }
                                            let next_link = match node.link_mode.as_deref() {
                                                Some("https_stream") => "https_poll",
                                                Some("https_poll") => "auto",
                                                _ => "https_stream",
                                            };
                                            if ui
                                                .button(format!(
                                                    "{}: {}",
                                                    lang.pick("链路", "Link"),
                                                    node.link_mode.as_deref().unwrap_or("auto")
                                                ))
                                                .outline()
                                                .small()
                                                .clicked()
                                            {
                                                match ops::update_self_hosted_relay_link_mode(
                                                    node.id.clone(),
                                                    next_link.to_owned(),
                                                    &backend,
                                                ) {
                                                    Ok(updated) => {
                                                        state.self_hosted_relays = updated;
                                                        state.private_cloud =
                                                            ops::get_private_cloud_config(&backend);
                                                    }
                                                    Err(err) => state.toast(err, true),
                                                }
                                            }
                                            if ui
                                                .button(lang.pick("删除", "Remove"))
                                                .icon(IconName::Trash)
                                                .icon_only()
                                                .tooltip(lang.pick("移除此节点", "Remove relay"))
                                                .danger()
                                                .small()
                                                .clicked()
                                            {
                                                if state.editing_relay_id.as_deref()
                                                    == Some(node.id.as_str())
                                                {
                                                    state.editing_relay_id = None;
                                                }
                                                match ops::remove_self_hosted_relay(
                                                    node.id.clone(),
                                                    &backend,
                                                ) {
                                                    Ok(updated) => {
                                                        state.self_hosted_relays = updated;
                                                        state.private_cloud =
                                                            ops::get_private_cloud_config(&backend);
                                                        state.toast(
                                                            lang.pick(
                                                                "已移除自建节点",
                                                                "Relay node removed",
                                                            ),
                                                            false,
                                                        );
                                                    }
                                                    Err(err) => state.toast(err, true),
                                                }
                                            }
                                        });
                                    });
                                if let Some(ref probe) = node_probe {
                                    ui.row().w_fill().gap(8).items_center().flex_wrap().children(
                                        |ui| {
                                            ui.text(format!(
                                                "{}: {} ms  ·  {}{}",
                                                lang.pick("探测结果", "Probe"),
                                                probe.rtt_ms.unwrap_or(0),
                                                probe
                                                    .server_version
                                                    .as_deref()
                                                    .map(|v| format!("v{v}"))
                                                    .unwrap_or_else(|| "v?".to_owned()),
                                                if probe.pubkey_verified {
                                                    lang.pick(" · 公钥校验通过", " · Pubkey verified")
                                                } else {
                                                    ""
                                                }
                                            ))
                                            .text_sm()
                                            .muted();
                                            if let Some(ref pk) = probe.server_pubkey_hex
                                                && node.server_pubkey_hex.as_deref()
                                                    != Some(pk.as_str())
                                                && ui
                                                    .button(lang.pick(
                                                        "一键固定服务器公钥",
                                                        "Pin Server Pubkey",
                                                    ))
                                                    .primary()
                                                    .small()
                                                    .clicked()
                                            {
                                                match ops::update_self_hosted_relay(
                                                    node.id.clone(),
                                                    None,
                                                    None,
                                                    None,
                                                    None,
                                                    Some(pk.clone()),
                                                    None,
                                                    None,
                                                    &backend,
                                                ) {
                                                    Ok(updated) => {
                                                        state.self_hosted_relays = updated;
                                                        state.private_cloud =
                                                            ops::get_private_cloud_config(&backend);
                                                        state.toast(
                                                            lang.pick(
                                                                "已固定服务器公钥",
                                                                "Server pubkey pinned",
                                                            ),
                                                            false,
                                                        );
                                                    }
                                                    Err(err) => state.toast(err, true),
                                                }
                                            }
                                        },
                                    );
                                }
                            });
                    }
                }

                ui.separator();
                let is_editing = state.editing_relay_id.is_some();
                ui.text(if is_editing {
                    lang.pick("编辑自建中继节点", "Edit Self-Hosted Relay Node")
                } else {
                    lang.pick("添加自建中继节点", "Add Self-Hosted Relay Node")
                })
                .text_sm()
                .font_semibold();
                ui.row().w_fill().gap(8).items_center().children(|ui| {
                    ui.text_input(&mut state.new_relay_name)
                        .placeholder(lang.pick("节点名称", "Node name"))
                        .w(160);
                    ui.text_input(&mut state.new_relay_url)
                        .placeholder("wss://relay.example.com:8443")
                        .w_fill();
                    ui.text_input(&mut state.new_relay_token)
                        .placeholder(if is_editing {
                            lang.pick("访问密钥 (留空则保持原密钥)", "Access key (blank keeps current)")
                        } else {
                            lang.pick("访问密钥 (至少 8 位 · 必填)", "Access key (>=8 chars · required)")
                        })
                        .password()
                        .revealable()
                        .w(200);
                });
                ui.row().w_fill().gap(8).items_center().flex_wrap().children(|ui| {
                    ui.text_input(&mut state.new_relay_pubkey)
                        .placeholder(lang.pick("公钥 Pin hex (可选)", "Server pubkey hex (opt)"))
                        .w_fill();
                    let conn_opts = [
                        ("auto".to_owned(), lang.pick("自动优先 P2P", "Auto (P2P first)")),
                        ("relay_only".to_owned(), lang.pick("强制走中继", "Relay Only")),
                    ];
                    ui.select(&mut state.new_relay_conn_mode, &conn_opts);
                    if is_editing {
                        if ui
                            .button(lang.pick("保存修改", "Save"))
                            .primary()
                            .small()
                            .clicked()
                        {
                            let edit_id = state.editing_relay_id.clone().unwrap_or_default();
                            let tok_patch = (!state.new_relay_token.trim().is_empty())
                                .then(|| state.new_relay_token.trim().to_owned());
                            let pk_patch = Some(state.new_relay_pubkey.trim().to_owned());
                            match ops::update_self_hosted_relay(
                                edit_id,
                                Some(state.new_relay_name.clone()),
                                Some(state.new_relay_url.clone()),
                                tok_patch,
                                None,
                                pk_patch,
                                Some(state.new_relay_conn_mode.clone()),
                                Some(state.new_relay_link_mode.clone()),
                                &backend,
                            ) {
                                Ok(updated) => {
                                    state.self_hosted_relays = updated;
                                    state.private_cloud = ops::get_private_cloud_config(&backend);
                                    state.editing_relay_id = None;
                                    state.new_relay_name.clear();
                                    state.new_relay_url.clear();
                                    state.new_relay_token.clear();
                                    state.new_relay_pubkey.clear();
                                    state.toast(
                                        lang.pick("自建中继已更新", "Self-hosted relay updated"),
                                        false,
                                    );
                                }
                                Err(err) => state.toast(err, true),
                            }
                        }
                        if ui
                            .button(lang.pick("取消", "Cancel"))
                            .outline()
                            .small()
                            .clicked()
                        {
                            state.editing_relay_id = None;
                            state.new_relay_name.clear();
                            state.new_relay_url.clear();
                            state.new_relay_token.clear();
                            state.new_relay_pubkey.clear();
                        }
                    } else if ui
                        .button(lang.pick("添加节点", "Add Relay"))
                        .icon(IconName::Plus)
                        .primary()
                        .small()
                        .clicked()
                    {
                        let raw_tok = state.new_relay_token.trim();
                        if raw_tok.len() < 8 {
                            state.toast(
                                lang.pick(
                                    "自建中继访问密钥必填且至少 8 个字符",
                                    "Self-hosted relay access key is required (>= 8 chars)",
                                ),
                                true,
                            );
                            return;
                        }
                        let tok = Some(raw_tok.to_owned());
                        let pk = (!state.new_relay_pubkey.trim().is_empty())
                            .then(|| state.new_relay_pubkey.trim().to_owned());
                        match ops::add_self_hosted_relay(
                            state.new_relay_name.clone(),
                            state.new_relay_url.clone(),
                            tok,
                            pk,
                            Some(state.new_relay_conn_mode.clone()),
                            Some(state.new_relay_link_mode.clone()),
                            &backend,
                        ) {
                            Ok(updated) => {
                                state.self_hosted_relays = updated;
                                state.private_cloud = ops::get_private_cloud_config(&backend);
                                state.new_relay_name.clear();
                                state.new_relay_url.clear();
                                state.new_relay_token.clear();
                                state.new_relay_pubkey.clear();
                                state.toast(
                                    lang.pick("已添加自建中继", "Self-hosted relay added"),
                                    false,
                                );
                            }
                            Err(err) => state.toast(err, true),
                        }
                    }
                });

                // Bundle import / export + sync passphrase
                ui.separator();
                ui.row().w_fill().gap(8).items_center().children(|ui| {
                    ui.text_input(&mut state.relay_bundle_input)
                        .placeholder(lang.pick(
                            "粘贴中继分享口令 (kuku-relay://...)",
                            "Paste relay share code (kuku-relay://...)",
                        ))
                        .w_fill();
                    ui.text_input(&mut state.relay_passphrase_input)
                        .placeholder(lang.pick("同步口令密码 (可选)", "Passphrase (opt)"))
                        .password()
                        .revealable()
                        .w(180);
                });
                ui.row().gap(8).flex_wrap().children(|ui| {
                    if ui
                        .button(lang.pick("导入中继包", "Import Bundle"))
                        .outline()
                        .small()
                        .clicked()
                    {
                        let pass = (!state.relay_passphrase_input.trim().is_empty())
                            .then(|| state.relay_passphrase_input.trim().to_owned());
                        match ops::import_self_hosted_relay_code(
                            state.relay_bundle_input.clone(),
                            pass,
                            &backend,
                        ) {
                            Ok(updated) => {
                                state.self_hosted_relays = updated;
                                state.private_cloud = ops::get_private_cloud_config(&backend);
                                state.relay_bundle_input.clear();
                                state.toast(lang.pick("导入成功", "Bundle imported"), false);
                            }
                            Err(err) => state.toast(err, true),
                        }
                    }
                    if ui
                        .button(lang.pick("导出分享码", "Export Bundle"))
                        .outline()
                        .small()
                        .clicked()
                    {
                        let pass = (!state.relay_passphrase_input.trim().is_empty())
                            .then(|| state.relay_passphrase_input.trim().to_owned());
                        match ops::export_self_hosted_relay_code(None, pass, &backend) {
                            Ok(code) => {
                                ui.copy_text(&code);
                                state.relay_bundle_input = code;
                                state.toast(
                                    lang.pick("已生成并复制中继分享码", "Share code copied"),
                                    false,
                                );
                            }
                            Err(err) => state.toast(err, true),
                        }
                    }
                    if ui
                        .button(lang.pick("保存同步口令", "Save Passphrase"))
                        .outline()
                        .small()
                        .clicked()
                    {
                        let pass = (!state.relay_passphrase_input.trim().is_empty())
                            .then(|| state.relay_passphrase_input.trim().to_owned());
                        match ops::set_relay_sync_passphrase(pass, &backend) {
                            Ok(()) => state.toast(
                                lang.pick("同步口令已更新", "Passphrase saved"),
                                false,
                            ),
                            Err(err) => state.toast(err, true),
                        }
                    }
                });
            });
        });

        // Card 2: Official Relays Snapshot & Interactive Selection
        #[cfg(feature = "cloud")]
        ui.card().w_fill().children(|ui| {
            ui.column().w_fill().gap(8).children(|ui| {
                ui.row().w_fill().gap(8).items_center().children(|ui| {
                    ui.icon(IconName::Globe).size(18).text_color(theme.accent);
                    ui.heading(format!(
                        "{} ({})",
                        lang.pick("官方签名中继节点", "Official Signed Relays"),
                        state.official_relays.len()
                    ));
                    ui.spacer();
                    if !state.preferred_official_relay_id.is_empty()
                        && ui
                            .button(lang.pick("恢复自动选优", "Use Auto"))
                            .outline()
                            .small()
                            .clicked()
                    {
                        state.select_preferred_official_relay(String::new());
                    }
                    if ui
                        .button(lang.pick("测速", "Ping"))
                        .icon(IconName::Zap)
                        .outline()
                        .small()
                        .loading(probing)
                        .clicked()
                    {
                        state.probe_all_relay_rtts();
                    }
                    if ui
                        .button(lang.pick("刷新官方节点", "Refresh Official"))
                        .icon(IconName::Refresh)
                        .outline()
                        .small()
                        .clicked()
                    {
                        let b = Arc::clone(&backend);
                        state.spawn_backend(async move {
                            LiteMsg::OfficialRelays(ops::list_official_relay_nodes(&b).await)
                        });
                    }
                });
                if state.official_relays.is_empty() {
                    ui.text(lang.pick(
                        "登录后自动下发官方加速中继节点证书。",
                        "Official relay certificates load after signing in.",
                    ))
                    .text_sm()
                    .muted();
                } else {
                    let mut official_list = state.official_relays.clone();
                    official_list.sort_by(|a, b| {
                        let oa = relay_pool_tag(&a.node_id, lang).0;
                        let ob = relay_pool_tag(&b.node_id, lang).0;
                        oa.cmp(&ob).then_with(|| a.display_name.cmp(&b.display_name))
                    });
                    for node in official_list {
                        let (pool_order, pool_lbl) = relay_pool_tag(&node.node_id, lang);
                        let is_selected = state.preferred_official_relay_id == node.node_id;
                        ui.row()
                            .w_fill()
                            .px(10)
                            .py(8)
                            .gap(8)
                            .bg_muted()
                            .rounded_md()
                            .items_center()
                            .children(|ui| {
                                match pool_order {
                                    0 => {
                                        ui.badge(pool_lbl).warning();
                                    }
                                    1 => {
                                        ui.badge(pool_lbl).primary();
                                    }
                                    _ => {
                                        ui.badge(pool_lbl);
                                    }
                                }
                                ui.badge(&node.region);
                                ui.column().w_fill().min_w(0).gap(2).children(|ui| {
                                    ui.row().w_fill().min_w(0).gap(6).items_center().children(|ui| {
                                        ui.text(&node.display_name).font_semibold().truncate();
                                        if is_selected {
                                            ui.badge(lang.pick("当前已选", "Selected")).success();
                                        }
                                        render_rtt_badge(
                                            ui,
                                            &state.relay_rtts,
                                            &node.node_id,
                                            lang,
                                        );
                                    });
                                    ui.text(&node.ws_url)
                                        .text_sm()
                                        .muted()
                                        .mono()
                                        .truncate();
                                });
                                if is_selected {
                                    if ui
                                        .button(lang.pick("恢复自动", "Auto"))
                                        .outline()
                                        .small()
                                        .clicked()
                                    {
                                        state.select_preferred_official_relay(String::new());
                                    }
                                } else if ui
                                    .button(lang.pick("选择此节点", "Select"))
                                    .primary()
                                    .small()
                                    .clicked()
                                {
                                    state.select_preferred_official_relay(node.node_id.clone());
                                }
                            });
                    }
                }
            });
        });

        // Card 4: Network Proxy (System / Direct / Custom HTTP or SOCKS5)
        ui.card().w_fill().children(|ui| {
            ui.column().w_fill().gap(10).children(|ui| {
                ui.heading(lang.pick("网络代理与隧道穿透", "Network Proxy Settings"));
                if let Some(ref det) = state.proxy_settings.detected_system_proxy {
                    ui.text(format!(
                        "{}: {det}",
                        lang.pick("系统检测代理", "Detected System Proxy")
                    ))
                    .text_sm()
                    .muted()
                    .mono()
                    .truncate();
                }
                let mode_opts = [
                    (0usize, lang.pick("跟随系统代理", "System Proxy")),
                    (1usize, lang.pick("直连（不使用代理）", "Direct")),
                    (2usize, lang.pick("自定义代理", "Custom HTTP/SOCKS5")),
                ];
                ui.row().w_fill().gap(8).items_center().children(|ui| {
                    ui.select(&mut state.proxy_mode_choice, &mode_opts);
                    ui.text_input(&mut state.proxy_custom_url_input)
                        .placeholder("http://127.0.0.1:7890 or socks5://127.0.0.1:1080")
                        .w_fill();
                });
                ui.row().w_fill().gap(12).items_center().flex_wrap().children(|ui| {
                    ui.switch(
                        &mut state.proxy_control_only_toggle,
                        lang.pick("仅控制面/信令走代理", "Control-plane only"),
                    );
                    ui.text_input(&mut state.proxy_bypass_input)
                        .placeholder(lang.pick("绕过域名 (逗号分隔)", "Bypass hosts (csv)"))
                        .w(260);
                });
                ui.row().gap(8).children(|ui| {
                    let mode = match state.proxy_mode_choice {
                        1 => NetworkProxyMode::Direct,
                        2 => NetworkProxyMode::Custom,
                        _ => NetworkProxyMode::System,
                    };
                    if ui
                        .button(lang.pick("保存代理设置", "Save Proxy"))
                        .primary()
                        .small()
                        .clicked()
                    {
                        match ops::set_network_proxy_settings(
                            mode,
                            state.proxy_custom_url_input.clone(),
                            state.proxy_control_only_toggle,
                            state.proxy_bypass_input.clone(),
                            &backend,
                        ) {
                            Ok(saved) => {
                                state.proxy_settings = saved;
                                state.toast(lang.pick("代理设置已保存", "Proxy saved"), false);
                            }
                            Err(err) => state.toast(err, true),
                        }
                    }
                    if ui
                        .button(lang.pick("测试代理连通性", "Test Proxy"))
                        .outline()
                        .small()
                        .clicked()
                    {
                        let custom = state.proxy_custom_url_input.clone();
                        let ctrl_only = state.proxy_control_only_toggle;
                        let bypass = state.proxy_bypass_input.clone();
                        let b = Arc::clone(&backend);
                        state.spawn_backend(async move {
                            LiteMsg::ProxyTest(
                                ops::test_network_proxy(mode, custom, ctrl_only, bypass, &b).await,
                            )
                        });
                    }
                });
                if let Some(ref res) = state.proxy_test_result {
                    ui.text(format!(
                        "{}: {} ({} ms) {}",
                        lang.pick("测试结果", "Test result"),
                        if res.ok { "OK" } else { "FAILED" },
                        res.latency_ms,
                        res.error.as_deref().unwrap_or("")
                    ))
                    .text_sm()
                    .muted();
                }
            });
        });

        // Card 4: Direct LAN / P2P Encryption Tier (Relays always locked to Full E2EE)
        ui.card().w_fill().children(|ui| {
            ui.column().w_fill().gap(10).children(|ui| {
                ui.row().w_fill().gap(8).items_center().children(|ui| {
                    ui.icon(IconName::ShieldCheck)
                        .size(18)
                        .text_color(theme.accent);
                    ui.heading(lang.pick(
                        "局域网与 P2P 直连加密策略（中继强制完全加密）",
                        "LAN & P2P Direct Encryption (Relay Locked to Full E2EE)",
                    ));
                });
                ui.text(lang.pick(
                    "控制指令、键鼠、终端与端口映射始终保持完全加密；弱加密与不加密仅卸载音视频与大文件块以提升吞吐与帧率。所有中继连接无条件强制完全加密。",
                    "Control, input, PTY, and port mapping always use Full AEAD; Light/Unencrypted offload bulk media & file chunks on direct links only. Relays enforce Full E2EE.",
                ))
                .text_sm()
                .muted();

                let mut next_mode: Option<&'static str> = None;
                ui.row().gap(8).flex_wrap().children(|ui| {
                    for (code, zh, en) in [
                        ("weak", "弱加密（默认推荐）", "Light Enc (Default)"),
                        ("none", "不加密（默认仅局域网）", "Unencrypted (LAN Default)"),
                        ("full", "完全加密", "Full E2EE"),
                    ] {
                        let active = state.direct_encryption_mode == code;
                        let btn = if active {
                            ui.button(lang.pick(zh, en)).primary().small()
                        } else {
                            ui.button(lang.pick(zh, en)).outline().small()
                        };
                        if btn.clicked() && !active {
                            next_mode = Some(code);
                        }
                    }
                });
                if let Some(chosen) = next_mode {
                    state.direct_encryption_mode = chosen.to_owned();
                    ops::sync_ui_preferences_patch(
                        kuku_remote_backend::UiPreferencesPatch {
                            direct_encryption_mode: Some(chosen),
                            ..Default::default()
                        },
                        &backend,
                    );
                    state.toast(
                        lang.pick("直连加密档位已保存", "Direct encryption tier saved"),
                        false,
                    );
                }

                if state.direct_encryption_mode == "none"
                    && ui
                        .switch(
                            &mut state.allow_wan_p2p_unencrypted_toggle,
                            lang.pick(
                                "允许跨公网 P2P 直连也使用不加密（关闭时公网 P2P 自动保底弱加密）",
                                "Allow unencrypted on public WAN P2P (off = floor at Light Enc on WAN)",
                            ),
                        )
                        .changed()
                {
                    let allow_wan = state.allow_wan_p2p_unencrypted_toggle;
                    ops::sync_ui_preferences_patch(
                        kuku_remote_backend::UiPreferencesPatch {
                            allow_wan_p2p_unencrypted: Some(allow_wan),
                            ..Default::default()
                        },
                        &backend,
                    );
                }
            });
        });
    });
}
