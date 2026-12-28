use super::*;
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
