mod support;

use futures::StreamExt;
use plexus_ardia::{Browser, Role, mount};
use serde_json::{Value, json};
use std::fs::{self, Permissions};
use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;
use std::time::Duration;
use support::*;
use tokio::io::AsyncWriteExt;
use tokio::time::timeout;

fn snapshot(label: &str) -> Value {
    json!({"tab":"abc","title":"Inventory","url":"https://example.org/","snapshotGen":2.0,
        "refs":[{"ref":"e1","role":"button","name":label},
                {"ref":"e2","role":"textbox","value":"do not expose","redacted":true}]})
}

fn action(name: &str) -> Value {
    json!({"tab":"abc","action":name,"ok":true,"inputDelivered":true,"title":"Inventory",
        "url":"https://example.org/","navigated":false,"settle":{"settled":true}})
}

fn event(name: &str, tab: &str) -> Value {
    json!({"event":name,"time":1797546166387_u64,"data":{"tabId":tab,"windowId":"w1","profile":"default"}})
}

#[tokio::test]
async fn read_then_click_then_revoke_on_the_same_connection() {
    let site = Site::new();
    let c = site.client("reader");
    let click = json!({"tab":"abc","reference":"@e1"});
    let read = json!({"tab":"abc","interactive":true});
    let (view, params) = tokio::join!(
        call(&c, "ardia.page.snapshot", read.clone()),
        site.answer("tabs.snapshot", snapshot("Refresh"))
    );
    assert_eq!(params, json!({"tab":"abc","interactiveOnly":true}));
    assert_eq!(view["elements"][0]["reference"], "e1");
    assert_eq!(view["generation"], 2);
    assert!(!view.to_string().contains("do not expose"));
    fail(&c, "ardia.page.click", click.clone(), "forbidden").await;
    site.untouched().await;

    site.access.grant("reader", Role::Operator);
    let (clicked, params) = tokio::join!(
        call(&c, "ardia.page.click", click),
        site.answer("tabs.act", action("click"))
    );
    assert_eq!(params["ref"], "e1");
    assert_eq!(params["action"], "click");
    assert_eq!(params["observePage"], false);
    assert!(params.get("force").is_none());
    assert_eq!(clicked["settled"], true);
    let (after, _) = tokio::join!(
        call(&c, "ardia.page.snapshot", read.clone()),
        site.answer("tabs.snapshot", snapshot("Updated"))
    );
    assert_eq!(after["elements"][0]["name"], "Updated");
    site.access.revoke("reader");
    fail(&c, "ardia.page.snapshot", read, "forbidden").await;
    site.untouched().await;
}

#[tokio::test]
async fn no_access_by_default_and_all_writes_require_operator() {
    let site = Site::new();
    let unknown = site.client("unknown");
    let reader = site.client("reader");
    fail(&unknown, "ardia.tabs.list", json!({}), "forbidden").await;
    for (method, params) in [
        ("ardia.tabs.open", json!({"url":"https://example.org/"})),
        ("ardia.tabs.close", json!({"tab":"abc"})),
        (
            "ardia.page.navigate",
            json!({"tab":"abc","url":"https://example.org/"}),
        ),
        (
            "ardia.page.click",
            json!({"tab":"abc","reference":"e1","role":"operator"}),
        ),
        (
            "ardia.page.type",
            json!({"tab":"abc","reference":"e1","text":"abc"}),
        ),
        ("ardia.handoff", json!({"tab":"abc","reason":"Review"})),
    ] {
        fail(&reader, method, params, "forbidden").await;
    }
    let mut unconfigured = plexus::Server::new();
    mount(&mut unconfigured, Browser::new(site.dir.path()));
    let c = connect(&Arc::new(unconfigured), "operator");
    fail(&c, "ardia.status", json!({}), "forbidden").await;
    site.untouched().await;
}

