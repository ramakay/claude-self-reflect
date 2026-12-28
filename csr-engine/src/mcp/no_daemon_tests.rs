//! A search with the launch agent installed but no daemon running must not
//! wait out the proxy's 20 s backoff, and a daemon that is coming up still
//! gets that wait.

use super::*;
use crate::search::vector_ipc::test_support::seed;
use std::time::{Duration, Instant};

fn text(result: Result<CallToolResult, rmcp::ErrorData>) -> String {
    result
        .unwrap()
        .content
        .iter()
        .filter_map(|block| block.as_text().map(|text| text.text.clone()))
        .collect()
}

/// A home whose launch agent names `db`, as after an install whose daemon
/// never started. Returns the home and the server over a proxied engine with
/// the production timings.
async fn installed_agent(
    tmp: &tempfile::TempDir,
) -> (
    std::path::PathBuf,
    CsrServer,
    Arc<crate::search::vector_ipc::VectorProxy>,
) {
    let (db, projects) = seed(tmp.path());
    let home = tmp.path().join("home");
    let agents = home.join("Library/LaunchAgents");
    std::fs::create_dir_all(&agents).unwrap();
    std::fs::write(
        agents.join("com.ramakay.csr-engine.daemon.plist"),
        format!(
            "<?xml version=\"1.0\"?>\n<plist version=\"1.0\"><dict>\
             <key>ProgramArguments</key><array><string>/bin/csr-engine</string>\
             <string>daemon</string><string>--db-path</string><string>{}</string>\
             </array></dict></plist>",
            db.display()
        ),
    )
    .unwrap();
    let engine = crate::engine::Engine::new_proxied_with_home(&db, &projects, Some(&home))
        .unwrap()
        .expect("the launch agent configures a daemon");
    let proxy = engine.search().read().await.proxy().unwrap().clone();
    let server = CsrServer::new(
        engine.storage().clone(),
        engine.embeddings().clone(),
        engine.search().clone(),
        projects,
        tmp.path().join("index-v3"),
        None,
        None,
    );
    (home, server, proxy)
}

fn reflect() -> ReflectOnPastParams {
    ReflectOnPastParams {
        query: "socket handshake".into(),
        limit: Some(5),
        min_score: Some(0.0),
        project: Some("all".into()),
        ..Default::default()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn no_daemon_process_answers_at_once_and_says_so() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (_home, server, _proxy) = installed_agent(&tmp).await;
    let started = Instant::now();
    let answer = text(server.reflect_on_past(Parameters(reflect())).await);
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "the search waited out the daemon backoff"
    );
    assert!(
        answer.contains("the daemon is not running"),
        "the answer does not say the daemon is not running"
    );
    assert!(
        !answer.contains("restarting"),
        "the answer claims a restart"
    );
    assert!(
        answer.contains("daemon lock and socket handshake"),
        "the keyword results are missing"
    );
}

#[tokio::test]
async fn more_defaults_to_the_chunk_page_when_parts_cannot_answer() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (_, server, _) = installed_agent(&tmp).await;
    let params = |offset| {
        Parameters(GetMoreResultsParams {
            query: "socket handshake".into(),
            offset,
            limit: None,
            min_score: None,
            project: Some("all".into()),
        })
    };
    let ordinary = text(server.get_more_results(params(None)).await);
    assert!(
        ordinary.contains("<offset>5</offset>") || ordinary.contains("No results at offset 5"),
        "{ordinary}"
    );
    let explicit = text(server.get_more_results(params(Some(0))).await);
    assert!(explicit.contains("<offset>0</offset>"), "{explicit}");
}

#[tokio::test]
async fn multiquery_uses_hints_during_a_daemon_outage() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (_, server, _) = installed_agent(&tmp).await;
    let query = "unrelated original wording";
    let alternate = "daemon lock and socket handshake";
    let reflect_params = ReflectOnPastParams {
        query: query.into(),
        alternates: Some(vec![alternate.into()]),
        project: Some("all".into()),
        ..Default::default()
    };
    let reflect = text(server.reflect_on_past(Parameters(reflect_params)).await);
    assert!(reflect.contains("<q>unrelated original wording</q>"));
    assert!(reflect.contains(alternate));
    let quick_params = QuickCheckParams {
        query: query.into(),
        alternates: Some(vec![alternate.into()]),
        exact: Some(vec![alternate.into()]),
        project: Some("all".into()),
        ..Default::default()
    };
    let quick = text(server.quick_check(Parameters(quick_params)).await);
    assert!(quick.contains("<found>true</found>"));
    assert!(quick.contains(alternate));
    let literal_query = QuickCheckParams {
        query: "Did we discuss Bond-ZZHE87751?".into(),
        exact: Some(vec![alternate.into()]),
        project: Some("all".into()),
        ..Default::default()
    };
    let missing = text(server.quick_check(Parameters(literal_query)).await);
    assert!(missing.contains("<found>false</found>"));
    assert!(!server.embeddings.is_loaded());
}

