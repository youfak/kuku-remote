use super::SelfHostedRelayNode;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::Path;

const LOCAL: &str = "private-pool.local";
const POLICIES: &[&str] = &[
    "balanced",
    "latency",
    "quality",
    "economy",
    "stability",
    "vps_only",
    "cloudflare_only",
];

#[derive(serde::Serialize, serde::Deserialize, Clone)]
pub struct LocalPoolSettings {
    policy: String,
    // 仅保存本机密封的配置指纹。导入节点、同步偏好不会替代本机的明文授权。
    approvals: BTreeMap<String, [u8; 32]>,
    kinds: BTreeMap<String, ([u8; 32], String)>,
}

impl Default for LocalPoolSettings {
    fn default() -> Self {
        Self {
            policy: "balanced".into(),
            approvals: BTreeMap::new(),
            kinds: BTreeMap::new(),
        }
    }
}

fn fingerprint(n: &SelfHostedRelayNode, bind_credential: bool) -> [u8; 32] {
    let mut hash = Sha256::new();
    for field in [
        n.id.as_str(),
        n.ws_url.as_str(),
        n.server_pubkey_hex.as_deref().unwrap_or(""),
    ] {
        hash.update((field.len() as u64).to_le_bytes());
        hash.update(field.as_bytes());
    }
    if bind_credential {
        hash.update(n.updated_at_ms.to_le_bytes());
        hash.update(n.access_token.as_deref().unwrap_or("").as_bytes());
    }
    hash.finalize().into()
}

impl LocalPoolSettings {
    pub(crate) fn load(dir: &Path) -> Self {
        let path = dir.join(LOCAL);
        let Ok(raw) = std::fs::read_to_string(path) else {
            return Self::default();
        };
        if raw.len() <= 1024 * 1024
            && let Ok((data, false)) = kuku_remote::vault::open_pin(dir, &raw)
            && let Ok(settings) = serde_json::from_str::<Self>(&data)
            && POLICIES.contains(&settings.policy.as_str())
        {
            return settings;
        }
        // 配置损坏时禁止跨类型查询；用户可在本机重新选择策略。
        Self {
            policy: "vps_only".into(),
            ..Self::default()
        }
    }
    pub(super) fn save(&self, dir: &Path) -> Result<(), String> {
        if kuku_remote::portable::is_portable_mode() {
            return Ok(());
        }
        let data = serde_json::to_string(self).map_err(|_| "无法保存节点池策略")?;
        let sealed = kuku_remote::vault::seal_pin(dir, &data)?;
        kuku_remote::atomic_write_string(&dir.join(LOCAL), &sealed)
    }
    pub fn policy(&self) -> &str {
        &self.policy
    }
    pub(super) fn set_policy(&mut self, policy: &str) -> Result<(), String> {
        if !POLICIES.contains(&policy) {
            return Err("未知的线路策略".into());
        }
        self.policy = policy.to_owned();
        Ok(())
    }
    pub(super) fn set_kind(
        &mut self,
        node: &SelfHostedRelayNode,
        kind: &str,
    ) -> Result<(), String> {
        match kind {
            "unknown" => {
                self.kinds.remove(&node.id);
            }
            "vps" | "cloudflare" => {
                self.kinds.insert(
                    node.id.clone(),
                    (fingerprint(node, false), kind.to_string()),
                );
            }
            _ => return Err("未知的节点类型".into()),
        }
        Ok(())
    }
    pub(super) fn kind(&self, node: &SelfHostedRelayNode) -> &str {
        self.kinds
            .get(&node.id)
            .filter(|(key, _)| *key == fingerprint(node, false))
            .map_or("unknown", |(_, kind)| kind.as_str())
    }
    pub(super) fn accepts_kind(&self, node: &SelfHostedRelayNode) -> bool {
        match self.policy.as_str() {
            "vps_only" => self.kind(node) == "vps",
            "cloudflare_only" => {
                self.kind(node) == "cloudflare" && node.ws_url.starts_with("wss://")
            }
            _ => true,
        }
    }
    pub(super) fn contains(&self, node: &SelfHostedRelayNode) -> bool {
        node.ws_url.starts_with("ws://")
            && self.approvals.get(&node.id) == Some(&fingerprint(node, true))
    }
    pub(super) fn set(&mut self, node: &SelfHostedRelayNode, approved: bool) {
        if approved && node.ws_url.starts_with("ws://") {
            self.approvals
                .insert(node.id.clone(), fingerprint(node, true));
        } else {
            self.approvals.remove(&node.id);
        }
    }
    pub(super) fn retain(&mut self, nodes: &[SelfHostedRelayNode]) {
        self.approvals.retain(|id, hash| {
            nodes
                .iter()
                .any(|n| n.id == *id && *hash == fingerprint(n, true))
        });
        self.kinds.retain(|id, (hash, _)| {
            nodes
                .iter()
                .any(|n| n.id == *id && *hash == fingerprint(n, false))
        });
    }
    pub(crate) fn select(
        &self,
        saved: &[SelfHostedRelayNode],
        mixed: bool,
    ) -> Vec<SelfHostedRelayNode> {
        super::candidates_with_policy(saved, Some((self, mixed)))
    }
}
