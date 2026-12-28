use super::*;

#[tokio::test]
async fn confirmed_offline_is_scoped_to_target_credentials_and_network() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let flights = Flights::<String>::default();
    let calls = Arc::new(AtomicUsize::new(0));
    let lookup = |_: SelfHostedRelayNode| {
        let calls = calls.clone();
        async move {
            calls.fetch_add(1, Ordering::Relaxed);
            Ok(None)
        }
    };
    let mut a = node("negative");
    for target in ["code-a", "code-a", "code-b"] {
        let error = discover(&flights, vec![a.clone()], target, None, None, lookup)
            .await
            .unwrap_err();
        assert!(error.starts_with("REMOTE_HOST_OFFLINE"));
    }
    assert_eq!(calls.load(Ordering::Relaxed), 2);
    a.access_token = Some("different-test-key".into());
    let _ = discover(&flights, vec![a.clone()], "code-a", None, None, lookup).await;
    assert_eq!(calls.load(Ordering::Relaxed), 3);
    flights.lock().unwrap().reset();
    let _ = discover(&flights, vec![a], "code-a", None, None, lookup).await;
    assert_eq!(calls.load(Ordering::Relaxed), 4);
}

#[tokio::test]
async fn error_and_ambiguous_replies_never_create_negative_entries() {
    for (idx, message) in [
        UNKNOWN_LOOKUP,
        "HTTP 403",
        "timeout",
        "peer identity mismatch",
    ]
    .into_iter()
    .enumerate()
    {
        let flights = Flights::<String>::default();
        let n = node(&format!("error-{idx}"));
        let err = discover(
            &flights,
            vec![n.clone()],
            "code",
            None,
            None,
            |_| async move { Err(message.into()) },
        )
        .await
        .unwrap_err();
        assert!(!err.starts_with("REMOTE_HOST_OFFLINE"));
        assert!(flights.lock().unwrap().offline.is_empty());
        if message == UNKNOWN_LOOKUP {
            assert_eq!(snapshot(&n).failures, 0);
            assert!(
                discover(&flights, vec![n], "code", None, None, |n| async move {
                    Ok(Some(hit(&n)))
                })
                .await
                .is_ok()
            );
        }
    }
}

#[test]
fn offline_entries_expire_are_bounded_and_ignore_stale_generations() {
    let mut table = QueryTable::<String>::default();
    let start = Instant::now();
    let old = table.generation;
    for i in 0..=MAX_OFFLINE {
        let k = ([1; 32], Sha256::digest(i.to_le_bytes()).into());
        table.remember(k, start);
    }
    assert_eq!(table.offline.len(), MAX_OFFLINE);
    table.prune(start + OFFLINE_TTL);
    assert!(table.offline.is_empty());
    table.reset();
    assert_ne!(old, table.generation);
}

#[test]
fn signal_slots_and_session_capacity_have_distinct_costs() {
    let n = node("load");
    let mut h = hit(&n);
    let score = |sample: &Observation<String>| {
        health::Probe::acquire(health::key(&n))
            .unwrap()
            .finish(Some(sample))
            .unwrap()
            .unwrap()
    };
    h.load = Some(10);
    h.load_kind = None;
    let neutral = score(&h);
    h.load_kind = Some("signal_slots");
    assert_eq!(score(&h), neutral);
    h.load_kind = Some("session_slots");
    assert!(score(&h) < neutral);
}

#[test]
fn parse_route_policy_and_do_not_confuse_protocol_with_provider() {
    for (value, policy) in [
        ("balanced", RoutePolicy::Balanced),
        ("latency", RoutePolicy::Latency),
        ("quality", RoutePolicy::Quality),
        ("economy", RoutePolicy::Economy),
        ("stability", RoutePolicy::Stability),
        ("vps_only", RoutePolicy::VpsOnly),
        ("cloudflare_only", RoutePolicy::CloudflareOnly),
        ("invalid", RoutePolicy::Balanced),
    ] {
        assert_eq!(RoutePolicy::parse(value), policy);
        assert!(policy.accepts(None));
    }
    assert!(!RoutePolicy::CloudflareOnly.accepts(Some("session_slots")));
    assert!(!RoutePolicy::VpsOnly.accepts(Some("signal_slots")));
}