#[tokio::test]
async fn multiquery_empty_normalized_hints_keep_the_query_only_response() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (_, server, _) = installed_agent(&tmp).await;
    let plain = text(server.reflect_on_past(Parameters(reflect())).await);
    let mut duplicate = reflect();
    duplicate.alternates = Some(vec!["  SOCKET   handshake ".into()]);
    duplicate.exact = Some(vec![" ".into()]);
    duplicate.when = Some(" ".into());
    let same = text(server.reflect_on_past(Parameters(duplicate)).await);
    assert_eq!(same, plain);
    // A time that cannot be read adds the line that says so, and nothing else.
    let mut unread = reflect();
    unread.when = Some("unknown".into());
    let told = text(server.reflect_on_past(Parameters(unread)).await);
    let (before, note) = told.split_once("  <search_note>").expect("a note");
    let (note, after) = note.split_once("</search_note>\n").unwrap();
    assert!(note.contains("time in when was not understood"), "{note}");
    assert_eq!(format!("{before}{after}"), plain);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_daemon_holding_its_lock_is_still_waited_for() {
    use fs2::FileExt;
    let tmp = tempfile::TempDir::new().unwrap();
    let (home, server, proxy) = installed_agent(&tmp).await;
    proxy.set_timings(crate::search::vector_ipc::ProxyTimings {
        backoff_first: Duration::from_millis(20),
        backoff_total: Duration::from_millis(600),
        down_window: Duration::from_secs(30),
    });
    // The daemon takes its lock before it loads the index, so a lock holder
    // with no socket yet is a daemon that is starting.
    let data = home.join(".claude-self-reflect");
    std::fs::create_dir_all(&data).unwrap();
    let lock = std::fs::File::create(data.join("daemon.lock")).unwrap();
    lock.try_lock_exclusive().unwrap();
    let started = Instant::now();
    let answer = text(server.reflect_on_past(Parameters(reflect())).await);
    assert!(
        started.elapsed() >= Duration::from_millis(500),
        "gave up before the backoff ran out"
    );
    assert!(
        answer.contains("daemon restarting"),
        "the answer does not say the daemon is restarting"
    );
}

/// The note follows what is there now, also for a search inside the down window, which skips the
/// backoff and so never re-reads presence there. No daemon first, then a daemon taking its lock.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_daemon_starting_inside_the_down_window_reads_as_restarting() {
    use fs2::FileExt;
    let tmp = tempfile::TempDir::new().unwrap();
    let (home, server, _proxy) = installed_agent(&tmp).await;
    let first = text(server.reflect_on_past(Parameters(reflect())).await);
    assert!(
        first.contains("the daemon is not running"),
        "the first answer does not say the daemon is not running"
    );
    let data = home.join(".claude-self-reflect");
    std::fs::create_dir_all(&data).unwrap();
    let lock = std::fs::File::create(data.join("daemon.lock")).unwrap();
    lock.try_lock_exclusive().unwrap();
    let started = Instant::now();
    let second = text(server.reflect_on_past(Parameters(reflect())).await);
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "the search inside the down window waited"
    );
    assert!(
        second.contains("daemon restarting"),
        "the answer does not say the daemon is restarting"
    );
}

/// The reverse: a daemon that was starting is gone by the next search inside the down window.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_daemon_gone_inside_the_down_window_reads_as_not_running() {
    use fs2::FileExt;
    let tmp = tempfile::TempDir::new().unwrap();
    let (home, server, proxy) = installed_agent(&tmp).await;
    proxy.set_timings(crate::search::vector_ipc::ProxyTimings {
        backoff_first: Duration::from_millis(20),
        backoff_total: Duration::from_millis(300),
        down_window: Duration::from_secs(30),
    });
    let data = home.join(".claude-self-reflect");
    std::fs::create_dir_all(&data).unwrap();
    let lock = std::fs::File::create(data.join("daemon.lock")).unwrap();
    lock.try_lock_exclusive().unwrap();
    let first = text(server.reflect_on_past(Parameters(reflect())).await);
    assert!(
        first.contains("daemon restarting"),
        "the first answer does not say the daemon is restarting"
    );
    drop(lock);
    let started = Instant::now();
    let second = text(server.reflect_on_past(Parameters(reflect())).await);
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "the search inside the down window waited"
    );
    assert!(
        second.contains("the daemon is not running"),
        "the answer does not say the daemon is not running"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_socket_file_is_still_waited_for() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (_home, server, proxy) = installed_agent(&tmp).await;
    proxy.set_timings(crate::search::vector_ipc::ProxyTimings {
        backoff_first: Duration::from_millis(20),
        backoff_total: Duration::from_millis(600),
        down_window: Duration::from_secs(30),
    });
    let socket = crate::search::vector_ipc::socket_path(tmp.path());
    std::fs::create_dir_all(socket.parent().unwrap()).unwrap();
    std::fs::File::create(&socket).unwrap();
    let started = Instant::now();
    let answer = text(server.reflect_on_past(Parameters(reflect())).await);
    assert!(
        started.elapsed() >= Duration::from_millis(500),
        "gave up before the backoff ran out"
    );
    assert!(
        answer.contains("daemon restarting"),
        "the answer does not say the daemon is restarting"
    );
}

#[tokio::test]
async fn passage_followup_refuses_keyword_fallback() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (_, server, _) = installed_agent(&tmp).await;
    let result = server
        .reflect_on_past(Parameters(ReflectOnPastParams {
            query: "unrelated original wording".into(),
            alternates: Some(vec!["daemon lock and socket handshake".into()]),
            passage_offset: Some(0),
            project: Some("all".into()),
            ..Default::default()
        }))
        .await;
    let error = result.expect_err("keyword fallback must be refused for passage alternatives");
    assert!(error.message.contains("passage alternatives unavailable"));
}

#[tokio::test]
async fn inline_evidence_does_not_attach_to_keyword_fallback() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (_, server, _) = installed_agent(&tmp).await;
    let answer = text(
        server
            .reflect_on_past(Parameters(ReflectOnPastParams {
                query: "unrelated original wording".into(),
                alternates: Some(vec!["daemon lock and socket handshake".into()]),
                include_evidence: Some(true),
                project: Some("all".into()),
                ..Default::default()
            }))
            .await,
    );
    assert!(
        answer.contains("daemon lock and socket handshake"),
        "{answer}"
    );
    assert!(!answer.contains("<secondary-evidence"), "{answer}");
}
