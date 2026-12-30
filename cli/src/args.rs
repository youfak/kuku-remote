//! Dependency-free CLI argument parser for `kuku` (`kuku remote ...` & `kuku mcp ...`).
//!
//! Handles negative numeric values (`--dy -5`, `scroll 400 300 --dy -3`), IPv4/IPv6 `-L` forward
//! specs (`-L 8080:127.0.0.1:80`, `-L 127.0.0.1:8080:[::1]:80`, `-L [::1]:8080:localhost:3000`),
//! human duration suffixes (`120s`, `500ms`, `5m`, `2h`), and `scp`-style `remote:<path>` specs
//! without misparsing Windows drive letters (`C:\foo\bar`).

use std::net::IpAddr;

#[derive(Debug, Clone, PartialEq)]
pub enum TopCommand {
    Help,
    Version,
    Auth(AuthCommand),
    Remote(Box<RemoteCommand>),
    Mcp(McpCommand),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthCommand {
    Help,
    Login {
        token: Option<String>,
        name: Option<String>,
        email: Option<String>,
        password_stdin: bool,
        cloud_url: Option<String>,
        allow_mcp: bool,
        controller_only: bool,
        agent_only: bool,
        status: bool,
        json: bool,
    },
    Logout {
        controller_only: bool,
        json: bool,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum McpCommand {
    Help,
    Stdio,
    Status { json: bool },
    Config { prefer_http: bool },
}

#[derive(Debug, Clone, PartialEq)]
pub struct ForwardSpec {
    pub bind_ip: String,
    pub local_port: u16,
    pub remote_host: String,
    pub remote_port: u16,
    pub socks5: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CopyEndpoint {
    Local(String),
    Remote(String),
}

#[derive(Debug, Clone, PartialEq)]
pub enum TunnelSubcommand {
    Open {
        host_id: Option<String>,
        spec: ForwardSpec,
        label: Option<String>,
        ttl_secs: Option<u64>,
        json: bool,
    },
    List {
        host_id: Option<String>,
        json: bool,
    },
    Close {
        host_id: Option<String>,
        tunnel_id: Option<String>,
        all: bool,
        json: bool,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum RemoteCommand {
    Help,
    Devices {
        json: bool,
    },
    Connect {
        host_id_or_addr: String,
        mode: Option<String>,
        ttl_ms: Option<u64>,
        fallback_mode: Option<String>,
        wait_pin: bool,
        json: bool,
    },
    Disconnect {
        host_id: Option<String>,
        json: bool,
    },
    Mode {
        mode: String,
        host_id: Option<String>,
        ttl_ms: Option<u64>,
        fallback_mode: Option<String>,
        json: bool,
    },
    Exec {
        host_id: Option<String>,
        cwd: Option<String>,
        shell: Option<String>,
        pwsh_file: Option<String>,
        read_stdin: bool,
        env: Vec<(String, String)>,
        timeout_ms: Option<u64>,
        lease_mode: Option<String>,
        json: bool,
        command: Option<String>,
        args: Vec<String>,
    },
    Cp {
        host_id: Option<String>,
        lease_mode: Option<String>,
        recursive: bool,
        src: CopyEndpoint,
        dst: CopyEndpoint,
        json: bool,
    },
    Ls {
        host_id: Option<String>,
        path: Option<String>,
        json: bool,
    },
    Snap {
        host_id: Option<String>,
        output: Option<String>,
        rect: Option<[u32; 4]>,
        parent_token: Option<String>,
        max_edge: Option<u32>,
        json: bool,
    },
    Click {
        host_id: Option<String>,
        x: f64,
        y: f64,
        button: String,
        double: bool,
        coord_space: String,
        after_snap: Option<String>,
        observe_ms: Option<u64>,
        snapshot_token: Option<String>,
        json: bool,
    },
    Drag {
        host_id: Option<String>,
        x1: f64,
        y1: f64,
        x2: f64,
        y2: f64,
        duration_ms: u64,
        coord_space: String,
        after_snap: Option<String>,
        observe_ms: Option<u64>,
        snapshot_token: Option<String>,
        json: bool,
    },
    Scroll {
        host_id: Option<String>,
        x: f64,
        y: f64,
        dx: f64,
        dy: f64,
        unit: String,
        coord_space: String,
        after_snap: Option<String>,
        observe_ms: Option<u64>,
        snapshot_token: Option<String>,
        json: bool,
    },
    Key {
        host_id: Option<String>,
        chord: String,
        modifiers: Vec<String>,
        after_snap: Option<String>,
        observe_ms: Option<u64>,
         json: bool,
    },
    Type {
        host_id: Option<String>,
        text: String,
        paste: bool,
        crlf: bool,
        sync_delay_ms: Option<u64>,
        restore_clipboard: bool,
        enter: bool,
        after_snap: Option<String>,
        observe_ms: Option<u64>,
        json: bool,
    },
    Sys {
        host_id: Option<String>,
        action: String,
        json: bool,
    },
    Forward {
        host_id: Option<String>,
        specs: Vec<ForwardSpec>,
    },
    Tunnel(TunnelSubcommand),
}

pub fn help_banner() -> String {
    format!(
        "kuku {} — Official Zero-GUI CLI & MCP Bridge for KuKu Remote\n\n\
USAGE:\n  \
  kuku login [--token <kkenr_...>] [--name <name>] [--email <email>] [--allow-mcp]\n  \
  kuku enroll <kkenr_...> [--name <name>] [--allow-mcp]\n  \
  kuku logout\n  \
  kuku remote <subcommand> [options]\n  \
  kuku mcp <stdio|status|config>\n\n\
AUTH & DEVICE PAIRING:\n  \
  kuku login                   Render a terminal QR code to scan with your phone/PC & go online\n  \
  kuku login --token <TOKEN>   One-click zero-QR enrollment using a client-generated token\n  \
  kuku login --status [--json] Show current bound KuKu Cloud account & local agent status\n\n\
REMOTE SUBCOMMANDS:\n  \
  devices [--json]\n  \
  connect <host_id_or_addr> [--mode view|background|operate] [--ttl 120s] [--wait-pin]\n  \
  disconnect [<host_id>]\n  \
  mode <view|background|operate> [--host <id>] [--ttl 120s] [--fallback view|background]\n  \
  exec [--host <id>] [--cwd <dir>] [--shell <sh>] [--pwsh-file <path.ps1>] [--stdin]\n       \
       [--env K=V] [--timeout 60s] [--lease background] [--json] [--] <cmd> [args...]\n  \
  cp [--host <id>] [--lease background] [-r] <src> <dst>   (use remote:<path> for remote side)\n  \
  ls [--host <id>] [<remote_path>] [--json]\n  \
  snap [--host <id>] [-o /tmp/snap.png] [--rect x,y,w,h] [--max-edge 2560] [--json]\n  \
  click <x> <y> [--host <id>] [--right|--middle|--double] [--coord-space snapshot|monitor]\n        \
        [--after-snap <path>] [--observe-ms 350]\n  \
  drag <x1> <y1> <x2> <y2> [--host <id>] [--duration-ms 250] [--coord-space snapshot|monitor]\n  \
  scroll <x> <y> [--host <id>] [--dx 0] [--dy -5] [--pixels|--ticks] [--coord-space snapshot|monitor]\n  \
  key <chord> [--host <id>] [--modifiers ctrl,shift] [--after-snap <path>]\n  \
  type <text> [--host <id>] [--paste] [--crlf] [--sync-delay-ms 150] [--restore-clipboard] [--enter]\n  \
  sys <sleep|hibernate|lock|home|back|recents|ctrl_alt_del> [--host <id>]\n  \
  forward [--host <id>] (-L [bind_ip:]<local_port>:<remote_host>:<remote_port> | -D [bind_ip:]<local_port> | --socks5 [[bind_ip:]<local_port>]) ...\n  \
  tunnel <open|list|close> [options]   (open supports -L ... or -D/--socks5 [[bind_ip:]<local_port>])\n\n\
MCP SUBCOMMANDS:\n  \
  kuku mcp stdio               Run fail-closed JSON-RPC 2.0 MCP stdio server/proxy\n  \
  kuku mcp status [--json]     Probe live GUI MCP gateway & local data directory status\n  \
  kuku mcp config [--http]     Print ready-to-paste mcpServers JSON configuration",
        kuku_proto::app_display_version()
    )
}

/// Parses a human duration string (`"120s"`, `"500ms"`, `"5m"`, `"2h"`, or bare integer ms/s).
/// When `bare_unit_is_secs` is true, bare numbers like `"60"` mean `60_000 ms`; otherwise `60 ms`.
pub fn parse_duration_ms(raw: &str, bare_unit_is_secs: bool) -> Result<u64, String> {
    let s = raw.trim().to_ascii_lowercase();
    if s.is_empty() {
        return Err("duration must not be empty".into());
    }
    if let Some(num) = s.strip_suffix("ms") {
        let v = num
            .trim()
            .parse::<f64>()
            .map_err(|_| format!("invalid millisecond duration '{raw}'"))?;
        if !v.is_finite() || v < 0.0 {
            return Err(format!("duration must be non-negative: '{raw}'"));
        }
        return Ok(v.round() as u64);
    }
    if let Some(num) = s.strip_suffix('s') {
        let v = num
            .trim()
            .parse::<f64>()
            .map_err(|_| format!("invalid seconds duration '{raw}'"))?;
        if !v.is_finite() || v < 0.0 {
            return Err(format!("duration must be non-negative: '{raw}'"));
        }
        return Ok((v * 1_000.0).round() as u64);
    }
    if let Some(num) = s.strip_suffix('m') {
        let v = num
            .trim()
            .parse::<f64>()
            .map_err(|_| format!("invalid minutes duration '{raw}'"))?;
        if !v.is_finite() || v < 0.0 {
            return Err(format!("duration must be non-negative: '{raw}'"));
        }
        return Ok((v * 60_000.0).round() as u64);
    }
    if let Some(num) = s.strip_suffix('h') {
        let v = num
            .trim()
            .parse::<f64>()
            .map_err(|_| format!("invalid hours duration '{raw}'"))?;
        if !v.is_finite() || v < 0.0 {
            return Err(format!("duration must be non-negative: '{raw}'"));
        }
        return Ok((v * 3_600_000.0).round() as u64);
    }
    let v = s
        .parse::<u64>()
        .map_err(|_| format!("invalid duration '{raw}' (examples: 500ms, 30s, 5m)"))?;
    Ok(if bare_unit_is_secs {
        v.saturating_mul(1_000)
    } else {
        v
    })
}

/// Parses `remote:<path>` (or `@remote:<path>`) vs local path (preserving Windows `C:\...` paths!).
pub fn parse_copy_endpoint(raw: &str) -> Result<CopyEndpoint, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("copy path argument must not be empty".into());
    }
    if let Some(rest) = trimmed
        .strip_prefix("remote:")
        .or_else(|| trimmed.strip_prefix("@remote:"))
    {
        let r = if rest.is_empty() { "." } else { rest };
        return Ok(CopyEndpoint::Remote(r.to_owned()));
    }
    Ok(CopyEndpoint::Local(trimmed.to_owned()))
}

fn parse_loopback_bind_ip(raw: &str, context_spec: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok("127.0.0.1".to_owned());
    }
    let clean = trimmed
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(trimmed);
    if clean.eq_ignore_ascii_case("localhost") {
        return Ok("127.0.0.1".to_owned());
    }
    let ip = clean
        .parse::<IpAddr>()
        .map_err(|_| format!("invalid bind_ip '{raw}' in '{context_spec}'"))?;
    if !ip.is_loopback() {
        return Err(format!(
            "INVALID_ARGUMENT: non-loopback bind_ip '{raw}' in '{context_spec}' is forbidden; use a loopback address (127.0.0.1, ::1, or localhost)"
        ));
    }
    Ok(ip.to_string())
}

fn split_colon_outside_brackets(trimmed: &str) -> Vec<String> {
    let mut parts: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut in_brackets = false;
    for ch in trimmed.chars() {
        match ch {
            '[' => {
                in_brackets = true;
                cur.push(ch);
            }
            ']' => {
                in_brackets = false;
                cur.push(ch);
            }
            ':' if !in_brackets => {
                parts.push(std::mem::take(&mut cur));
            }
            _ => cur.push(ch),
        }
    }
    parts.push(cur);
    parts
}

/// Parses `-L [bind_ip:]<local_port>:<remote_host>:<remote_port>` supporting bracketed IPv6
/// addresses such as `[::1]:8080:[::1]:80` or `8080:127.0.0.1:3000`.
pub fn parse_forward_spec(raw: &str) -> Result<ForwardSpec, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("empty -L port-forward specification".into());
    }

    let parts = split_colon_outside_brackets(trimmed);

    let (bind_ip_raw, lp_str, rh_raw, rp_str) = match parts.as_slice() {
        [lp, rh, rp] => ("127.0.0.1", lp.as_str(), rh.as_str(), rp.as_str()),
        [bip, lp, rh, rp] => (
            if bip.trim().is_empty() {
                "127.0.0.1"
            } else {
                bip.trim()
            },
            lp.as_str(),
            rh.as_str(),
            rp.as_str(),
        ),
        _ => {
            return Err(format!(
                "invalid -L spec '{raw}'; expected [bind_ip:]<local_port>:<remote_host>:<remote_port>"
            ));
        }
    };

    let bind_ip = parse_loopback_bind_ip(bind_ip_raw, raw)?;

    let local_port = lp_str
        .trim()
        .parse::<u16>()
        .map_err(|_| format!("invalid local_port '{lp_str}' in -L spec '{raw}'"))?;
    let remote_port = rp_str
        .trim()
        .parse::<u16>()
        .ok()
        .filter(|&p| p > 0)
        .ok_or_else(|| format!("remote_port '{rp_str}' must be 1..=65535 in -L spec '{raw}'"))?;
    let clean_rh = rh_raw
        .trim()
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or_else(|| rh_raw.trim());
    if clean_rh.is_empty() {
        return Err(format!("remote_host must not be empty in -L spec '{raw}'"));
    }

    Ok(ForwardSpec {
        bind_ip,
        local_port,
        remote_host: clean_rh.to_owned(),
        remote_port,
        socks5: false,
    })
}

/// Parses `-D [bind_ip:]<local_port>` / `--socks5 [bind_ip:]<local_port>` supporting bracketed
/// IPv6 loopback addresses such as `[::1]:1080`, `127.0.0.1:1080`, or bare `1080`.
pub fn parse_socks5_spec(raw: &str) -> Result<ForwardSpec, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("empty -D/--socks5 dynamic proxy specification".into());
    }
    let parts = split_colon_outside_brackets(trimmed);
    let (bind_ip_raw, lp_str) = match parts.as_slice() {
        [lp] => ("127.0.0.1", lp.as_str()),
        [bip, lp] => (
            if bip.trim().is_empty() {
                "127.0.0.1"
            } else {
                bip.trim()
            },
            lp.as_str(),
        ),
        _ => {
            return Err(format!(
                "invalid -D/--socks5 spec '{raw}'; expected [bind_ip:]<local_port>"
            ));
        }
    };
    let bind_ip = parse_loopback_bind_ip(bind_ip_raw, raw)?;
    let local_port = lp_str
        .trim()
        .parse::<u16>()
        .map_err(|_| format!("invalid local_port '{lp_str}' in -D/--socks5 spec '{raw}'"))?;
    Ok(ForwardSpec {
        bind_ip,
        local_port,
        remote_host: "socks5-dynamic".to_owned(),
        remote_port: 0,
        socks5: true,
    })
}

