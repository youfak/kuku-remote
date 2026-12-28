//! 10-language localization for native desktop tray menus, macOS menu-bar badges,
//! the Host Guard security banner window, and the crash diagnostics window title.
//!
//! Canonical ordered codes:
//! `["en", "zh-CN", "zh-TW", "ja", "es", "de", "pt-BR", "ru", "ko", "fr"]`.
//! Unsupported, empty, or unknown tags strictly fall back to `AppLocale::En`.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AppLocale {
    En,
    ZhCn,
    ZhTw,
    Ja,
    Es,
    De,
    PtBr,
    Ru,
    Ko,
    Fr,
}

impl AppLocale {
    pub const ALL: [AppLocale; 10] = [
        AppLocale::En,
        AppLocale::ZhCn,
        AppLocale::ZhTw,
        AppLocale::Ja,
        AppLocale::Es,
        AppLocale::De,
        AppLocale::PtBr,
        AppLocale::Ru,
        AppLocale::Ko,
        AppLocale::Fr,
    ];

    pub fn from_tag(raw: Option<&str>) -> Self {
        let Some(raw) = raw else { return Self::En; };
        let base = raw.trim().split(['.', '@']).next().unwrap_or_default();
        if base.is_empty() { return Self::En; }
        let norm = base.replace('_', "-").to_ascii_lowercase();
        if norm == "zh-tw" || norm.starts_with("zh-tw-") || norm == "zh-hk" || norm.starts_with("zh-hk-") || norm == "zh-mo" || norm.starts_with("zh-mo-") || norm == "zh-hant" || norm.starts_with("zh-hant-") {
            Self::ZhTw
        } else if norm == "zh" || norm == "cn" || norm == "zh-cn" || norm.starts_with("zh-cn-") || norm == "zh-sg" || norm.starts_with("zh-sg-") || norm == "zh-hans" || norm.starts_with("zh-hans-") {
            Self::ZhCn
        } else if norm == "ja" || norm.starts_with("ja-") { Self::Ja }
        else if norm == "es" || norm.starts_with("es-") { Self::Es }
        else if norm == "de" || norm.starts_with("de-") { Self::De }
        else if norm == "pt" || norm.starts_with("pt-") { Self::PtBr }
        else if norm == "ru" || norm.starts_with("ru-") { Self::Ru }
        else if norm == "ko" || norm.starts_with("ko-") { Self::Ko }
        else if norm == "fr" || norm.starts_with("fr-") { Self::Fr }
        else { Self::En }
    }

    pub const fn code(self) -> &'static str {
        match self {
            AppLocale::En => "en",
            AppLocale::ZhCn => "zh-CN",
            AppLocale::ZhTw => "zh-TW",
            AppLocale::Ja => "ja",
            AppLocale::Es => "es",
            AppLocale::De => "de",
            AppLocale::PtBr => "pt-BR",
            AppLocale::Ru => "ru",
            AppLocale::Ko => "ko",
            AppLocale::Fr => "fr",
        }
    }
}

pub fn status_active(locale: AppLocale, count: usize, peer: &str) -> String {
    match locale {
        AppLocale::En => format!("Being Controlled ({count} active · {peer})"),
        AppLocale::ZhCn => format!("正在被远控中 ({count} 台连接 · {peer})"),
        AppLocale::ZhTw => format!("正在被遠控中 ({count} 台連線 · {peer})"),
        AppLocale::Ja => format!("リモート操作中（{count} 台接続・{peer}）"),
        AppLocale::Es => format!("Siendo controlado ({count} activas · {peer})"),
        AppLocale::De => format!("Wird ferngesteuert ({count} aktiv · {peer})"),
        AppLocale::PtBr => format!("Sendo controlado ({count} ativa(s) · {peer})"),
        AppLocale::Ru => format!("Под управлением ({count} активн. · {peer})"),
        AppLocale::Ko => format!("원격 제어 중 ({count}개 연결 · {peer})"),
        AppLocale::Fr => format!("Sous contrôle distant ({count} actif · {peer})"),
    }
}

