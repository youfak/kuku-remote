//! AEAD-encrypted persistence for Wayland `xdg-desktop-portal` `restore_token`s.
//!
//! Stores per-`(uid, desktop_env)` restore tokens inside `<data_dir>/wayland_portal_state.json`
//! sealed via `crate::pin_vault::seal_pin` (ChaCha20-Poly1305, `0600` atomic writes).
//! Never leaves host traces in read-only USB portable mode and never syncs across devices.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use serde::{Deserialize, Serialize};

use crate::pin_vault::{atomic_write_string, open_pin, seal_pin};

pub const PORTAL_STATE_FILE: &str = "wayland_portal_state.json";
const PORTAL_STATE_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PortalTokenEntry {
    pub desktop_env: String,
    pub mode: String,
    pub sealed_restore_token: String,
    pub updated_at_ms: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct PersistedPortalState {
    version: u32,
    entries: HashMap<String, PortalTokenEntry>,
}

static RAM_PORTAL_TOKENS: OnceLock<Mutex<HashMap<String, PortalTokenEntry>>> = OnceLock::new();

static STATE_IO_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
static TOKEN_PRESENCE_CACHE: OnceLock<Mutex<Option<(PathBuf, String, bool)>>> = OnceLock::new();

fn ram_tokens() -> &'static Mutex<HashMap<String, PortalTokenEntry>> {
    RAM_PORTAL_TOKENS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn state_io_lock() -> &'static Mutex<()> {
    STATE_IO_LOCK.get_or_init(|| Mutex::new(()))
}

fn token_presence_cache() -> &'static Mutex<Option<(PathBuf, String, bool)>> {
    TOKEN_PRESENCE_CACHE.get_or_init(|| Mutex::new(None))
}

fn update_presence_cache(data_dir: &Path, key: &str, present: bool) {
    if let Ok(mut g) = token_presence_cache().lock() {
        *g = Some((data_dir.to_path_buf(), key.to_owned(), present));
    }
}

fn invalidate_presence_cache(data_dir: &Path) {
    if let Ok(mut g) = token_presence_cache().lock()
        && g.as_ref().is_some_and(|(dir, _, _)| dir == data_dir)
    {
        *g = None;
    }
}

/// Normalizes `XDG_CURRENT_DESKTOP` / `XDG_SESSION_DESKTOP` into a stable desktop bucket so
/// `restore_token` survives reboots and minor `WAYLAND_DISPLAY` socket index changes.
pub fn normalize_desktop_env(xdg_current_desktop: Option<&str>) -> String {
    let raw = xdg_current_desktop
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    if raw.contains("kde") || raw.contains("plasma") {
        "kde".to_owned()
    } else if raw.contains("gnome") {
        "gnome".to_owned()
    } else if raw.contains("hyprland") {
        "hyprland".to_owned()
    } else if raw.contains("sway") {
        "sway".to_owned()
    } else if raw.contains("cosmic") {
        "cosmic".to_owned()
    } else if raw.contains("wlroots") {
        "wlroots".to_owned()
    } else if raw.is_empty() {
        "generic".to_owned()
    } else {
        raw.split(':')
            .next()
            .unwrap_or("generic")
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
            .collect::<String>()
            .chars()
            .take(32)
            .collect::<String>()
            .trim_matches(|c: char| !c.is_ascii_alphanumeric())
            .to_owned()
            .into_non_empty_or("generic")
    }
}

trait NonEmptyOr {
    fn into_non_empty_or(self, fallback: &str) -> String;
}

impl NonEmptyOr for String {
    fn into_non_empty_or(self, fallback: &str) -> String {
        if self.is_empty() {
            fallback.to_owned()
        } else {
            self
        }
    }
}

/// Builds the stable lookup key `(uid, normalized_de)` for persisted portal tokens.
pub fn build_portal_token_key(
    uid: u32,
    xdg_current_desktop: Option<&str>,
    _wayland_display: Option<&str>,
) -> String {
    let de = normalize_desktop_env(xdg_current_desktop);
    format!("uid:{uid}:{de}")
}