pub fn parse_rect_arg(raw: &str) -> Result<[u32; 4], String> {
    let nums: Vec<&str> = raw.split(',').map(str::trim).collect();
    if nums.len() != 4 {
        return Err(format!(
            "invalid --rect '{raw}'; expected 'x,y,width,height'"
        ));
    }
    let x = nums[0]
        .parse::<u32>()
        .map_err(|_| format!("invalid rect.x '{}' in '{raw}'", nums[0]))?;
    let y = nums[1]
        .parse::<u32>()
        .map_err(|_| format!("invalid rect.y '{}' in '{raw}'", nums[1]))?;
    let w = nums[2]
        .parse::<u32>()
        .ok()
        .filter(|&v| v > 0)
        .ok_or_else(|| format!("rect.width '{}' must be > 0 in '{raw}'", nums[2]))?;
    let h = nums[3]
        .parse::<u32>()
        .ok()
        .filter(|&v| v > 0)
        .ok_or_else(|| format!("rect.height '{}' must be > 0 in '{raw}'", nums[3]))?;
    Ok([x, y, w, h])
}

fn next_val(args: &[String], i: &mut usize, flag: &str) -> Result<String, String> {
    if let Some((_, inline)) = args[*i].split_once('=') {
        return Ok(inline.to_owned());
    }
    *i += 1;
    args.get(*i)
        .cloned()
        .ok_or_else(|| format!("missing value after '{flag}'"))
}