pub fn tooltip_active(locale: AppLocale, peer: &str) -> String {
    match locale {
        AppLocale::En => format!("KuKu Remote · Controlled by {peer}"),
        AppLocale::ZhCn => format!("KuKu 远程 · 正在被 {peer} 远控"),
        AppLocale::ZhTw => format!("KuKu 遠端 · 正在被 {peer} 遠控"),
        AppLocale::Ja => format!("KuKu Remote：{peer} が操作中"),
        AppLocale::Es => format!("KuKu Remote · Controlado por {peer}"),
        AppLocale::De => format!("KuKu Remote · Gesteuert von {peer}"),
        AppLocale::PtBr => format!("KuKu Remote · Controlado por {peer}"),
        AppLocale::Ru => format!("KuKu Remote · Управляет {peer}"),
        AppLocale::Ko => format!("KuKu Remote · {peer}에서 원격 제어 중"),
        AppLocale::Fr => format!("KuKu Remote · Contrôlé par {peer}"),
    }
}

pub fn status_pending(locale: AppLocale, peer: &str) -> String {
    match locale {
        AppLocale::En => format!("Pending Remote Request ({peer})"),
        AppLocale::ZhCn => format!("待确认远控请求 ({peer})"),
        AppLocale::ZhTw => format!("待確認遠控請求 ({peer})"),
        AppLocale::Ja => format!("リモート操作の許可待ち（{peer}）"),
        AppLocale::Es => format!("Solicitud remota pendiente ({peer})"),
        AppLocale::De => format!("Offene Anfrage ({peer})"),
        AppLocale::PtBr => format!("Pedido remoto pendente ({peer})"),
        AppLocale::Ru => format!("Запрос подключения ({peer})"),
        AppLocale::Ko => format!("대기 중인 원격 요청 ({peer})"),
        AppLocale::Fr => format!("Demande de contrôle en attente ({peer})"),
    }
}

pub fn tooltip_pending(locale: AppLocale, peer: &str) -> String {
    match locale {
        AppLocale::En => format!("KuKu Remote · Pending request from {peer}"),
        AppLocale::ZhCn => format!("KuKu 远程 · 待确认来自 {peer} 的远控申请"),
        AppLocale::ZhTw => format!("KuKu 遠端 · 待確認來自 {peer} 的遠控請求"),
        AppLocale::Ja => format!("KuKu Remote：{peer} からの接続リクエストを確認待ち"),
        AppLocale::Es => format!("KuKu Remote · Solicitud de {peer}"),
        AppLocale::De => format!("KuKu Remote · Anfrage von {peer}"),
        AppLocale::PtBr => format!("KuKu Remote · Pedido pendente de {peer}"),
        AppLocale::Ru => format!("KuKu Remote · Запрос от {peer}"),
        AppLocale::Ko => format!("KuKu Remote · {peer}의 원격 요청 대기 중"),
        AppLocale::Fr => format!("KuKu Remote · Demande en attente de {peer}"),
    }
}

pub fn status_listening(locale: AppLocale) -> &'static str {
    match locale {
        AppLocale::En => "Status: Host Enabled (Standing By)",
        AppLocale::ZhCn => "状态：本机被控已开启（后台待命）",
        AppLocale::ZhTw => "狀態：本機被控已開啟（背景待命）",
        AppLocale::Ja => "状態：このPCへのリモート操作を許可中",
        AppLocale::Es => "Estado: Host activado (en espera)",
        AppLocale::De => "Status: Host aktiv (Bereit)",
        AppLocale::PtBr => "Status: Host ativado (em espera)",
        AppLocale::Ru => "Статус: хост включён (ожидание)",
        AppLocale::Ko => "상태: 호스트 활성화됨 (백그라운드 대기 중)",
        AppLocale::Fr => "État : mode hôte activé (en veille)",
    }
}

pub fn tooltip_listening(locale: AppLocale) -> &'static str {
    match locale {
        AppLocale::En => "KuKu Remote · Host standby active",
        AppLocale::ZhCn => "KuKu 远程 · 本机被控后台待命中",
        AppLocale::ZhTw => "KuKu 遠端 · 本機被控背景待命中",
        AppLocale::Ja => "KuKu Remote：リモート接続を待機中",
        AppLocale::Es => "KuKu Remote · Host en espera",
        AppLocale::De => "KuKu Remote · Host im Standby",
        AppLocale::PtBr => "KuKu Remote · Host em espera",
        AppLocale::Ru => "KuKu Remote · Хост в режиме ожидания",
        AppLocale::Ko => "KuKu Remote · 호스트 백그라운드 대기 중",
        AppLocale::Fr => "KuKu Remote · Mode hôte en veille",
    }
}