/// Resolves the current process key from `geteuid` and environment variables.
#[cfg(target_os = "linux")]
pub fn current_portal_token_key() -> String {
    let uid = unsafe { libc::geteuid() };
    let de = std::env::var("XDG_CURRENT_DESKTOP")
        .ok()
        .or_else(|| std::env::var("XDG_SESSION_DESKTOP").ok());
    let wd = std::env::var("WAYLAND_DISPLAY")
        .ok()
        .or_else(|| std::env::var("KUKU_ORIG_WAYLAND_DISPLAY").ok());
    build_portal_token_key(uid, de.as_deref(), wd.as_deref())
}

fn state_path(data_dir: &Path) -> PathBuf {
    data_dir.join(PORTAL_STATE_FILE)
}

fn read_state(data_dir: &Path) -> PersistedPortalState {
    let path = state_path(data_dir);
    let Ok(raw) = fs::read_to_string(path) else {
        return PersistedPortalState {
            version: PORTAL_STATE_VERSION,
            entries: HashMap::new(),
        };
    };
    serde_json::from_str::<PersistedPortalState>(&raw).unwrap_or(PersistedPortalState {
        version: PORTAL_STATE_VERSION,
        entries: HashMap::new(),
    })
}

fn write_state(data_dir: &Path, state: &PersistedPortalState) -> Result<(), String> {
    let json = serde_json::to_string_pretty(state)
        .map_err(|e| format!("failed to serialize portal state: {e}"))?;
    atomic_write_string(&state_path(data_dir), &json)
}

fn find_fallback_uid_key(entries: &HashMap<String, PortalTokenEntry>, key: &str) -> Option<String> {
    let mut parts = key.splitn(3, ':');
    let scheme = parts.next()?;
    let uid = parts.next()?;
    if scheme != "uid" || uid.is_empty() {
        return None;
    }
    let _de = parts.next()?;
    let prefix = format!("uid:{uid}:");
    entries
        .iter()
        .filter(|(k, e)| {
            k.starts_with(&prefix)
                && *k != key
                && !e.sealed_restore_token.trim().is_empty()
        })
        .max_by_key(|(_, e)| e.updated_at_ms)
        .map(|(k, _)| k.clone())
}

/// Loads `(restore_token, is_combined_mode)` for `key` if persisted.
/// Checks the exact `uid:<uid>:<de>` key first; when missing, falls back to the most recently
/// updated non-empty entry for the same `uid` so `restore_token` survives desktop-name drift
/// (e.g. `UKUI` vs `Kylin` vs `ukui-wayland` or stripped `XDG_CURRENT_DESKTOP`).
pub fn load_restore_token(data_dir: &Path, key: &str) -> Option<(String, bool)> {
    if kuku_remote::portable::is_read_only_portable() {
        let g = ram_tokens().lock().ok()?;
        let entry = g.get(key).or_else(|| {
            let fk = find_fallback_uid_key(&g, key)?;
            g.get(&fk)
        })?;
        let token = entry.sealed_restore_token.clone();
        if token.is_empty() {
            return None;
        }
        return Some((token, entry.mode == "combined"));
    }

    let _io_guard = state_io_lock().lock();
    let state = read_state(data_dir);
    let entry = state.entries.get(key).or_else(|| {
        let fk = find_fallback_uid_key(&state.entries, key)?;
        state.entries.get(&fk)
    })?;
    let (plain, _was_clear) = open_pin(data_dir, &entry.sealed_restore_token).ok()?;
    let trimmed = plain.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some((trimmed.to_owned(), entry.mode == "combined"))
}

/// Returns `true` if a non-empty `restore_token` is persisted for `key` (or a same-UID fallback
/// when the exact desktop key is absent).
pub fn has_saved_restore_token(data_dir: &Path, key: &str) -> bool {
    if kuku_remote::portable::is_read_only_portable() {
        return ram_tokens()
            .lock()
            .ok()
            .and_then(|g| {
                let entry = g.get(key).or_else(|| {
                    let fk = find_fallback_uid_key(&g, key)?;
                    g.get(&fk)
                })?;
                Some(!entry.sealed_restore_token.trim().is_empty())
            })
            .unwrap_or(false);
    }
    if let Ok(g) = token_presence_cache().lock()
        && let Some((ref cached_dir, ref cached_key, present)) = *g
        && cached_dir == data_dir
        && cached_key == key
    {
        return present;
    }
    let _io_guard = state_io_lock().lock();
    let state = read_state(data_dir);
    let present = state
        .entries
        .get(key)
        .or_else(|| {
            let fk = find_fallback_uid_key(&state.entries, key)?;
            state.entries.get(&fk)
        })
        .is_some_and(|e| !e.sealed_restore_token.trim().is_empty());
    update_presence_cache(data_dir, key, present);
    present
}