#[test]
fn policy_changes_order_using_sustained_video_rate_and_previous_healthy_route() {
    let fast = node("faster-us");
    let stable = node("established-eu");
    let mut near = hit(&fast);
    near.rtt = 15;
    let mut far = hit(&stable);
    far.rtt = 45;
    let measure = |node: &SelfHostedRelayNode, h: &Observation<String>| {
        health::Probe::acquire(health::key(node))
            .unwrap()
            .finish(Some(h))
            .unwrap()
            .unwrap()
    };
    let a = measure(&fast, &near);
    let b = measure(&stable, &far);
    let target = "test-route-1";
    let k = Sha256::digest(target.as_bytes()).into();
    let best = |p| {
        health::routing_cost((health::key(&fast), k), p, &near, a)
            < health::routing_cost((health::key(&stable), k), p, &far, b)
    };
    assert!(best(RoutePolicy::Balanced));
    assert!(best(RoutePolicy::Latency));
    assert!(best(RoutePolicy::Stability));
    remember_relay(&stable, target);
    assert!(!best(RoutePolicy::Stability));
    assert!(!best(RoutePolicy::Economy));
    assert!(best(RoutePolicy::Quality));
    let meter = VideoMeter::new(&stable);
    meter.record(4_000_000, Duration::from_secs(4));
    assert!(snapshot(&stable).video_kbps.is_none());
    record_throughput(&stable, 4_000_000, Duration::from_secs(4));
    assert_eq!(snapshot(&stable).video_kbps, Some(8_000));
    assert!(!best(RoutePolicy::Quality));
    assert!(best(RoutePolicy::Latency));
}
fn node(id: &str) -> SelfHostedRelayNode {
    SelfHostedRelayNode {
        id: id.into(),
        name: id.into(),
        ws_url: format!("wss://{id}.invalid"),
        access_token: None,
        server_pubkey_hex: None,
        connection_mode: None,
        link_mode: None,
        updated_at_ms: 1,
    }
}
fn hit(n: &SelfHostedRelayNode) -> Observation<String> {
    Observation {
        id: "device".into(),
        key: None,
        rtt: 20,
        host: Some(20),
        load: Some(0),
        load_kind: Some("session_slots"),
        value: n.id.clone(),
    }
}

#[tokio::test]
async fn probe_five_concurrently_and_rank_both_legs() {
    let barrier = std::sync::Arc::new(tokio::sync::Barrier::new(5));
    let nodes = ["crowded", "lag", "off", "near", "bad", "sixth"]
        .map(node)
        .to_vec();
    let ranked = discover(
        &Flights::default(),
        nodes,
        "code",
        Some("device"),
        None,
        |n| {
            let barrier = barrier.clone();
            async move {
                barrier.wait().await;
                let mut h = hit(&n);
                match n.id.as_str() {
                    "crowded" => h.load = Some(100),
                    "lag" => h.host = Some(120),
                    "off" => return Ok(None),
                    "near" => h.rtt = 45,
                    "bad" => return Err("offline".into()),
                    _ => unreachable!(),
                }
                Ok(Some(h))
            }
        },
    )
    .await
    .unwrap();
    assert_eq!(ranked, ["near", "lag", "crowded"]);
}

#[tokio::test]
async fn fail_closed_on_conflicting_peer_identity() {
    for conflict in ["key", "id"] {
        let result = discover(
            &Flights::default(),
            vec![node("one"), node("two")],
            "code",
            None,
            None,
            |n| async move {
                let mut h = hit(&n);
                if conflict == "key" {
                    h.key = Some(n.id);
                } else {
                    h.id = n.id;
                }
                Ok(Some(h))
            },
        )
        .await;
        assert_eq!(result.unwrap_err(), IDENTITY_ERROR);
    }
}

#[tokio::test]
async fn failed_node_cools_down_but_does_not_block_backup() {
    let a = node("down");
    let b = node("backup");
    record_connection(&a, false);
    let choices = discover(
        &Flights::default(),
        vec![a.clone(), b],
        "code",
        None,
        None,
        |n| async move {
            assert_eq!(n.id, "backup");
            Ok(Some(hit(&n)))
        },
    )
    .await
    .unwrap();
    assert_eq!(choices, ["backup"]);
    record_connection(&a, true);
    assert_eq!(snapshot(&a).state, "healthy");
}

