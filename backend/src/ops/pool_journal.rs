use super::PrivatePoolStatus;
use std::collections::VecDeque;

const LIMIT: usize = 64;

#[derive(Clone, Debug, serde::Serialize)]
pub struct PoolEvent {
    at_ms: u64,
    node_id: String,
    previous_id: Option<String>,
    reason: &'static str,
}

struct Route {
    host: String,
    node: String,
    disconnected: bool,
}

/// 会话对象在前端请求重连前就可能被清理，独立记录上次实际采用的线路。
/// 只在内存中保留必要信息，不向前端发送目标设备标识、地址、凭据或原始错误。
#[derive(Default)]
pub struct PoolJournal {
    routes: VecDeque<Route>,
    events: VecDeque<PoolEvent>,
}

impl PoolJournal {
    pub(super) fn recent(&self, nodes: &[PrivatePoolStatus]) -> Vec<PoolEvent> {
        let visible = |id: &str| nodes.iter().any(|node| node.id == id);
        self.events
            .iter()
            .filter(|e| visible(&e.node_id))
            .cloned()
            .map(|mut e| {
                e.previous_id = e.previous_id.filter(|id| visible(id));
                e
            })
            .collect()
    }

    fn push(&mut self, node: &str, previous_id: Option<String>, reason: &'static str) {
        let at_ms = kuku_remote::now_epoch_ms();
        if reason == "failed"
            && self.events.front().is_some_and(|e| {
                e.node_id == node && e.reason == reason && at_ms.saturating_sub(e.at_ms) < 5_000
            })
        {
            return;
        }
        self.events.push_front(PoolEvent {
            at_ms,
            node_id: node.to_owned(),
            previous_id,
            reason,
        });
        self.events.truncate(LIMIT);
    }

    pub fn forget(&mut self, host: &str) {
        self.routes.retain(|r| r.host != host);
    }

    pub fn active(&self, host: &str) -> Option<&str> {
        self.routes
            .iter()
            .find(|r| r.host == host && !r.disconnected)
            .map(|r| r.node.as_str())
    }

    pub fn failed(&mut self, node: &str) {
        self.push(node, None, "failed");
    }

    pub fn connected(&mut self, host: &str, node: &str, direct: bool) {
        let previous = self
            .routes
            .iter()
            .find(|r| r.host == host)
            .map(|r| r.node.clone());
        self.forget(host);
        if direct {
            self.push(node, previous, "p2p");
            return;
        }
        let from = previous.filter(|prev| prev != node);
        let reason = if from.is_some() {
            "failover"
        } else {
            "selected"
        };
        self.push(node, from, reason);
        self.routes.push_front(Route {
            host: host.to_owned(),
            node: node.to_owned(),
            disconnected: false,
        });
        self.routes.truncate(LIMIT);
    }

    pub fn upgraded(&mut self, host: &str) {
        if let Some(node) = self.active(host).map(str::to_owned) {
            self.connected(host, &node, true);
        }
    }

    /// 列表清理与自动重连同时观察到断线时，只让第一个观察者降权。
    pub fn disconnected(&mut self, host: &str) -> Option<String> {
        let route = self
            .routes
            .iter_mut()
            .find(|r| r.host == host && !r.disconnected)?;
        route.disconnected = true;
        let node = route.node.clone();
        self.push(&node, None, "disconnected");
        Some(node)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pool_journal_survives_eviction_and_records_only_one_failover() {
        let mut log = PoolJournal::default();
        log.connected("secret-host", "a", false);
        assert_eq!(log.disconnected("secret-host").as_deref(), Some("a"));
        assert_eq!(log.disconnected("secret-host"), None);
        log.connected("secret-host", "b", false);
        assert_eq!(log.events[0].previous_id.as_deref(), Some("a"));
        assert_eq!(log.events[0].reason, "failover");
        log.upgraded("secret-host");
        assert_eq!(log.events[0].reason, "p2p");
        assert_eq!(log.disconnected("secret-host"), None);
        assert!(
            !serde_json::to_string(&log.events)
                .unwrap()
                .contains("secret-host")
        );
    }
    #[test]
    fn pool_journal_manual_close_does_not_penalize_or_leak_memory() {
        let mut log = PoolJournal::default();
        for i in 0..200 {
            log.connected(&i.to_string(), "node", false);
        }
        assert_eq!(log.routes.len(), LIMIT);
        assert_eq!(log.events.len(), LIMIT);
        log.forget("199");
        assert_eq!(log.disconnected("199"), None);
        assert!(log.recent(&[]).is_empty());
    }
}