fn flag_name(arg: &str) -> &str {
    arg.split_once('=').map(|(k, _)| k).unwrap_or(arg)
}

fn looks_like_negative_number(arg: &str) -> bool {
    arg.starts_with('-')
        && arg.len() > 1
        && arg[1..]
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_digit() || c == '.')
}

pub fn parse_cli_args(args: &[String]) -> Result<TopCommand, String> {
    if args.is_empty() {
        return Ok(TopCommand::Help);
    }
    match args[0].as_str() {
        "-h" | "--help" | "help" => Ok(TopCommand::Help),
        "-V" | "--version" | "version" => Ok(TopCommand::Version),
        "--mcp" => Ok(TopCommand::Mcp(McpCommand::Stdio)),
        "login" | "bind" => parse_auth_login_args(&args[1..], false).map(TopCommand::Auth),
        "enroll" => parse_auth_login_args(&args[1..], true).map(TopCommand::Auth),
        "logout" => parse_auth_logout_args(&args[1..]).map(TopCommand::Auth),
        "auth" => parse_auth_subcommand(&args[1..]).map(TopCommand::Auth),
        "mcp" => parse_mcp_subcommand(&args[1..]).map(TopCommand::Mcp),
        "remote" => parse_remote_subcommand(&args[1..]).map(|c| TopCommand::Remote(Box::new(c))),
        other => Err(format!(
            "unknown top-level command '{other}'; run 'kuku --help' (expected 'login', 'enroll', 'remote', or 'mcp')"
        )),
    }
}

fn parse_auth_subcommand(args: &[String]) -> Result<AuthCommand, String> {
    if args.is_empty() {
        return parse_auth_login_args(&[], false);
    }
    match args[0].as_str() {
        "-h" | "--help" | "help" => Ok(AuthCommand::Help),
        "login" | "bind" => parse_auth_login_args(&args[1..], false),
        "enroll" => parse_auth_login_args(&args[1..], true),
        "status" => Ok(AuthCommand::Login {
            token: None,
            name: None,
            email: None,
            password_stdin: false,
            cloud_url: None,
            allow_mcp: false,
            controller_only: false,
            agent_only: false,
            status: true,
            json: args[1..].iter().any(|a| a == "--json"),
        }),
        "logout" => parse_auth_logout_args(&args[1..]),
        _ => parse_auth_login_args(args, false),
    }
}

fn parse_auth_logout_args(args: &[String]) -> Result<AuthCommand, String> {
    let mut controller_only = false;
    let mut json = false;
    for a in args {
        match a.as_str() {
            "--controller" | "--controller-only" => controller_only = true,
            "--json" => json = true,
            "-h" | "--help" => return Ok(AuthCommand::Help),
            other => return Err(format!("unknown option '{other}' for 'kuku logout'")),
        }
    }
    Ok(AuthCommand::Logout {
        controller_only,
        json,
    })
}

fn parse_auth_login_args(args: &[String], require_token: bool) -> Result<AuthCommand, String> {
    let mut token = None;
    let mut name = None;
    let mut email = None;
    let mut password_stdin = false;
    let mut cloud_url = None;
    let mut allow_mcp = false;
    let mut controller_only = false;
    let mut agent_only = false;
    let mut status = false;
    let mut json = false;
    let mut i = 0usize;
    while i < args.len() {
        match flag_name(&args[i]) {
            "-h" | "--help" => return Ok(AuthCommand::Help),
            "--token" | "--enroll" => token = Some(next_val(args, &mut i, "--token")?),
            "--name" => name = Some(next_val(args, &mut i, "--name")?),
            "--email" => email = Some(next_val(args, &mut i, "--email")?),
            "--password-stdin" => password_stdin = true,
            "--cloud-url" => cloud_url = Some(next_val(args, &mut i, "--cloud-url")?),
            "--allow-mcp" => allow_mcp = true,
            "--controller" | "--controller-only" => controller_only = true,
            "--agent" | "--server" => agent_only = true,
            "--status" => status = true,
            "--json" => json = true,
            other if other.starts_with('-') => {
                return Err(format!("unknown option '{other}' for 'kuku login'"));
            }
            pos if token.is_none() && (require_token || pos.starts_with("kkenr_")) => {
                token = Some(pos.to_owned());
            }
            pos => {
                return Err(format!(
                    "unexpected argument '{pos}' for 'kuku login' (use --token <kkenr_...> or --name <name>)"
                ));
            }
        }
        i += 1;
    }
    if require_token && token.as_deref().map(str::trim).unwrap_or("").is_empty() {
        return Err("usage: kuku enroll <kkenr_...> [--name <name>] [--allow-mcp]".into());
    }
    Ok(AuthCommand::Login {
        token,
        name,
        email,
        password_stdin,
        cloud_url,
        allow_mcp,
        controller_only,
        agent_only,
        status,
        json,
    })
}

fn parse_mcp_subcommand(args: &[String]) -> Result<McpCommand, String> {
    if args.is_empty() {
        return Ok(McpCommand::Stdio);
    }
    match args[0].as_str() {
        "-h" | "--help" | "help" => Ok(McpCommand::Help),
        "stdio" => Ok(McpCommand::Stdio),
        "status" => {
            let mut json = false;
            for a in &args[1..] {
                match a.as_str() {
                    "--json" => json = true,
                    "-h" | "--help" => return Ok(McpCommand::Help),
                    other => return Err(format!("unknown flag '{other}' for 'kuku mcp status'")),
                }
            }
            Ok(McpCommand::Status { json })
        }
        "config" => {
            let mut prefer_http = false;
            for a in &args[1..] {
                match a.as_str() {
                    "--http" => prefer_http = true,
                    "--stdio" => prefer_http = false,
                    "-h" | "--help" => return Ok(McpCommand::Help),
                    other => return Err(format!("unknown flag '{other}' for 'kuku mcp config'")),
                }
            }
            Ok(McpCommand::Config { prefer_http })
        }
        other => Err(format!(
            "unknown mcp subcommand '{other}'; expected stdio|status|config"
        )),
    }
}