#[tokio::test]
async fn invalid_requests_do_not_reach_the_browser() {
    let site = Site::new();
    let c = site.client("operator");
    for url in [
        "file:///etc/hosts",
        "javascript:alert(1)",
        "data:text/plain,x",
        "chrome://settings",
        "about:blank",
        "/partial",
        "https://user:password@example.org/",
        "http://something\n/",
    ] {
        fail(
            &c,
            "ardia.tabs.open",
            json!({"url":url}),
            "invalid-argument",
        )
        .await;
        fail(
            &c,
            "ardia.page.navigate",
            json!({"tab":"abc","url":url}),
            "invalid-argument",
        )
        .await;
    }
    for (method, params) in [
        ("ardia.page.click", json!({"tab":"abc","reference":"e01;"})),
        (
            "ardia.page.type",
            json!({"tab":"abc","reference":"e1","text":"é".repeat(2049)}),
        ),
        ("ardia.page.snapshot", json!({"tab":"../../another"})),
        (
            "ardia.page.delta",
            json!({"tab":"abc","since":9007199254740992_u64}),
        ),
        (
            "ardia.page.screenshot",
            json!({"tab":"abc","max-edge":8192}),
        ),
        (
            "ardia.handoff",
            json!({"tab":"abc","reason":"Review","seconds":601}),
        ),
        ("ardia.handoff", json!({"tab":"abc","reason":"   "})),
        ("ardia.tabs.list", json!({"profile":""})),
        ("ardia.tabs.close", json!({"tab":""})),
    ] {
        fail(&c, method, params, "invalid-argument").await;
    }
    site.untouched().await;
}

#[tokio::test]
async fn open_runs_in_background_and_confirmation_is_not_success() {
    let site = Site::new();
    let c = site.client("operator");
    fail(
        &c,
        "ardia.tabs.open",
        json!({"url":"https://example.org","background":false}),
        "invalid-params",
    )
    .await;
    let (result, args) = tokio::join!(
        call(&c, "ardia.tabs.open", json!({"url":"https://example.org"})),
        site.answer("new_tab", json!({"tab":"abc","window":"window"}))
    );
    assert_eq!(result["tab"], "abc");
    assert_eq!(
        args,
        json!({"url":"https://example.org/","background":true})
    );
    let (_, args) = tokio::join!(
        fail(
            &c,
            "ardia.tabs.close",
            json!({"tab":"abc"}),
            "confirmation-required"
        ),
        site.answer(
            "close_tab",
            json!({"tab":"abc","closed":false,"asking":true})
        )
    );
    assert_eq!(args, json!({"tab":"abc"}));
}

#[tokio::test]
async fn delta_distinguishes_unchanged_patch_and_full_replacement() {
    let site = Site::new();
    let c = site.client("reader");
    let args = json!({"tab":"abc","since":2,"interactive":true});
    let mut patch = json!({"tab":"abc","title":"Inventory","url":"https://example.org/",
        "snapshotGen":2.0,"sinceGen":2.0,"fullRequired":false,"added":[],"removed":[],"changed":[]});
    let (same, request) = tokio::join!(
        call(&c, "ardia.page.delta", args.clone()),
        site.answer("tabs.pageDelta", patch.clone())
    );
    assert_eq!(
        request,
        json!({"tab":"abc","sinceGen":2,"interactiveOnly":true})
    );
    assert!(same.get("replacement").is_none());
    assert_eq!(same["changed"], json!([]));
    patch["snapshotGen"] = json!(3.0);
    patch["changed"] = json!([{"ref":"e1","role":"button","name":"Updated"}]);
    patch["removed"] = json!(["e3"]);
    let (diff, _) = tokio::join!(
        call(&c, "ardia.page.delta", args.clone()),
        site.answer("tabs.pageDelta", patch)
    );
    assert_eq!(diff["changed"][0]["name"], "Updated");
    assert_eq!(diff["removed"][0], "e3");
    let (replacement, _) = tokio::join!(call(&c, "ardia.page.delta", args), async {
        site.answer(
            "tabs.pageDelta",
            json!({"tab":"abc","fullRequired":true,"reason":"stale"}),
        )
        .await;
        assert_eq!(
            site.answer("tabs.snapshot", snapshot("Fresh")).await,
            json!({"tab":"abc","interactiveOnly":true})
        );
    });
    assert_eq!(replacement["replacement"][0]["name"], "Fresh");
    assert_eq!(replacement["reason"], "stale");
    assert_eq!(replacement["changed"], json!([]));
}