pub fn status_stopped(locale: AppLocale) -> &'static str {
    match locale {
        AppLocale::En => "Status: Host Disabled",
        AppLocale::ZhCn => "状态：本机被控未开启",
        AppLocale::ZhTw => "狀態：本機被控未開啟",
        AppLocale::Ja => "状態：このPCへのリモート操作は無効",
        AppLocale::Es => "Estado: Host desactivado",
        AppLocale::De => "Status: Host aus",
        AppLocale::PtBr => "Status: Host desativado",
        AppLocale::Ru => "Статус: хост выключен",
        AppLocale::Ko => "상태: 호스트 비활성화됨",
        AppLocale::Fr => "État : mode hôte désactivé",
    }
}

pub fn tooltip_stopped(locale: AppLocale) -> &'static str {
    match locale {
        AppLocale::En => "KuKu Remote · Host disabled",
        AppLocale::ZhCn => "KuKu 远程 · 未开启本机被控",
        AppLocale::ZhTw => "KuKu 遠端 · 未開啟本機被控",
        AppLocale::Ja => "KuKu Remote：このPCへのリモート操作は無効",
        AppLocale::Es => "KuKu Remote · Host desactivado",
        AppLocale::De => "KuKu Remote · Host deaktiviert",
        AppLocale::PtBr => "KuKu Remote · Host desativado",
        AppLocale::Ru => "KuKu Remote · Хост выключен",
        AppLocale::Ko => "KuKu Remote · 호스트 꺼짐",
        AppLocale::Fr => "KuKu Remote · Mode hôte désactivé",
    }
}

pub fn open_main(locale: AppLocale) -> &'static str {
    match locale {
        AppLocale::En => "Open KuKu Remote",
        AppLocale::ZhCn => "打开 KuKu 远程主界面",
        AppLocale::ZhTw => "開啟 KuKu 遠端主介面",
        AppLocale::Ja => "KuKu Remoteを開く",
        AppLocale::Es => "Abrir KuKu Remote",
        AppLocale::De => "KuKu Remote öffnen",
        AppLocale::PtBr => "Abrir KuKu Remote",
        AppLocale::Ru => "Открыть KuKu Remote",
        AppLocale::Ko => "KuKu Remote 열기",
        AppLocale::Fr => "Ouvrir KuKu Remote",
    }
}

pub fn disconnect(locale: AppLocale) -> &'static str {
    match locale {
        AppLocale::En => "Disconnect Active Session",
        AppLocale::ZhCn => "立即断开当前远控连接",
        AppLocale::ZhTw => "立即中斷目前遠控連線",
        AppLocale::Ja => "現在のリモート接続を切断",
        AppLocale::Es => "Desconectar sesión activa",
        AppLocale::De => "Aktive Sitzung trennen",
        AppLocale::PtBr => "Desconectar sessão ativa",
        AppLocale::Ru => "Отключить текущую сессию",
        AppLocale::Ko => "현재 원격 세션 연결 해제",
        AppLocale::Fr => "Déconnecter la session",
    }
}

pub fn default_controller(locale: AppLocale) -> &'static str {
    match locale {
        AppLocale::En => "Controller",
        AppLocale::ZhCn => "控制端",
        AppLocale::ZhTw => "控制端",
        AppLocale::Ja => "操作側",
        AppLocale::Es => "Controlador",
        AppLocale::De => "Controller",
        AppLocale::PtBr => "Controlador",
        AppLocale::Ru => "Пульт",
        AppLocale::Ko => "컨트롤러",
        AppLocale::Fr => "Contrôleur",
    }
}

pub fn mic_cut(locale: AppLocale, who: &str) -> String {
    match locale {
        AppLocale::En => format!("Cut Remote Microphone · {who}"),
        AppLocale::ZhCn => format!("立即切断远程麦克风 · {who}"),
        AppLocale::ZhTw => format!("立即切斷遠端麥克風 · {who}"),
        AppLocale::Ja => format!("リモートマイクを切断（{who}）"),
        AppLocale::Es => format!("Cortar micrófono remoto · {who}"),
        AppLocale::De => format!("Remote-Mikrofon trennen · {who}"),
        AppLocale::PtBr => format!("Cortar microfone remoto · {who}"),
        AppLocale::Ru => format!("Отключить микрофон · {who}"),
        AppLocale::Ko => format!("원격 마이크 차단 · {who}"),
        AppLocale::Fr => format!("Couper le micro distant · {who}"),
    }
}