fn parse_remote_subcommand(args: &[String]) -> Result<RemoteCommand, String> {
    if args.is_empty() {
        return Ok(RemoteCommand::Help);
    }
    let sub = args[0].as_str();
    let rest = &args[1..];
    match sub {
        "-h" | "--help" | "help" => Ok(RemoteCommand::Help),
        "devices" | "list" => {
            let mut json = false;
            for a in rest {
                match a.as_str() {
                    "--json" => json = true,
                    "-h" | "--help" => return Ok(RemoteCommand::Help),
                    other => return Err(format!("unknown option '{other}' for 'kuku remote devices'")),
                }
            }
            Ok(RemoteCommand::Devices { json })
        }
        "connect" => {
            let mut host_id_or_addr: Option<String> = None;
            let mut mode: Option<String> = None;
            let mut ttl_ms: Option<u64> = None;
            let mut fallback_mode: Option<String> = None;
            let mut wait_pin = false;
            let mut json = false;
            let mut i = 0;
            while i < rest.len() {
                match flag_name(&rest[i]) {
                    "-h" | "--help" => return Ok(RemoteCommand::Help),
                    "--mode" => mode = Some(next_val(rest, &mut i, "--mode")?),
                    "--ttl" | "--ttl-ms" => {
                        let bare_secs = flag_name(&rest[i]) == "--ttl";
                        let v = next_val(rest, &mut i, "--ttl")?;
                        ttl_ms = Some(parse_duration_ms(&v, bare_secs)?);
                    }
                    "--fallback" | "--fallback-mode" => {
                        fallback_mode = Some(next_val(rest, &mut i, "--fallback")?);
                    }
                    "--wait-pin" => wait_pin = true,
                    "--json" => json = true,
                    "--host" => host_id_or_addr = Some(next_val(rest, &mut i, "--host")?),
                    other if other.starts_with('-') => {
                        return Err(format!("unknown option '{other}' for 'kuku remote connect'"));
                    }
                    pos => {
                        if host_id_or_addr.is_some() {
                            return Err(format!(
                                "unexpected extra argument '{pos}' for 'kuku remote connect'"
                            ));
                        }
                        host_id_or_addr = Some(pos.to_owned());
                    }
                }
                i += 1;
            }
            let host_id_or_addr = host_id_or_addr
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| "usage: kuku remote connect <host_id_or_addr> [--mode view|background|operate] [--ttl 120s] [--wait-pin]".to_owned())?;
            Ok(RemoteCommand::Connect {
                host_id_or_addr,
                mode,
                ttl_ms,
                fallback_mode,
                wait_pin,
                json,
            })
        }
        "disconnect" => {
            let mut host_id: Option<String> = None;
            let mut json = false;
            let mut i = 0;
            while i < rest.len() {
                match flag_name(&rest[i]) {
                    "-h" | "--help" => return Ok(RemoteCommand::Help),
                    "--host" => host_id = Some(next_val(rest, &mut i, "--host")?),
                    "--json" => json = true,
                    other if other.starts_with('-') => {
                        return Err(format!("unknown option '{other}' for 'kuku remote disconnect'"));
                    }
                    pos => host_id = Some(pos.to_owned()),
                }
                i += 1;
            }
            Ok(RemoteCommand::Disconnect { host_id, json })
        }
        "mode" => {
            let mut mode_val: Option<String> = None;
            let mut host_id: Option<String> = None;
            let mut ttl_ms: Option<u64> = None;
            let mut fallback_mode: Option<String> = None;
            let mut json = false;
            let mut i = 0;
            while i < rest.len() {
                match flag_name(&rest[i]) {
                    "-h" | "--help" => return Ok(RemoteCommand::Help),
                    "--host" => host_id = Some(next_val(rest, &mut i, "--host")?),
                    "--ttl" | "--ttl-ms" => {
                        let bare_secs = flag_name(&rest[i]) == "--ttl";
                        let v = next_val(rest, &mut i, "--ttl")?;
                        ttl_ms = Some(parse_duration_ms(&v, bare_secs)?);
                    }
                    "--fallback" | "--fallback-mode" => {
                        fallback_mode = Some(next_val(rest, &mut i, "--fallback")?);
                    }
                    "--json" => json = true,
                    other if other.starts_with('-') => {
                        return Err(format!("unknown option '{other}' for 'kuku remote mode'"));
                    }
                    pos => {
                        if mode_val.is_some() {
                            return Err(format!("unexpected extra argument '{pos}' for 'kuku remote mode'"));
                        }
                        mode_val = Some(pos.to_owned());
                    }
                }
                i += 1;
            }
            let mode = mode_val.ok_or_else(|| {
                "usage: kuku remote mode <view|background|operate> [--host <id>] [--ttl 120s]".to_owned()
            })?;
            Ok(RemoteCommand::Mode {
                mode,
                host_id,
                ttl_ms,
                fallback_mode,
                json,
            })
        }
        "exec" => {
            let mut host_id = None;
            let mut cwd = None;
            let mut shell = None;
            let mut pwsh_file = None;
            let mut read_stdin = false;
            let mut env = Vec::new();
            let mut timeout_ms = None;
            let mut lease_mode = None;
            let mut json = false;
            let mut command: Option<String> = None;
            let mut cmd_args: Vec<String> = Vec::new();
            let mut i = 0;
            while i < rest.len() {
                if rest[i] == "--" {
                    for item in &rest[i + 1..] {
                        if command.is_none() {
                            command = Some(item.clone());
                        } else {
                            cmd_args.push(item.clone());
                        }
                    }
                    break;
                }
                if command.is_some() {
                    // Everything after the command binary belongs to the remote command argv!
                    cmd_args.push(rest[i].clone());
                    i += 1;
                    continue;
                }
                match flag_name(&rest[i]) {
                    "-h" | "--help" => return Ok(RemoteCommand::Help),
                    "--host" => host_id = Some(next_val(rest, &mut i, "--host")?),
                    "--cwd" => cwd = Some(next_val(rest, &mut i, "--cwd")?),
                    "--shell" => shell = Some(next_val(rest, &mut i, "--shell")?),
                    "--pwsh-file" => pwsh_file = Some(next_val(rest, &mut i, "--pwsh-file")?),
                    "--stdin" => read_stdin = true,
                    "--env" | "-e" => {
                        let kv = next_val(rest, &mut i, "--env")?;
                        let (k, v) = kv
                            .split_once('=')
                            .ok_or_else(|| format!("--env expects KEY=VALUE, got '{kv}'"))?;
                        if k.trim().is_empty() {
                            return Err(format!("invalid empty variable name in --env '{kv}'"));
                        }
                        env.push((k.trim().to_owned(), v.to_owned()));
                    }
                    "--timeout" | "--timeout-ms" => {
                        let bare_secs = flag_name(&rest[i]) == "--timeout";
                        let v = next_val(rest, &mut i, "--timeout")?;
                        timeout_ms = Some(parse_duration_ms(&v, bare_secs)?);
                    }
                    "--lease" | "--lease-mode" => {
                        lease_mode = Some(next_val(rest, &mut i, "--lease")?);
                    }
                    "--json" => json = true,
                    other if other.starts_with('-') => {
                        return Err(format!("unknown option '{other}' for 'kuku remote exec'"));
                    }
                    pos => {
                        command = Some(pos.to_owned());
                    }
                }
                i += 1;
            }
            if command.is_none() && pwsh_file.is_none() {
                return Err(
                    "kuku remote exec requires a command or --pwsh-file <path.ps1>".to_owned(),
                );
            }
            Ok(RemoteCommand::Exec {
                host_id,
                cwd,
                shell,
                pwsh_file,
                read_stdin,
                env,
                timeout_ms,
                lease_mode,
                json,
                command,
                args: cmd_args,
            })
        }
        "cp" => {
            let mut host_id = None;
            let mut lease_mode = None;
            let mut recursive = false;
            let mut json = false;
            let mut positionals: Vec<String> = Vec::new();
            let mut i = 0;
            while i < rest.len() {
                match flag_name(&rest[i]) {
                    "-h" | "--help" => return Ok(RemoteCommand::Help),
                    "--host" => host_id = Some(next_val(rest, &mut i, "--host")?),
                    "--lease" | "--lease-mode" => {
                        lease_mode = Some(next_val(rest, &mut i, "--lease")?);
                    }
                    "-r" | "-R" | "--recursive" => recursive = true,
                    "--json" => json = true,
                    "--" => {
                        positionals.extend_from_slice(&rest[i + 1..]);
                        break;
                    }
                    other if other.starts_with('-') => {
                        return Err(format!("unknown option '{other}' for 'kuku remote cp'"));
                    }
                    pos => positionals.push(pos.to_owned()),
                }
                i += 1;
            }
            if positionals.len() != 2 {
                return Err(
                    "usage: kuku remote cp [--host <id>] [--lease background] [-r] <src> <dst> (prefix remote side with 'remote:')".to_owned(),
                );
            }
            let src = parse_copy_endpoint(&positionals[0])?;
            let dst = parse_copy_endpoint(&positionals[1])?;
            match (&src, &dst) {
                (CopyEndpoint::Local(_), CopyEndpoint::Local(_)) => {
                    return Err(
                        "either <src> or <dst> must be prefixed with 'remote:' (e.g. remote:~/app.tar.gz)".to_owned(),
                    );
                }
                (CopyEndpoint::Remote(_), CopyEndpoint::Remote(_)) => {
                    return Err(
                        "cannot copy remote-to-remote directly; one endpoint must be local".to_owned(),
                    );
                }
                _ => {}
            }
            Ok(RemoteCommand::Cp {
                host_id,
                lease_mode,
                recursive,
                src,
                dst,
                json,
            })
        }
        "ls" => {
            let mut host_id = None;
            let mut path = None;
            let mut json = false;
            let mut i = 0;
            while i < rest.len() {
                match flag_name(&rest[i]) {
                    "-h" | "--help" => return Ok(RemoteCommand::Help),
                    "--host" => host_id = Some(next_val(rest, &mut i, "--host")?),
                    "--json" => json = true,
                    other if other.starts_with('-') => {
                        return Err(format!("unknown option '{other}' for 'kuku remote ls'"));
                    }
                    pos => {
                        let cleaned = pos.strip_prefix("remote:").unwrap_or(pos);
                        path = Some(cleaned.to_owned());
                    }
                }
                i += 1;
            }
            Ok(RemoteCommand::Ls {
                host_id,
                path,
                json,
            })
        }
        "snap" | "screenshot" => {
            let mut host_id = None;
            let mut output = None;
            let mut rect = None;
            let mut parent_token = None;
            let mut max_edge = None;
            let mut json = false;
            let mut i = 0;
            while i < rest.len() {
                match flag_name(&rest[i]) {
                    "-h" | "--help" => return Ok(RemoteCommand::Help),
                    "--host" => host_id = Some(next_val(rest, &mut i, "--host")?),
                    "-o" | "--output" => output = Some(next_val(rest, &mut i, "-o")?),
                    "--rect" => {
                        let v = next_val(rest, &mut i, "--rect")?;
                        rect = Some(parse_rect_arg(&v)?);
                    }
                    "--parent-token" => {
                        parent_token = Some(next_val(rest, &mut i, "--parent-token")?);
                    }
                    "--max-edge" => {
                        let v = next_val(rest, &mut i, "--max-edge")?;
                        max_edge = Some(
                            v.parse::<u32>()
                                .map_err(|_| format!("invalid --max-edge '{v}'"))?,
                        );
                    }
                    "--json" => json = true,
                    other => return Err(format!("unknown option '{other}' for 'kuku remote snap'")),
                }
                i += 1;
            }
            Ok(RemoteCommand::Snap {
                host_id,
                output,
                rect,
                parent_token,
                max_edge,
                json,
            })
        }
        "click" => {
            let mut host_id = None;
            let mut button = "left".to_owned();
            let mut double = false;
            let mut coord_space = "snapshot".to_owned();
            let mut after_snap = None;
            let mut observe_ms = None;
            let mut snapshot_token = None;
            let mut json = false;
            let mut coords: Vec<f64> = Vec::new();
            let mut i = 0;
            while i < rest.len() {
                if looks_like_negative_number(&rest[i]) {
                    coords.push(
                        rest[i]
                            .parse::<f64>()
                            .map_err(|_| format!("invalid coordinate '{}'", rest[i]))?,
                    );
                    i += 1;
                    continue;
                }
                match flag_name(&rest[i]) {
                    "-h" | "--help" => return Ok(RemoteCommand::Help),
                    "--host" => host_id = Some(next_val(rest, &mut i, "--host")?),
                    "--right" => button = "right".to_owned(),
                    "--middle" => button = "middle".to_owned(),
                    "--left" => button = "left".to_owned(),
                    "--double" => double = true,
                    "--coord-space" => coord_space = next_val(rest, &mut i, "--coord-space")?,
                    "--after-snap" => after_snap = Some(next_val(rest, &mut i, "--after-snap")?),
                    "--observe-ms" => {
                        let v = next_val(rest, &mut i, "--observe-ms")?;
                        observe_ms = Some(parse_duration_ms(&v, false)?);
                    }
                    "--token" | "--snapshot-token" => {
                        snapshot_token = Some(next_val(rest, &mut i, "--token")?);
                    }
                    "--json" => json = true,
                    other if other.starts_with('-') => {
                        return Err(format!("unknown option '{other}' for 'kuku remote click'"));
                    }
                    pos => {
                        coords.push(
                            pos.parse::<f64>()
                                .map_err(|_| format!("invalid coordinate '{pos}'"))?,
                        );
                    }
                }
                i += 1;
            }
            if coords.len() != 2 {
                return Err("usage: kuku remote click <x> <y> [options]".to_owned());
            }
            Ok(RemoteCommand::Click {
                host_id,
                x: coords[0],
                y: coords[1],
                button,
                double,
                coord_space,
                after_snap,
                observe_ms,
                snapshot_token,
                json,
            })
        }
        "drag" => {
            let mut host_id = None;
            let mut duration_ms = 250u64;
            let mut coord_space = "snapshot".to_owned();
            let mut after_snap = None;
            let mut observe_ms = None;
            let mut snapshot_token = None;
            let mut json = false;
            let mut coords: Vec<f64> = Vec::new();
            let mut i = 0;
            while i < rest.len() {
                if looks_like_negative_number(&rest[i]) {
                    coords.push(
                        rest[i]
                            .parse::<f64>()
                            .map_err(|_| format!("invalid coordinate '{}'", rest[i]))?,
                    );
                    i += 1;
                    continue;
                }
                match flag_name(&rest[i]) {
                    "-h" | "--help" => return Ok(RemoteCommand::Help),
                    "--host" => host_id = Some(next_val(rest, &mut i, "--host")?),
                    "--duration-ms" => {
                        let v = next_val(rest, &mut i, "--duration-ms")?;
                        duration_ms = parse_duration_ms(&v, false)?;
                    }
                    "--coord-space" => coord_space = next_val(rest, &mut i, "--coord-space")?,
                    "--after-snap" => after_snap = Some(next_val(rest, &mut i, "--after-snap")?),
                    "--observe-ms" => {
                        let v = next_val(rest, &mut i, "--observe-ms")?;
                        observe_ms = Some(parse_duration_ms(&v, false)?);
                    }
                    "--token" | "--snapshot-token" => {
                        snapshot_token = Some(next_val(rest, &mut i, "--token")?);
                    }
                    "--json" => json = true,
                    other if other.starts_with('-') => {
                        return Err(format!("unknown option '{other}' for 'kuku remote drag'"));
                    }
                    pos => {
                        coords.push(
                            pos.parse::<f64>()
                                .map_err(|_| format!("invalid coordinate '{pos}'"))?,
                        );
                    }
                }
                i += 1;
            }
            if coords.len() != 4 {
                return Err("usage: kuku remote drag <x1> <y1> <x2> <y2> [options]".to_owned());
            }
            Ok(RemoteCommand::Drag {
                host_id,
                x1: coords[0],
                y1: coords[1],
                x2: coords[2],
                y2: coords[3],
                duration_ms,
                coord_space,
                after_snap,
                observe_ms,
                snapshot_token,
                json,
            })
        }
        "scroll" => {
            let mut host_id = None;
            let mut dx = 0.0f64;
            let mut dy_opt: Option<f64> = None;
            let mut unit = "ticks".to_owned();
            let mut explicit_unit = false;
            let mut coord_space = "snapshot".to_owned();
            let mut after_snap = None;
            let mut observe_ms = None;
            let mut snapshot_token = None;
            let mut json = false;
            let mut coords: Vec<f64> = Vec::new();
            let mut i = 0;
            while i < rest.len() {
                if looks_like_negative_number(&rest[i]) {
                    coords.push(
                        rest[i]
                            .parse::<f64>()
                            .map_err(|_| format!("invalid coordinate '{}'", rest[i]))?,
                    );
                    i += 1;
                    continue;
                }
                match flag_name(&rest[i]) {
                    "-h" | "--help" => return Ok(RemoteCommand::Help),
                    "--host" => host_id = Some(next_val(rest, &mut i, "--host")?),
                    "--dx" => {
                        let v = next_val(rest, &mut i, "--dx")?;
                        dx = v.parse::<f64>().map_err(|_| format!("invalid --dx '{v}'"))?;
                    }
                    "--dy" => {
                        let v = next_val(rest, &mut i, "--dy")?;
                        dy_opt = Some(v.parse::<f64>().map_err(|_| format!("invalid --dy '{v}'"))?);
                    }
                    "--pixels" => {
                        unit = "pixels".to_owned();
                        explicit_unit = true;
                    }
                    "--ticks" => {
                        unit = "ticks".to_owned();
                        explicit_unit = true;
                    }
                    "--coord-space" => coord_space = next_val(rest, &mut i, "--coord-space")?,
                    "--after-snap" => after_snap = Some(next_val(rest, &mut i, "--after-snap")?),
                    "--observe-ms" => {
                        let v = next_val(rest, &mut i, "--observe-ms")?;
                        observe_ms = Some(parse_duration_ms(&v, false)?);
                    }
                    "--token" | "--snapshot-token" => {
                        snapshot_token = Some(next_val(rest, &mut i, "--token")?);
                    }
                    "--json" => json = true,
                    other if other.starts_with('-') => {
                        return Err(format!("unknown option '{other}' for 'kuku remote scroll'"));
                    }
                    pos => {
                        coords.push(
                            pos.parse::<f64>()
                                .map_err(|_| format!("invalid coordinate '{pos}'"))?,
                        );
                    }
                }
                i += 1;
            }
            if coords.len() != 2 {
                return Err("usage: kuku remote scroll <x> <y> [--dx 0] [--dy -5] [--pixels|--ticks]".to_owned());
            }
            if !explicit_unit
                && let Some(d) = dy_opt
                && d.abs() >= 40.0
            {
                unit = "pixels".to_owned();
            }
            let dy = dy_opt.unwrap_or(if unit == "pixels" { -360.0 } else { -3.0 });
            Ok(RemoteCommand::Scroll {
                host_id,
                x: coords[0],
                y: coords[1],
                dx,
                dy,
                unit,
                coord_space,
                after_snap,
                observe_ms,
                snapshot_token,
                json,
            })
        }
        "key" => {
            let mut host_id = None;
            let mut chord: Option<String> = None;
            let mut modifiers: Vec<String> = Vec::new();
            let mut after_snap = None;
            let mut observe_ms = None;
            let mut json = false;
            let mut i = 0;
            while i < rest.len() {
                match flag_name(&rest[i]) {
                    "-h" | "--help" => return Ok(RemoteCommand::Help),
                    "--host" => host_id = Some(next_val(rest, &mut i, "--host")?),
                    "--modifiers" => {
                        let v = next_val(rest, &mut i, "--modifiers")?;
                        for m in v.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                            modifiers.push(m.to_owned());
                        }
                    }
                    "--after-snap" => after_snap = Some(next_val(rest, &mut i, "--after-snap")?),
                    "--observe-ms" => {
                        let v = next_val(rest, &mut i, "--observe-ms")?;
                        observe_ms = Some(parse_duration_ms(&v, false)?);
                    }
                    "--json" => json = true,
                    other if other.starts_with('-') => {
                        return Err(format!("unknown option '{other}' for 'kuku remote key'"));
                    }
                    pos => {
                        if chord.is_some() {
                            return Err(format!("unexpected extra argument '{pos}' for 'kuku remote key'"));
                        }
                        chord = Some(pos.to_owned());
                    }
                }
                i += 1;
            }
            let chord = chord.ok_or_else(|| {
                "usage: kuku remote key <chord> [--modifiers ctrl,shift] [--after-snap <path>]".to_owned()
            })?;
            Ok(RemoteCommand::Key {
                host_id,
                chord,
                modifiers,
                after_snap,
                observe_ms,
                json,
            })
        }
        "type" => {
            let mut host_id = None;
            let mut text_parts: Vec<String> = Vec::new();
            let mut paste = false;
            let mut crlf = false;
            let mut sync_delay_ms = None;
            let mut restore_clipboard = false;
            let mut enter = false;
            let mut after_snap = None;
            let mut observe_ms = None;
            let mut json = false;
            let mut i = 0;
            while i < rest.len() {
                if rest[i] == "--" {
                    text_parts.extend_from_slice(&rest[i + 1..]);
                    break;
                }
                match flag_name(&rest[i]) {
                    "-h" | "--help" => return Ok(RemoteCommand::Help),
                    "--host" => host_id = Some(next_val(rest, &mut i, "--host")?),
                    "--paste" => paste = true,
                    "--crlf" => {
                        crlf = true;
                        paste = true;
                    }
                    "--sync-delay-ms" => {
                        let v = next_val(rest, &mut i, "--sync-delay-ms")?;
                        sync_delay_ms = Some(parse_duration_ms(&v, false)?);
                        paste = true;
                    }
                    "--restore-clipboard" => {
                        restore_clipboard = true;
                        paste = true;
                    }
                    "--enter" => enter = true,
                    "--after-snap" => after_snap = Some(next_val(rest, &mut i, "--after-snap")?),
                    "--observe-ms" => {
                        let v = next_val(rest, &mut i, "--observe-ms")?;
                        observe_ms = Some(parse_duration_ms(&v, false)?);
                    }
                    "--json" => json = true,
                    other if other.starts_with('-') => {
                        return Err(format!("unknown option '{other}' for 'kuku remote type'"));
                    }
                    pos => text_parts.push(pos.to_owned()),
                }
                i += 1;
            }
            if text_parts.is_empty() {
                return Err("usage: kuku remote type <text> [--paste] [--crlf] [--enter]".to_owned());
            }
            Ok(RemoteCommand::Type {
                host_id,
                text: text_parts.join(" "),
                paste,
                crlf,
                sync_delay_ms,
                restore_clipboard,
                enter,
                after_snap,
                observe_ms,
                json,
            })
        }
        "sys" => {
            let mut host_id = None;
            let mut action: Option<String> = None;
            let mut json = false;
            let mut i = 0;
            while i < rest.len() {
                match flag_name(&rest[i]) {
                    "-h" | "--help" => return Ok(RemoteCommand::Help),
                    "--host" => host_id = Some(next_val(rest, &mut i, "--host")?),
                    "--json" => json = true,
                    other if other.starts_with('-') => {
                        return Err(format!("unknown option '{other}' for 'kuku remote sys'"));
                    }
                    pos => action = Some(pos.to_owned()),
                }
                i += 1;
            }
            let raw_act = action.ok_or_else(|| {
                "usage: kuku remote sys <sleep|hibernate|lock|home|back|recents|ctrl_alt_del> [--host <id>]".to_owned()
            })?;
            let normalized = match raw_act.trim().to_ascii_lowercase().as_str() {
                "lock" => "lock_screen".to_owned(),
                other => other.to_owned(),
            };
            Ok(RemoteCommand::Sys {
                host_id,
                action: normalized,
                json,
            })
        }
        "forward" => {
            let mut host_id = None;
            let mut specs = Vec::new();
            let mut i = 0;
            while i < rest.len() {
                if let Some(inline_spec) = rest[i].strip_prefix("-L")
                    && !inline_spec.is_empty()
                    && !inline_spec.starts_with('-')
                {
                    let clean = inline_spec.strip_prefix('=').unwrap_or(inline_spec);
                    specs.push(parse_forward_spec(clean)?);
                    i += 1;
                    continue;
                }
                if let Some(inline_spec) = rest[i].strip_prefix("-D")
                    && !inline_spec.is_empty()
                    && !inline_spec.starts_with('-')
                {
                    let clean = inline_spec.strip_prefix('=').unwrap_or(inline_spec);
                    specs.push(parse_socks5_spec(clean)?);
                    i += 1;
                    continue;
                }
                match flag_name(&rest[i]) {
                    "-h" | "--help" => return Ok(RemoteCommand::Help),
                    "--host" => host_id = Some(next_val(rest, &mut i, "--host")?),
                    "-L" | "--local-forward" => {
                        let v = next_val(rest, &mut i, "-L")?;
                        specs.push(parse_forward_spec(&v)?);
                    }
                    "-D" | "--dynamic" => {
                        let v = next_val(rest, &mut i, "-D")?;
                        specs.push(parse_socks5_spec(&v)?);
                    }
                    "--socks5" => {
                        if let Some((_, inline)) = rest[i].split_once('=') {
                            specs.push(parse_socks5_spec(inline)?);
                        } else if rest.get(i + 1).is_some_and(|next| !next.starts_with('-')) {
                            i += 1;
                            specs.push(parse_socks5_spec(&rest[i])?);
                        } else {
                            specs.push(ForwardSpec {
                                bind_ip: "127.0.0.1".to_owned(),
                                local_port: 0,
                                remote_host: "socks5-dynamic".to_owned(),
                                remote_port: 0,
                                socks5: true,
                            });
                        }
                    }
                    other if other.starts_with('-') => {
                        return Err(format!("unknown option '{other}' for 'kuku remote forward'"));
                    }
                    pos => specs.push(parse_forward_spec(pos)?),
                }
                i += 1;
            }
            if specs.is_empty() {
                return Err(
                    "usage: kuku remote forward [--host <id>] (-L [bind_ip:]<local_port>:<remote_host>:<remote_port> | -D [bind_ip:]<local_port> | --socks5 [[bind_ip:]<local_port>])".to_owned(),
                );
            }
            Ok(RemoteCommand::Forward { host_id, specs })
        }
        "tunnel" => parse_tunnel_subcommand(rest).map(RemoteCommand::Tunnel),
        other => Err(format!(
            "unknown remote subcommand '{other}'; run 'kuku --help'"
        )),
    }
}