#[tokio::test]
async fn input_failures_and_malformed_replies_are_reported() {
    let site = Site::new();
    let c = site.client("operator");
    let click = json!({"tab":"abc","reference":"e1"});
    for (reply, code) in [
        (
            json!({"tab":"abc","action":"click","ok":false,"inputDelivered":false}),
            "not-delivered",
        ),
        (
            json!({"tab":"abc","action":"click","ok":false,"inputDelivered":true}),
            "rejected",
        ),
        (
            json!({"tab":"xyz","action":"click","ok":true,"inputDelivered":true}),
            "malformed",
        ),
        (
            json!({"tab":"abc","action":"type","ok":true,"inputDelivered":true}),
            "malformed",
        ),
    ] {
        tokio::join!(
            fail(&c, "ardia.page.click", click.clone(), code),
            site.answer("tabs.act", reply)
        );
    }
    let mut wrong_gen = snapshot("Refresh");
    wrong_gen["snapshotGen"] = json!(1.5);
    tokio::join!(
        fail(&c, "ardia.page.snapshot", json!({"tab":"abc"}), "malformed"),
        site.answer("tabs.snapshot", wrong_gen)
    );
    tokio::join!(
        fail(
            &c,
            "ardia.page.screenshot",
            json!({"tab":"abc"}),
            "malformed"
        ),
        site.answer(
            "tabs.screenshot",
            json!({"tab":"abc","format":"jpeg","width":12,"height":12,"data":"invalid!"})
        )
    );
}