pub fn mic_idle(locale: AppLocale) -> &'static str {
    match locale {
        AppLocale::En => "Remote Microphone Inactive",
        AppLocale::ZhCn => "远程麦克风未启用",
        AppLocale::ZhTw => "遠端麥克風未啟用",
        AppLocale::Ja => "リモートマイクは無効",
        AppLocale::Es => "Micrófono remoto inactivo",
        AppLocale::De => "Remote-Mikrofon inaktiv",
        AppLocale::PtBr => "Microfone remoto inativo",
        AppLocale::Ru => "Удалённый микрофон выключен",
        AppLocale::Ko => "원격 마이크 비활성",
        AppLocale::Fr => "Micro distant inactif",
    }
}

pub fn host_disable(locale: AppLocale) -> &'static str {
    match locale {
        AppLocale::En => "Disable Host Mode",
        AppLocale::ZhCn => "关闭本机被控",
        AppLocale::ZhTw => "關閉本機被控",
        AppLocale::Ja => "このPCへのリモート操作を無効にする",
        AppLocale::Es => "Desactivar modo host",
        AppLocale::De => "Host-Modus aus",
        AppLocale::PtBr => "Desativar modo host",
        AppLocale::Ru => "Выключить режим хоста",
        AppLocale::Ko => "호스트 모드 끄기",
        AppLocale::Fr => "Désactiver le mode hôte",
    }
}

pub fn host_enable(locale: AppLocale) -> &'static str {
    match locale {
        AppLocale::En => "Enable Host Mode",
        AppLocale::ZhCn => "开启本机被控",
        AppLocale::ZhTw => "開啟本機被控",
        AppLocale::Ja => "このPCへのリモート操作を許可する",
        AppLocale::Es => "Activar modo host",
        AppLocale::De => "Host-Modus ein",
        AppLocale::PtBr => "Ativar modo host",
        AppLocale::Ru => "Включить режим хоста",
        AppLocale::Ko => "호스트 모드 켜기",
        AppLocale::Fr => "Activer le mode hôte",
    }
}

pub fn lock_client(locale: AppLocale) -> &'static str {
    match locale {
        AppLocale::En => "Lock Client",
        AppLocale::ZhCn => "锁定客户端",
        AppLocale::ZhTw => "鎖定用戶端",
        AppLocale::Ja => "クライアントをロック",
        AppLocale::Es => "Bloquear cliente",
        AppLocale::De => "Client sperren",
        AppLocale::PtBr => "Bloquear cliente",
        AppLocale::Ru => "Заблокировать клиент",
        AppLocale::Ko => "클라이언트 잠금",
        AppLocale::Fr => "Verrouiller le client",
    }
}

pub fn settings(locale: AppLocale) -> &'static str {
    match locale {
        AppLocale::En => "Security & Startup Settings...",
        AppLocale::ZhCn => "安全与后台自启设置...",
        AppLocale::ZhTw => "安全與開機自動啟動設定...",
        AppLocale::Ja => "セキュリティと自動起動の設定…",
        AppLocale::Es => "Seguridad e inicio...",
        AppLocale::De => "Sicherheit & Autostart...",
        AppLocale::PtBr => "Segurança e inicialização...",
        AppLocale::Ru => "Безопасность и автозапуск...",
        AppLocale::Ko => "보안 및 시작 프로그램 설정...",
        AppLocale::Fr => "Sécurité et démarrage…",
    }
}

pub fn autostart(locale: AppLocale) -> &'static str {
    #[cfg(target_os = "windows")]
    {
        match locale {
            AppLocale::En => "Start with Windows",
            AppLocale::ZhCn => "开机自动启动",
            AppLocale::ZhTw => "隨 Windows 自動啟動",
            AppLocale::Ja => "Windows起動時に開始",
            AppLocale::Es => "Iniciar con Windows",
            AppLocale::De => "Mit Windows starten",
            AppLocale::PtBr => "Iniciar com o Windows",
            AppLocale::Ru => "Запускать с Windows",
            AppLocale::Ko => "Windows 시작 시 자동 실행",
            AppLocale::Fr => "Lancer avec Windows",
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        match locale {
            AppLocale::En => "Launch at Startup",
            AppLocale::ZhCn => "开机自动启动",
            AppLocale::ZhTw => "開機自動啟動",
            AppLocale::Ja => "システム起動時に自動開始",
            AppLocale::Es => "Iniciar al arrancar",
            AppLocale::De => "Bei Start ausführen",
            AppLocale::PtBr => "Iniciar com o sistema",
            AppLocale::Ru => "Запускать при входе",
            AppLocale::Ko => "로그인 시 자동 실행",
            AppLocale::Fr => "Lancer au démarrage",
        }
    }
}