#[tokio::test]
async fn mixed_round_retries_only_queries_cut_short_by_fast_window() {
    let key = "b2".repeat(32);
    let mut pending = vec![node("mixed-offline"), node("mixed-hit"), node("mixed-slow")];
    let flights = Flights::default();
    let probe = |n: SelfHostedRelayNode| async move {
        if n.id == "mixed-offline" {
            return Ok(None);
        }
        if n.id == "mixed-slow" {
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        let mut h = hit(&n);
        h.key = Some("b2".repeat(32));
        Ok(Some(h))
    };
    let hits = discover_round(
        &flights,
        &mut pending,
        "test",
        Some("device"),
        Some(&key),
        RoutePolicy::Balanced,
        probe,
    )
    .await
    .unwrap();
    assert_eq!(hits, ["mixed-hit"]);
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].id, "mixed-slow");
    let backup = discover_round(
        &flights,
        &mut pending,
        "test",
        Some("device"),
        Some(&key),
        RoutePolicy::Balanced,
        probe,
    )
    .await
    .unwrap();
    assert_eq!(backup, ["mixed-slow"]);
    assert!(pending.is_empty());
}

#[tokio::test]
async fn slow_nodes_only_cut_short_with_verified_identity() {
    let key = "a1".repeat(32);
    let nodes = vec![node("early"), node("slow")];
    let io = |n: SelfHostedRelayNode| async move {
        if n.id == "slow" {
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        let mut h = hit(&n);
        h.key = Some("a1".repeat(32));
        Ok(Some(h))
    };
    let f = Flights::default();
    let got = tokio::time::timeout(
        Duration::from_millis(380),
        discover(&f, nodes.clone(), "code", Some("device"), Some(&key), io),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(got, ["early"]);
    // 再查未尝试节点，前一轮的取消不产生冷却。
    let backup = discover(
        &f,
        vec![node("slow")],
        "code",
        Some("device"),
        Some(&key),
        io,
    )
    .await
    .unwrap();
    assert_eq!(backup, ["slow"]);
    assert_eq!(
        discover(&f, nodes, "code", None, None, io)
            .await
            .unwrap()
            .len(),
        2
    );
}

#[tokio::test]
async fn pinned_requires_match_and_rejects_missing_key() {
    let expected = "a1".repeat(32);
    for key in [None, Some("f1".repeat(32))] {
        let got = discover(
            &Flights::default(),
            vec![node("no-key")],
            "code",
            Some("device"),
            Some(&expected),
            |n| {
                let key = key.clone();
                async move {
                    let mut h = hit(&n);
                    h.key = key;
                    Ok(Some(h))
                }
            },
        )
        .await;
        assert_eq!(got.unwrap_err(), IDENTITY_ERROR);
    }
}

#[tokio::test]
async fn concurrent_reconnects_share_one_lookup_and_offline_is_not_failure() {
    let f = Flights::default();
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let probe = |n: SelfHostedRelayNode| {
        let calls = Arc::clone(&calls);
        async move {
            calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            tokio::task::yield_now().await;
            Ok(Some(hit(&n)))
        }
    };
    let one = discover(&f, vec![node("shared")], "a", None, None, probe);
    let two = discover(&f, vec![node("shared")], "a", None, None, probe);
    let (first, second) = tokio::join!(one, two);
    assert_eq!(first.unwrap(), second.unwrap());
    assert_eq!(calls.load(std::sync::atomic::Ordering::Relaxed), 1);
    let n = node("shared");
    let res = discover(&f, vec![n.clone()], "b", None, None, |_| async { Ok(None) }).await;
    assert!(res.unwrap_err().starts_with("REMOTE_HOST_OFFLINE"));
    assert_eq!(snapshot(&n).failures, 0);
}

#[tokio::test]
async fn disconnect_opens_breaker_and_skips_next_probe() {
    let n = node("network-error");
    let flights = Flights::<String>::default();
    let got = discover(&flights, vec![n.clone()], "x", None, None, |_| async {
        Err("network unavailable".into())
    })
    .await;
    assert!(got.unwrap_err().starts_with("PRIVATE_POOL_UNAVAILABLE"));
    assert_eq!(snapshot(&n).state, "open");
    let _ = discover(&flights, vec![n.clone()], "x", None, None, |_| async {
        unreachable!()
    })
    .await;
    assert_eq!(snapshot(&n).failures, 1);
    assert!(snapshot(&n).retry_ms <= 5_000);
}