fn parse_tunnel_subcommand(args: &[String]) -> Result<TunnelSubcommand, String> {
    if args.is_empty() {
        return Ok(TunnelSubcommand::List {
            host_id: None,
            json: false,
        });
    }
    let sub = args[0].as_str();
    let rest = &args[1..];
    match sub {
        "list" | "ls" => {
            let mut host_id = None;
            let mut json = false;
            let mut i = 0;
            while i < rest.len() {
                match flag_name(&rest[i]) {
                    "--host" => host_id = Some(next_val(rest, &mut i, "--host")?),
                    "--json" => json = true,
                    other => return Err(format!("unknown option '{other}' for 'kuku remote tunnel list'")),
                }
                i += 1;
            }
            Ok(TunnelSubcommand::List { host_id, json })
        }
        "open" => {
            let mut host_id = None;
            let mut spec_opt: Option<ForwardSpec> = None;
            let mut socks5_spec_opt: Option<ForwardSpec> = None;
            let mut socks5_flag = false;
            let mut bind_ip = "127.0.0.1".to_owned();
            let mut local_port: u16 = 0;
            let mut remote_host: Option<String> = None;
            let mut remote_port: Option<u16> = None;
            let mut label = None;
            let mut ttl_secs = None;
            let mut json = false;
            let mut i = 0;
            while i < rest.len() {
                if let Some(inline_spec) = rest[i].strip_prefix("-D")
                    && !inline_spec.is_empty()
                    && !inline_spec.starts_with('-')
                {
                    let clean = inline_spec.strip_prefix('=').unwrap_or(inline_spec);
                    socks5_spec_opt = Some(parse_socks5_spec(clean)?);
                    i += 1;
                    continue;
                }
                match flag_name(&rest[i]) {
                    "--host" => host_id = Some(next_val(rest, &mut i, "--host")?),
                    "-L" => {
                        let v = next_val(rest, &mut i, "-L")?;
                        spec_opt = Some(parse_forward_spec(&v)?);
                    }
                    "-D" | "--dynamic" => {
                        let v = next_val(rest, &mut i, "-D")?;
                        socks5_spec_opt = Some(parse_socks5_spec(&v)?);
                    }
                    "--socks5" => {
                        if let Some((_, inline)) = rest[i].split_once('=') {
                            socks5_spec_opt = Some(parse_socks5_spec(inline)?);
                        } else if rest.get(i + 1).is_some_and(|next| !next.starts_with('-')) {
                            i += 1;
                            socks5_spec_opt = Some(parse_socks5_spec(&rest[i])?);
                        } else {
                            socks5_flag = true;
                        }
                    }
                    "--bind-ip" => bind_ip = next_val(rest, &mut i, "--bind-ip")?,
                    "--local-port" => {
                        let v = next_val(rest, &mut i, "--local-port")?;
                        local_port = v.parse::<u16>().map_err(|_| format!("invalid --local-port '{v}'"))?;
                    }
                    "--remote-host" => remote_host = Some(next_val(rest, &mut i, "--remote-host")?),
                    "--remote-port" => {
                        let v = next_val(rest, &mut i, "--remote-port")?;
                        remote_port = Some(
                            v.parse::<u16>()
                                .ok()
                                .filter(|&p| p > 0)
                                .ok_or_else(|| format!("invalid --remote-port '{v}'"))?,
                        );
                    }
                    "--label" => label = Some(next_val(rest, &mut i, "--label")?),
                    "--ttl" | "--ttl-secs" => {
                        let v = next_val(rest, &mut i, "--ttl")?;
                        ttl_secs = Some(parse_duration_ms(&v, true)? / 1_000);
                    }
                    "--json" => json = true,
                    other if other.starts_with('-') => {
                        return Err(format!("unknown option '{other}' for 'kuku remote tunnel open'"));
                    }
                    pos => spec_opt = Some(parse_forward_spec(pos)?),
                }
                i += 1;
            }
            if (socks5_flag || socks5_spec_opt.is_some())
                && (spec_opt.is_some() || remote_host.is_some() || remote_port.is_some())
            {
                return Err(
                    "cannot combine -D/--socks5 with -L/--remote-host/--remote-port in 'kuku remote tunnel open'".to_owned(),
                );
            }
            let spec = if let Some(s) = socks5_spec_opt {
                s
            } else if socks5_flag {
                let checked_bind = parse_loopback_bind_ip(&bind_ip, "--bind-ip")?;
                ForwardSpec {
                    bind_ip: checked_bind,
                    local_port,
                    remote_host: "socks5-dynamic".to_owned(),
                    remote_port: 0,
                    socks5: true,
                }
            } else if let Some(s) = spec_opt {
                s
            } else if let (Some(rh), Some(rp)) = (remote_host, remote_port) {
                let checked_bind = parse_loopback_bind_ip(&bind_ip, "--bind-ip")?;
                ForwardSpec {
                    bind_ip: checked_bind,
                    local_port,
                    remote_host: rh,
                    remote_port: rp,
                    socks5: false,
                }
            } else {
                return Err(
                    "usage: kuku remote tunnel open [-L [bind_ip:]local_port:remote_host:remote_port | -D [bind_ip:]local_port | --socks5 | --remote-host H --remote-port P]".to_owned(),
                );
            };
            Ok(TunnelSubcommand::Open {
                host_id,
                spec,
                label,
                ttl_secs,
                json,
            })
        }
        "close" => {
            let mut host_id = None;
            let mut tunnel_id = None;
            let mut all = false;
            let mut json = false;
            let mut i = 0;
            while i < rest.len() {
                match flag_name(&rest[i]) {
                    "--host" => host_id = Some(next_val(rest, &mut i, "--host")?),
                    "--all" => all = true,
                    "--tunnel-id" => tunnel_id = Some(next_val(rest, &mut i, "--tunnel-id")?),
                    "--json" => json = true,
                    other if other.starts_with('-') => {
                        return Err(format!("unknown option '{other}' for 'kuku remote tunnel close'"));
                    }
                    pos => tunnel_id = Some(pos.to_owned()),
                }
                i += 1;
            }
            if tunnel_id.is_none() && !all {
                return Err("usage: kuku remote tunnel close <tunnel_id> | --all".to_owned());
            }
            Ok(TunnelSubcommand::Close {
                host_id,
                tunnel_id,
                all,
                json,
            })
        }
        other => Err(format!(
            "unknown tunnel subcommand '{other}'; expected open|list|close"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn cli_forward_and_socks5_specs_enforce_loopback_and_ipv6_parsing() {
        // Default bind IP -> 127.0.0.1
        let f1 = parse_forward_spec("8080:127.0.0.1:80").unwrap();
        assert_eq!(f1.bind_ip, "127.0.0.1");
        assert_eq!(f1.local_port, 8080);
        assert_eq!(f1.remote_host, "127.0.0.1");
        assert_eq!(f1.remote_port, 80);
        assert!(!f1.socks5);

        // Explicit IPv4 bind + bracketed IPv6 remote host
        let f2 = parse_forward_spec("127.0.0.1:8080:[::1]:80").unwrap();
        assert_eq!(f2.bind_ip, "127.0.0.1");
        assert_eq!(f2.remote_host, "::1");
        assert_eq!(f2.remote_port, 80);

        // Bracketed IPv6 loopback bind + hostname remote
        let f3 = parse_forward_spec("[::1]:9090:localhost:3000").unwrap();
        assert_eq!(f3.bind_ip, "::1");
        assert_eq!(f3.local_port, 9090);
        assert_eq!(f3.remote_host, "localhost");
        assert_eq!(f3.remote_port, 3000);

        // Non-loopback bind IP MUST be rejected (anti-exposure security boundary)
        assert!(parse_forward_spec("0.0.0.0:8080:127.0.0.1:80").is_err());
        assert!(parse_forward_spec("192.168.1.10:8080:127.0.0.1:80").is_err());
        assert!(parse_forward_spec("[::]:8080:127.0.0.1:80").is_err());
        // Remote port 0 rejected
        assert!(parse_forward_spec("8080:127.0.0.1:0").is_err());

        // SOCKS5 -D specs
        let s1 = parse_socks5_spec("1080").unwrap();
        assert!(s1.socks5);
        assert_eq!(s1.bind_ip, "127.0.0.1");
        assert_eq!(s1.local_port, 1080);
        let s2 = parse_socks5_spec("[::1]:1081").unwrap();
        assert!(s2.socks5);
        assert_eq!(s2.bind_ip, "::1");
        assert_eq!(s2.local_port, 1081);
        assert!(parse_socks5_spec("0.0.0.0:1080").is_err());

        // Combining -D and -L in tunnel open MUST fail
        assert!(
            parse_cli_args(&argv(&[
                "remote",
                "tunnel",
                "open",
                "-D",
                "1080",
                "-L",
                "8080:127.0.0.1:80"
            ]))
            .is_err()
        );
    }

    #[test]
    fn cli_copy_endpoint_distinguishes_windows_drive_letters_from_remote_prefix() {
        // Windows local paths MUST NOT be misparsed as remote!
        assert_eq!(
            parse_copy_endpoint(r"C:\Users\Admin\file.txt").unwrap(),
            CopyEndpoint::Local(r"C:\Users\Admin\file.txt".into())
        );
        assert_eq!(
            parse_copy_endpoint("D:/work/app.zip").unwrap(),
            CopyEndpoint::Local("D:/work/app.zip".into())
        );
        // Remote Windows path with explicit `remote:` prefix
        assert_eq!(
            parse_copy_endpoint(r"remote:C:\Users\Admin\file.txt").unwrap(),
            CopyEndpoint::Remote(r"C:\Users\Admin\file.txt".into())
        );
        assert_eq!(
            parse_copy_endpoint("remote:/tmp/out.log").unwrap(),
            CopyEndpoint::Remote("/tmp/out.log".into())
        );

        // `kuku remote cp` rejects local->local and remote->remote
        assert!(
            parse_cli_args(&argv(&["remote", "cp", r"C:\a.txt", r"D:\b.txt"])).is_err()
        );
        assert!(
            parse_cli_args(&argv(&["remote", "cp", "remote:/a", "remote:/b"])).is_err()
        );
        let ok_cp = parse_cli_args(&argv(&[
            "remote",
            "cp",
            "-r",
            r"C:\src\dir",
            "remote:/tmp/dir",
            "--json",
        ]))
        .unwrap();
        assert!(matches!(
            ok_cp,
            TopCommand::Remote(cmd) if matches!(
                *cmd,
                RemoteCommand::Cp {
                    recursive: true,
                    src: CopyEndpoint::Local(_),
                    dst: CopyEndpoint::Remote(_),
                    json: true,
                    ..
                }
            )
        ));
    }

    #[test]
    fn cli_duration_negative_scroll_coords_and_exec_parsing() {
        assert_eq!(parse_duration_ms("500ms", true).unwrap(), 500);
        assert_eq!(parse_duration_ms("120s", false).unwrap(), 120_000);
        assert_eq!(parse_duration_ms("5m", false).unwrap(), 300_000);
        assert_eq!(parse_duration_ms("2h", false).unwrap(), 7_200_000);
        assert_eq!(parse_duration_ms("30", true).unwrap(), 30_000);
        assert_eq!(parse_duration_ms("30", false).unwrap(), 30);
        assert!(parse_duration_ms("", true).is_err());
        assert!(parse_duration_ms("abc", true).is_err());
        assert!(parse_duration_ms("-5s", true).is_err());

        // Negative --dy and --dx values MUST NOT be misparsed as unknown flags!
        let scroll = parse_cli_args(&argv(&[
            "remote", "scroll", "400", "300", "--dy", "-5", "--dx", "-2.5", "--json",
        ]))
        .expect("negative scroll deltas");
        match scroll {
            TopCommand::Remote(cmd) => match *cmd {
                RemoteCommand::Scroll {
                    x, y, dx, dy, json, ..
                } => {
                    assert_eq!((x, y, dx, dy, json), (400.0, 300.0, -2.5, -5.0, true));
                }
                other => panic!("expected Scroll, got {other:?}"),
            },
            other => panic!("expected Remote, got {other:?}"),
        }

        // `exec` preserves `--` passthrough args & `--env KEY=VAL`
        let exec = parse_cli_args(&argv(&[
            "remote",
            "exec",
            "--host",
            "h-1",
            "--env",
            "FOO=bar=baz",
            "--timeout",
            "15s",
            "--json",
            "--",
            "ls",
            "-la",
            "--color=never",
        ]))
        .expect("exec command");
        match exec {
            TopCommand::Remote(cmd) => match *cmd {
                RemoteCommand::Exec {
                    host_id,
                    env,
                    timeout_ms,
                    json,
                    command,
                    args,
                    ..
                } => {
                    assert_eq!(host_id.as_deref(), Some("h-1"));
                    assert_eq!(env, vec![("FOO".into(), "bar=baz".into())]);
                    assert_eq!(timeout_ms, Some(15_000));
                    assert!(json);
                    assert_eq!(command.as_deref(), Some("ls"));
                    assert_eq!(args, vec!["-la".to_owned(), "--color=never".to_owned()]);
                }
                other => panic!("expected Exec, got {other:?}"),
            },
            other => panic!("expected Remote, got {other:?}"),
        }

        // Rect parsing
        assert_eq!(parse_rect_arg("10,20,800,600").unwrap(), [10, 20, 800, 600]);
        assert!(parse_rect_arg("10,20,0,600").is_err());
        assert!(parse_rect_arg("10,20,800").is_err());
    }
}