pub fn boss_restore(locale: AppLocale) -> &'static str {
    match locale {
        AppLocale::En => "Boss Key: Restore All Windows",
        AppLocale::ZhCn => "老板键恢复所有窗口",
        AppLocale::ZhTw => "老闆鍵：還原所有視窗",
        AppLocale::Ja => "すべてのウィンドウを表示",
        AppLocale::Es => "Tecla jefe: restaurar ventanas",
        AppLocale::De => "Boss-Taste: Fenster zeigen",
        AppLocale::PtBr => "Tecla Chefe: Restaurar janelas",
        AppLocale::Ru => "Босс-клавиша: показать окна",
        AppLocale::Ko => "보스 키: 모든 창 복원",
        AppLocale::Fr => "Touche discrète : afficher les fenêtres",
    }
}

pub fn boss_hide(locale: AppLocale) -> &'static str {
    match locale {
        AppLocale::En => "Boss Key: Hide All Windows",
        AppLocale::ZhCn => "老板键一键隐藏窗口",
        AppLocale::ZhTw => "老闆鍵：一鍵隱藏視窗",
        AppLocale::Ja => "すべてのウィンドウを隠す",
        AppLocale::Es => "Tecla jefe: ocultar ventanas",
        AppLocale::De => "Boss-Taste: Fenster verbergen",
        AppLocale::PtBr => "Tecla Chefe: Ocultar janelas",
        AppLocale::Ru => "Босс-клавиша: скрыть окна",
        AppLocale::Ko => "보스 키: 모든 창 숨기기",
        AppLocale::Fr => "Touche discrète : masquer les fenêtres",
    }
}

pub fn close_to_tray(locale: AppLocale) -> &'static str {
    match locale {
        AppLocale::En => "Minimize to Tray on Close",
        AppLocale::ZhCn => "关闭窗口时驻留后台托盘",
        AppLocale::ZhTw => "關閉視窗時常駐背景系統列",
        AppLocale::Ja => "ウィンドウを閉じてもタスクトレイに残す",
        AppLocale::Es => "Minimizar a bandeja al cerrar",
        AppLocale::De => "Beim Schließen in Tray",
        AppLocale::PtBr => "Minimizar na bandeja ao fechar",
        AppLocale::Ru => "Сворачивать в трей при закрытии",
        AppLocale::Ko => "창 닫을 때 트레이로 최소화",
        AppLocale::Fr => "Réduire dans la barre à la fermeture",
    }
}

pub fn keep_awake(locale: AppLocale) -> &'static str {
    match locale {
        AppLocale::En => "Keep Awake in Background",
        AppLocale::ZhCn => "后台防休眠",
        AppLocale::ZhTw => "背景防止休眠",
        AppLocale::Ja => "バックグラウンドでスリープ防止",
        AppLocale::Es => "Mantener despierto en segundo plano",
        AppLocale::De => "Im Hintergrund wach halten",
        AppLocale::PtBr => "Manter ativo em segundo plano",
        AppLocale::Ru => "Не засыпать в фоне",
        AppLocale::Ko => "백그라운드 절전 방지",
        AppLocale::Fr => "Rester éveillé en arrière-plan",
    }
}

pub fn hide_dock(locale: AppLocale) -> &'static str {
    match locale {
        AppLocale::En => "Hide Dock Icon When in Tray",
        AppLocale::ZhCn => "驻留托盘时隐藏程序坞图标",
        AppLocale::ZhTw => "常駐系統列時隱藏 Dock 圖示",
        AppLocale::Ja => "トレイ常駐時はDockアイコンを隠す",
        AppLocale::Es => "Ocultar icono del Dock en bandeja",
        AppLocale::De => "Dock-Symbol im Tray ausblenden",
        AppLocale::PtBr => "Ocultar ícone do Dock na bandeja",
        AppLocale::Ru => "Скрывать значок в Dock в трее",
        AppLocale::Ko => "트레이 상주 시 Dock 아이콘 숨기기",
        AppLocale::Fr => "Masquer l’icône du Dock en barre",
    }
}