#[tokio::test]
async fn one_socket_can_deliver_the_ack_and_several_filtered_events() {
    let site = Site::new();
    let c = site.client("reader");
    let mut events = c
        .stream("ardia.events", json!({"tab":"abc","limit":2}))
        .unwrap();
    let (mut peer, req) = site.request("subscribe").await;
    assert_eq!(req["fullUrls"], false);
    assert_eq!(
        req["events"],
        json!(["tab.opened", "tab.navigated", "tab.closed"])
    );
    let packet = [
        json!({"id":2,"result":{"ok":true}}),
        event("tab.opened", "unrelated"),
        event("tab.navigated", "abc"),
        event("tab.closed", "abc"),
    ]
    .iter()
    .map(|v| format!("{v}\n"))
    .collect::<String>();
    peer.get_mut().write_all(packet.as_bytes()).await.unwrap();
    for expected in ["navigated", "closed"] {
        let raw = timeout(WAIT, events.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let value: Value = serde_json::from_str(raw.get()).unwrap();
        assert_eq!(value["kind"], expected);
        assert_eq!(value["tab"], "abc");
    }
    assert!(timeout(WAIT, events.next()).await.unwrap().is_none());
    ended(&mut peer).await;
}

#[tokio::test]
async fn revocation_stops_a_waiting_subscription_even_after_immediate_regrant() {
    let site = Site::new();
    let c = site.client("reader");
    let mut events = c.stream("ardia.events", ()).unwrap();
    let (mut peer, _) = site.request("subscribe").await;
    write(&mut peer, json!({"id":2,"result":{"ok":true}})).await;
    write(&mut peer, event("tab.opened", "abc")).await;
    timeout(WAIT, events.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    site.access.revoke("reader");
    site.access.grant("reader", Role::Reader);
    let err = timeout(WAIT, events.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
    assert_eq!(err.code(), Some("forbidden"));
    ended(&mut peer).await;
    let (result, _) = tokio::join!(
        call(&c, "ardia.tabs.list", json!({})),
        site.answer("tabs.list", json!([]))
    );
    assert_eq!(result, json!([]));
}

#[tokio::test]
async fn dropping_a_stream_disconnects_and_browser_loss_is_a_failure() {
    let site = Site::new();
    let c = site.client("reader");
    let events = c.stream("ardia.events", json!({})).unwrap();
    let (mut peer, _) = site.request("subscribe").await;
    write(&mut peer, json!({"id":2,"result":{"ok":true}})).await;
    drop(events);
    ended(&mut peer).await;
    let mut events = c.stream("ardia.events", json!({})).unwrap();
    let (mut peer, _) = site.request("subscribe").await;
    write(&mut peer, json!({"id":2,"result":{"ok":true}})).await;
    write(&mut peer, event("tab.opened", "abc")).await;
    drop(peer);
    timeout(WAIT, events.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let err = timeout(WAIT, events.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
    assert_eq!(err.code(), Some("unavailable"));
    assert!(events.next().await.is_none());
}

#[tokio::test]
async fn refuses_shared_directories_and_symlink_targets() {
    let site = Site::new();
    let client = site.client("reader");
    let socket = site.dir.path().join("ArdiaControl.sock");
    fs::set_permissions(site.dir.path(), Permissions::from_mode(0o755)).unwrap();
    fail(&client, "ardia.status", json!({}), "unsafe-directory").await;
    fs::set_permissions(site.dir.path(), Permissions::from_mode(0o700)).unwrap();
    let other = site.dir.path().join("other.sock");
    fs::rename(&socket, &other).unwrap();
    std::os::unix::fs::symlink(&other, &socket).unwrap();
    fail(&client, "ardia.status", json!({}), "unsafe-directory").await;
    site.untouched().await;
}

#[tokio::test]
async fn checks_version_and_envelope_before_sending_a_write() {
    let site = Site::new();
    let client = site.client("operator");
    for (frame, expected) in [
        (
            json!({"id":1,"result":{"app":"Ardia","version":"future","protocol":5,"minClientProtocol":5}}),
            "incompatible",
        ),
        (
            json!({"id":1,"result":{"app":"Ardia","version":"old","protocol":3,"minClientProtocol":2}}),
            "incompatible",
        ),
        (
            json!({"id":1,"result":{"app":"Other","version":"1","protocol":4,"minClientProtocol":3}}),
            "incompatible",
        ),
        (json!({"id":null,"error":{"code":"busy"}}), "busy"),
        (json!({"id":3,"result":{}}), "malformed"),
        (json!({"id":1,"result":null}), "malformed"),
    ] {
        tokio::join!(
            fail(&client, "ardia.tabs.close", json!({"tab":"abc"}), expected),
            async {
                let mut peer = site.handshake().await;
                write(&mut peer, frame).await;
                ended(&mut peer).await;
            }
        );
    }
}

#[tokio::test]
async fn disconnect_does_not_replay_and_new_calls_recover() {
    let site = Site::new();
    let client = site.client("operator");
    let (_, params) = tokio::join!(
        fail(
            &client,
            "ardia.page.type",
            json!({
        "tab":"abc","reference":"e1","text":"î\n🚀","clear":true}),
            "unavailable"
        ),
        async {
            let (mut peer, params) = site.request("tabs.act").await;
            peer.get_mut()
                .write_all(br#"{"id":2,"result":{"ok":true}}"#)
                .await
                .unwrap();
            params
        }
    );
    assert_eq!(params["text"], "î\n🚀");
    assert_eq!(params["clear"], true);
    assert_eq!(params["submit"], false);
    site.untouched().await;
    let (result, _) = tokio::join!(
        call(&client, "ardia.profiles.list", json!({})),
        site.answer(
            "profiles.list",
            json!([{"id":"default","name":"Work","default":true,"secret":"excluded"}])
        )
    );
    assert_eq!(
        result,
        json!([{"id":"default","name":"Work","default":true}])
    );
}

#[tokio::test]
async fn rejects_malformed_truncated_or_oversized_frames() {
    let site = Site::new();
    let client = site.client("reader");
    for (data, code) in [
        (b"not json\n".to_vec(), "malformed"),
        (b"{\"id\":999,\"result\":[]}\n".to_vec(), "malformed"),
        (b"{\"id\":2,\"result\":[]}".to_vec(), "unavailable"),
        (vec![b' '; 8 * 1024 * 1024 + 1], "too-large"),
    ] {
        tokio::join!(fail(&client, "ardia.tabs.list", json!({}), code), async {
            let (mut peer, _) = site.request("tabs.list").await;
            peer.get_mut().write_all(&data).await.unwrap();
        });
    }
}

#[tokio::test]
async fn remote_errors_do_not_reflect_private_input() {
    let site = Site::new();
    let c = site.client("reader");
    for (browser, service) in [
        ("no_window", "missing"),
        ("forbidden", "denied"),
        ("unknown_method", "incompatible"),
        ("unexpected", "rejected"),
    ] {
        let (result, _) = tokio::join!(c.call("ardia.tabs.list", ()), async {
            let (mut peer, _) = site.request("tabs.list").await;
            let error = json!({"id":2,"error":{"code":browser,"message":"sensitive test input"}});
            write(&mut peer, error).await;
        });
        let error = result.unwrap_err();
        assert_eq!(error.code(), Some(service));
        assert!(!format!("{error:?}").contains("sensitive test input"));
    }
}

#[tokio::test]
async fn handoff_reports_user_outcomes_and_refusal_separately() {
    let site = Site::new();
    let c = site.client("operator");
    let params = json!({"tab":"abc","reason":"Review inventory","seconds":1,"focus":false});
    for outcome in ["done", "cancelled", "timeout", "closed"] {
        let (reply, request) = tokio::join!(
            call(&c, "ardia.handoff", params.clone()),
            site.answer(
                "tabs.handoff",
                json!({"tab":"abc","outcome":outcome,"waitedMs":1000.0,"url":null,"title":null})
            )
        );
        assert_eq!(request, params);
        assert_eq!(reply["outcome"], outcome);
        assert_eq!(reply["waited-ms"], 1000);
    }
    tokio::join!(
        fail(&c, "ardia.handoff", params, "handoff-unavailable"),
        async {
            let (mut peer, _) = site.request("tabs.handoff").await;
            write(&mut peer, json!({"id":2,"error":{"code":"refused"}})).await;
        }
    );
}

#[tokio::test]
async fn downgrade_interrupts_a_waiting_handoff() {
    let site = Site::new();
    let c = site.client("operator");
    let waiting = tokio::spawn(c.call(
        "ardia.handoff",
        json!({"tab":"abc","reason":"Review inventory"}),
    ));
    let (mut peer, params) = site.request("tabs.handoff").await;
    assert_eq!(params["seconds"], 300);
    site.access.grant("operator", Role::Reader);
    let err = timeout(WAIT, waiting).await.unwrap().unwrap().unwrap_err();
    assert_eq!(err.code(), Some("forbidden"));
    ended(&mut peer).await;
    fail(&c, "ardia.tabs.close", json!({"tab":"abc"}), "forbidden").await;
}

#[tokio::test]
async fn the_request_deadline_closes_the_socket_without_retrying() {
    let site = Site::new();
    let c = site.client("operator");
    let waiting = tokio::spawn(c.call("ardia.tabs.close", json!({"tab":"abc"})));
    let (mut peer, _) = site.request("close_tab").await;
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(14)).await;
    let err = waiting.await.unwrap().unwrap_err();
    tokio::time::resume();
    assert_eq!(err.code(), Some("timed-out"));
    ended(&mut peer).await;
    site.untouched().await;
}

#[tokio::test]
async fn delta_reuses_the_same_limits_when_falling_back() {
    let site = Site::new();
    let c = site.client("reader");
    let params = json!({"tab":"abc","since":4,"max-refs":1200,"max-text-bytes":131072});
    let (reply, _) = tokio::join!(call(&c, "ardia.page.delta", params), async {
        let delta = site
            .answer(
                "tabs.pageDelta",
                json!({"tab":"abc","fullRequired":true,"reason":"oversized"}),
            )
            .await;
        let full = site.answer("tabs.snapshot", snapshot("Fresh")).await;
        assert_eq!(
            delta,
            json!({"tab":"abc","sinceGen":4,"maxRefs":1200,"maxTextBytes":131072,"interactiveOnly":false})
        );
        assert_eq!(
            full,
            json!({"tab":"abc","maxRefs":1200,"maxTextBytes":131072,"interactiveOnly":false})
        );
    });
    assert_eq!(reply["reason"], "oversized");
    fail(
        &c,
        "ardia.page.snapshot",
        json!({"tab":"abc","max-refs":2001}),
        "invalid-argument",
    )
    .await;
    fail(
        &c,
        "ardia.page.delta",
        json!({"tab":"abc","since":1,"max-text-bytes":10}),
        "invalid-argument",
    )
    .await;
    site.untouched().await;
}

#[tokio::test]
async fn existing_hosts_keep_their_own_grant_policy() {
    let site = Site::new();
    let mut host = plexus::Server::new();
    host.authorize_grants(|who, name, eligible| {
        who.principal() == "paired" && name == "tabs.list" && Role::Reader.allows(eligible)
    });
    mount(&mut host, Browser::new(site.dir.path()));
    let host = Arc::new(host);
    let paired = connect(&host, "paired");
    let outside = connect(&host, "other");
    let (result, params) = tokio::join!(
        call(&paired, "ardia.tabs.list", json!({"profile":"work"})),
        site.answer("tabs.list", json!([])),
    );
    assert_eq!(result, json!([]));
    assert_eq!(params, json!({"profile":"work"}));
    fail(&paired, "ardia.status", json!({}), "forbidden").await;
    fail(&outside, "ardia.tabs.list", json!({}), "forbidden").await;
    let (near, far) = plexus::pair();
    tokio::spawn(host.serve(far));
    let (anonymous, driver) = plexus::Connection::new(near, None);
    tokio::spawn(driver);
    fail(&anonymous, "ardia.tabs.list", json!({}), "unauthenticated").await;
    site.untouched().await;
}

#[tokio::test]
async fn subscription_limit_leaves_capacity_for_ordinary_calls() {
    let site = Site::new();
    let c = site.client("reader");
    let mut active = Vec::new();
    for _ in 0..8 {
        let stream = c.stream("ardia.events", ()).unwrap();
        let (mut peer, _) = site.request("subscribe").await;
        write(&mut peer, json!({"id":2,"result":{"ok":true}})).await;
        active.push((stream, peer));
    }
    let mut excess = c.stream("ardia.events", ()).unwrap();
    let err = timeout(WAIT, excess.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
    assert_eq!(err.code(), Some("busy"));
    let (tabs, _) = tokio::join!(
        call(&c, "ardia.tabs.list", json!({})),
        site.answer("tabs.list", json!([]))
    );
    assert_eq!(tabs, json!([]));
    let (first, mut peer) = active.remove(0);
    drop(first);
    ended(&mut peer).await;
    let replacement = c.stream("ardia.events", ()).unwrap();
    let (mut peer, _) = site.request("subscribe").await;
    write(&mut peer, json!({"id":2,"result":{"ok":true}})).await;
    drop(replacement);
    ended(&mut peer).await;
}