/// Seals and atomically persists a newly issued `restore_token` (`mode` = `"combined"` or `"screencast_only"`).
pub fn save_restore_token(
    data_dir: &Path,
    key: &str,
    mode: &str,
    token: &str,
) -> Result<(), String> {
    let trimmed = token.trim();
    if trimmed.is_empty() {
        return Ok(());
    }
    let now_ms = kuku_remote::now_epoch_ms();
    let de = key.split(':').nth(2).unwrap_or("generic").to_owned();

    if kuku_remote::portable::is_read_only_portable() {
        if let Ok(mut g) = ram_tokens().lock() {
            g.insert(
                key.to_owned(),
                PortalTokenEntry {
                    desktop_env: de,
                    mode: mode.to_owned(),
                    sealed_restore_token: trimmed.to_owned(),
                    updated_at_ms: now_ms,
                },
            );
        }
        return Ok(());
    }

    let sealed = seal_pin(data_dir, trimmed)?;
    let _io_guard = state_io_lock().lock();
    let mut state = read_state(data_dir);
    state.version = PORTAL_STATE_VERSION;
    state.entries.insert(
        key.to_owned(),
        PortalTokenEntry {
            desktop_env: de,
            mode: mode.to_owned(),
            sealed_restore_token: sealed,
            updated_at_ms: now_ms,
        },
    );
    let res = write_state(data_dir, &state);
    if res.is_ok() {
        update_presence_cache(data_dir, key, true);
    }
    res
}

/// Removes a single key's `restore_token` (e.g. when revoked or invalidated by the compositor).
pub fn clear_restore_token(data_dir: &Path, key: &str) -> Result<(), String> {
    if kuku_remote::portable::is_read_only_portable() {
        if let Ok(mut g) = ram_tokens().lock() {
            g.remove(key);
        }
        return Ok(());
    }
    let _io_guard = state_io_lock().lock();
    let mut state = read_state(data_dir);
    let mut changed = state.entries.remove(key).is_some();
    if !changed
        && let Some(fallback_key) = find_fallback_uid_key(&state.entries, key)
    {
        changed = state.entries.remove(&fallback_key).is_some();
    }
    if changed {
        write_state(data_dir, &state)?;
    }
    invalidate_presence_cache(data_dir);
    Ok(())
}