pub fn quit(locale: AppLocale) -> &'static str {
    match locale {
        AppLocale::En => "Quit KuKu Remote",
        AppLocale::ZhCn => "完全退出 KuKu 远程",
        AppLocale::ZhTw => "完全結束 KuKu 遠端",
        AppLocale::Ja => "KuKu Remoteを完全に終了",
        AppLocale::Es => "Salir de KuKu Remote",
        AppLocale::De => "KuKu Remote beenden",
        AppLocale::PtBr => "Sair do KuKu Remote",
        AppLocale::Ru => "Выйти из KuKu Remote",
        AppLocale::Ko => "KuKu Remote 종료",
        AppLocale::Fr => "Quitter KuKu Remote",
    }
}

pub fn badge_controlling(locale: AppLocale) -> &'static str {
    match locale {
        AppLocale::En => " ● Remote",
        AppLocale::ZhCn => " ● 远控中",
        AppLocale::ZhTw => " ● 遠控中",
        AppLocale::Ja => " ● リモート操作中",
        AppLocale::Es => " ● Remoto",
        AppLocale::De => " ● Fernst.",
        AppLocale::PtBr => " ● Remoto",
        AppLocale::Ru => " ● Управление",
        AppLocale::Ko => " ● 원격 중",
        AppLocale::Fr => " ● Distant",
    }
}

pub fn badge_pending(locale: AppLocale) -> &'static str {
    match locale {
        AppLocale::En => " ● Pending",
        AppLocale::ZhCn => " ● 待确认",
        AppLocale::ZhTw => " ● 待確認",
        AppLocale::Ja => " ● 確認待ち",
        AppLocale::Es => " ● Pendiente",
        AppLocale::De => " ● Wartet",
        AppLocale::PtBr => " ● Pendente",
        AppLocale::Ru => " ● Запрос",
        AppLocale::Ko => " ● 대기 중",
        AppLocale::Fr => " ● En attente",
    }
}

pub fn host_guard_title(locale: AppLocale) -> &'static str {
    match locale {
        AppLocale::En => "KuKu Remote Security Alert",
        AppLocale::ZhCn => "KuKu 远程安全提示",
        AppLocale::ZhTw => "KuKu 遠端安全提示",
        AppLocale::Ja => "KuKu Remoteのセキュリティ通知",
        AppLocale::Es => "Alerta de seguridad de KuKu Remote",
        AppLocale::De => "KuKu Remote Sicherheitshinweis",
        AppLocale::PtBr => "Alerta de segurança do KuKu Remote",
        AppLocale::Ru => "Предупреждение KuKu Remote",
        AppLocale::Ko => "KuKu Remote 보안 알림",
        AppLocale::Fr => "Alerte de sécurité KuKu Remote",
    }
}

pub fn guard_banner_toggle_show(locale: AppLocale) -> &'static str {
    match locale {
        AppLocale::En => "Show Floating Security Pill",
        AppLocale::ZhCn => "显示远控悬浮提示",
        AppLocale::ZhTw => "顯示遠控懸浮提示",
        AppLocale::Ja => "リモート操作のフローティング表示を再表示",
        AppLocale::Es => "Mostrar aviso flotante",
        AppLocale::De => "Schwebenden Hinweis zeigen",
        AppLocale::PtBr => "Mostrar aviso flutuante",
        AppLocale::Ru => "Показать плавающую панель",
        AppLocale::Ko => "원격 플로팅 알림 표시",
        AppLocale::Fr => "Afficher la bannière flottante",
    }
}

pub fn guard_banner_toggle_hide(locale: AppLocale) -> &'static str {
    match locale {
        AppLocale::En => "Hide Floating Security Pill",
        AppLocale::ZhCn => "隐藏远控悬浮提示",
        AppLocale::ZhTw => "隱藏遠控懸浮提示",
        AppLocale::Ja => "リモート操作のフローティング表示を隠す",
        AppLocale::Es => "Ocultar aviso flotante",
        AppLocale::De => "Schwebenden Hinweis ausblenden",
        AppLocale::PtBr => "Ocultar aviso flutuante",
        AppLocale::Ru => "Скрыть плавающую панель",
        AppLocale::Ko => "원격 플로팅 알림 숨기기",
        AppLocale::Fr => "Masquer la bannière flottante",
    }
}

pub fn crash_window_title(locale: AppLocale) -> &'static str {
    match locale {
        AppLocale::En => "KuKu Remote Crash Diagnostics",
        AppLocale::ZhCn => "KuKu 远程崩溃诊断报告",
        AppLocale::ZhTw => "KuKu 遠端當機診斷報告",
        AppLocale::Ja => "KuKu Remote · クラッシュ診断と匿名レポート",
        AppLocale::Es => "Diagnóstico de fallos de KuKu Remote",
        AppLocale::De => "KuKu Remote Absturzbericht",
        AppLocale::PtBr => "Diagnóstico de falha do KuKu Remote",
        AppLocale::Ru => "Диагностика сбоев KuKu Remote",
        AppLocale::Ko => "KuKu Remote 충돌 진단 보고서",
        AppLocale::Fr => "Diagnostic de crash KuKu Remote",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_tag_maps_all_ten_canonical_codes_and_aliases() {
        let cases = [
            (Some("en"), AppLocale::En, "en"),
            (Some("en-US"), AppLocale::En, "en"),
            (Some("en_GB.UTF-8"), AppLocale::En, "en"),
            (Some("zh"), AppLocale::ZhCn, "zh-CN"),
            (Some("cn"), AppLocale::ZhCn, "zh-CN"),
            (Some("zh-CN"), AppLocale::ZhCn, "zh-CN"),
            (Some("zh_CN.UTF-8"), AppLocale::ZhCn, "zh-CN"),
            (Some("zh-SG"), AppLocale::ZhCn, "zh-CN"),
            (Some("zh-Hans"), AppLocale::ZhCn, "zh-CN"),
            (Some("zh-Hans-CN"), AppLocale::ZhCn, "zh-CN"),
            (Some("zh-TW"), AppLocale::ZhTw, "zh-TW"),
            (Some("zh_HK"), AppLocale::ZhTw, "zh-TW"),
            (Some("zh-MO"), AppLocale::ZhTw, "zh-TW"),
            (Some("zh-Hant"), AppLocale::ZhTw, "zh-TW"),
            (Some("zh-Hant-TW"), AppLocale::ZhTw, "zh-TW"),
            (Some("ja"), AppLocale::Ja, "ja"),
            (Some("ja-JP"), AppLocale::Ja, "ja"),
            (Some("es"), AppLocale::Es, "es"),
            (Some("es-MX"), AppLocale::Es, "es"),
            (Some("de"), AppLocale::De, "de"),
            (Some("de_DE@euro"), AppLocale::De, "de"),
            (Some("pt"), AppLocale::PtBr, "pt-BR"),
            (Some("pt-BR"), AppLocale::PtBr, "pt-BR"),
            (Some("pt-PT"), AppLocale::PtBr, "pt-BR"),
            (Some("ru"), AppLocale::Ru, "ru"),
            (Some("ru-RU"), AppLocale::Ru, "ru"),
            (Some("ko"), AppLocale::Ko, "ko"),
            (Some("ko_KR"), AppLocale::Ko, "ko"),
            (Some("fr"), AppLocale::Fr, "fr"),
            (Some("fr-CA"), AppLocale::Fr, "fr"),
        ];
        for (input, expected, expected_code) in cases {
            let parsed = AppLocale::from_tag(input);
            assert_eq!(parsed, expected, "input={input:?}");
            assert_eq!(parsed.code(), expected_code, "input={input:?}");
        }
        assert_eq!(AppLocale::ALL[1], AppLocale::ZhCn);
        assert_eq!(AppLocale::ALL[2], AppLocale::ZhTw);
    }

    #[test]
    fn from_tag_falls_back_strictly_to_en_for_unsupported_or_empty() {
        for input in [
            None,
            Some(""),
            Some("   "),
            Some("it"),
            Some("it-IT"),
            Some("hi"),
            Some("hi-IN"),
            Some("ar"),
            Some("C"),
            Some("POSIX"),
            Some("unknown"),
        ] {
            assert_eq!(AppLocale::from_tag(input), AppLocale::En, "input={input:?}");
        }
    }

    #[test]
    fn all_locales_have_non_empty_tray_and_guard_strings() {
        for loc in AppLocale::ALL {
            assert!(!open_main(loc).is_empty());
            assert!(!autostart(loc).is_empty());
            assert!(!keep_awake(loc).is_empty());
            assert!(!lock_client(loc).is_empty());
            assert!(!host_guard_title(loc).is_empty());
            assert!(!crash_window_title(loc).is_empty());
            assert!(!status_active(loc, 2, "Mac").is_empty());
        }
    }
}