/// Removes all persisted Wayland portal tokens under `data_dir`.
pub fn clear_all_restore_tokens(data_dir: &Path) -> Result<(), String> {
    if let Ok(mut g) = ram_tokens().lock() {
        g.clear();
    }
    if kuku_remote::portable::is_read_only_portable() {
        invalidate_presence_cache(data_dir);
        return Ok(());
    }
    let _io_guard = state_io_lock().lock();
    let path = state_path(data_dir);
    if path.exists() {
        fs::remove_file(&path)
            .map_err(|e| format!("failed to remove {}: {e}", path.display()))?;
    }
    invalidate_presence_cache(data_dir);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::RngCore;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "kuku-portal-tok-{tag}-{}-{}",
            std::process::id(),
            rand::rng().next_u64()
        ));
        let _ = fs::create_dir_all(&dir);
        dir
    }

    #[test]
    fn desktop_env_key_normalization_ignores_wayland_socket_index() {
        let k1 = build_portal_token_key(1000, Some("KDE"), Some("wayland-0"));
        let k2 = build_portal_token_key(1000, Some("KDE:plasma"), Some("wayland-1"));
        assert_eq!(k1, "uid:1000:kde");
        assert_eq!(k1, k2);
        assert_eq!(
            build_portal_token_key(1000, Some("ubuntu:GNOME"), None),
            "uid:1000:gnome"
        );
        assert_eq!(
            build_portal_token_key(1001, Some("Hyprland"), None),
            "uid:1001:hyprland"
        );
        assert_eq!(
            build_portal_token_key(1000, None, None),
            "uid:1000:generic"
        );
    }

    #[test]
    fn save_load_rotate_and_clear_restore_token_sealed_at_rest() {
        let dir = temp_dir("aead");
        let key = "uid:1000:kde";
        assert!(!has_saved_restore_token(&dir, key));
        assert!(load_restore_token(&dir, key).is_none());

        save_restore_token(&dir, key, "combined", "tok-first-secret-uuid").expect("save 1");
        assert!(has_saved_restore_token(&dir, key));

        let raw_file = fs::read_to_string(dir.join(PORTAL_STATE_FILE)).expect("state file");
        assert!(!raw_file.contains("tok-first-secret-uuid"));
        assert!(raw_file.contains("enc:v1:"));

        let (tok, combined) = load_restore_token(&dir, key).expect("load 1");
        assert_eq!(tok, "tok-first-secret-uuid");
        assert!(combined);

        save_restore_token(&dir, key, "screencast_only", "tok-rotated-2").expect("rotate 2");
        let (tok2, combined2) = load_restore_token(&dir, key).expect("load 2");
        assert_eq!(tok2, "tok-rotated-2");
        assert!(!combined2);

        clear_restore_token(&dir, key).expect("clear");
        assert!(!has_saved_restore_token(&dir, key));
        assert!(load_restore_token(&dir, key).is_none());

        save_restore_token(&dir, key, "combined", "tok-3").expect("save 3");
        clear_all_restore_tokens(&dir).expect("clear all");
        assert!(!dir.join(PORTAL_STATE_FILE).exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn generic_key_falls_back_only_to_same_uid() {
        let dir = temp_dir("generic_fb");
        save_restore_token(&dir, "uid:1000:gnome", "combined", "tok-uid-1000")
            .expect("save gnome");
        save_restore_token(&dir, "uid:1001:kde", "combined", "tok-uid-1001")
            .expect("save other uid");

        assert!(has_saved_restore_token(&dir, "uid:1000:generic"));
        let (tok, combined) =
            load_restore_token(&dir, "uid:1000:generic").expect("fallback load 1000");
        assert_eq!(tok, "tok-uid-1000");
        assert!(combined);

        assert!(!has_saved_restore_token(&dir, "uid:2000:generic"));
        assert!(load_restore_token(&dir, "uid:2000:generic").is_none());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn drifted_desktop_name_falls_back_to_latest_same_uid_token() {
        let dir = temp_dir("drift_fb");
        save_restore_token(&dir, "uid:1000:ukui", "combined", "tok-ukui-old")
            .expect("save ukui");
        std::thread::sleep(std::time::Duration::from_millis(5));
        save_restore_token(&dir, "uid:1000:kylin", "screencast_only", "tok-kylin-new")
            .expect("save kylin");
        save_restore_token(&dir, "uid:1001:ukui-wayland", "combined", "tok-other-uid")
            .expect("save other uid");

        // Exact key always wins when present.
        let (exact_tok, exact_combined) =
            load_restore_token(&dir, "uid:1000:ukui").expect("exact ukui");
        assert_eq!(exact_tok, "tok-ukui-old");
        assert!(exact_combined);

        // Drifted desktop key for the same UID falls back to the latest non-empty same-UID entry.
        assert!(has_saved_restore_token(&dir, "uid:1000:ukui-wayland"));
        let (fb_tok, fb_combined) =
            load_restore_token(&dir, "uid:1000:ukui-wayland").expect("fallback drifted de");
        assert_eq!(fb_tok, "tok-kylin-new");
        assert!(!fb_combined);

        // Different UID never leaks across users.
        assert!(!has_saved_restore_token(&dir, "uid:2000:ukui-wayland"));
        assert!(load_restore_token(&dir, "uid:2000:ukui-wayland").is_none());

        // Clearing a drifted key must also remove the fallback token it resolved to.
        clear_restore_token(&dir, "uid:1000:ukui-wayland").expect("clear drifted fallback");
        assert_eq!(
            load_restore_token(&dir, "uid:1000:ukui-wayland")
                .map(|(t, _)| t),
            Some("tok-ukui-old".to_owned()),
            "fallback entry tok-kylin-new must be cleared"
        );
        clear_restore_token(&dir, "uid:1000:ukui-wayland").expect("clear remaining same-uid fallback");
        assert!(load_restore_token(&dir, "uid:1000:ukui-wayland").is_none());

        let _ = fs::remove_dir_all(&dir);
    }
}
