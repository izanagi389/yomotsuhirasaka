//! 組み込みJSを別のプロセスで動かすことの結合テスト（04-hooks.md「実行方式」）。DBは使わない。

use std::time::{Duration, Instant};

use serde_json::{Value, json};
use yomi_server::config::EgressConfig;
use yomi_server::egress::Egress;
use yomi_server::organization_slots::Tenant;
use yomi_server::script::{Engine, Failure, Host, Limits, Permission, Script};
use yomi_server::workspace_db::WorkspaceDb;

fn engine(time: Duration) -> Engine {
    let limits = Limits {
        memory_bytes: 64 * 1024 * 1024,
        time,
        async_time: time,
    };
    Engine::new(limits, env!("CARGO_BIN_EXE_yomi-server").into())
}

/// 届かない DB（すぐ断られる）を指すワークスペース。
fn host() -> Host {
    let pool = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(Duration::from_secs(1))
        .connect_lazy("postgres://nobody@127.0.0.1:1/none")
        .unwrap();
    Host::new(pool, WorkspaceDb::names_for(uuid::Uuid::new_v4()))
}

fn script(source: &str) -> Script {
    Script {
        source: source.to_owned(),
        permissions: vec![],
        allowed_hosts: vec![],
        secrets: vec![],
    }
}

/// 組み込みの処理の中には、時間の上限の割り込みが効かないものがある（長い文字列の検索など）。それでも上限で止まる。
#[tokio::test]
async fn built_ins_that_ignore_the_interrupt_are_stopped() {
    let source = "export default function () { const n = 1600000; 'a'.repeat(n).indexOf('a'.repeat(n / 2) + 'b'); return 'https://example.com/'; }";
    let started = Instant::now();
    let out = engine(Duration::from_millis(300))
        .url(&script(source), host(), &json!({}))
        .await;
    assert_eq!(out, Err(Failure::TimeLimit));
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
}

/// 名前が `program` のプロセスの数。
#[cfg(target_os = "linux")]
fn processes_of(program: &std::path::Path) -> usize {
    let program = program.to_str().unwrap().as_bytes();
    std::fs::read_dir("/proc")
        .unwrap()
        .filter_map(|entry| std::fs::read(entry.ok()?.path().join("cmdline")).ok())
        .filter(|cmdline| cmdline.starts_with(program))
        .count()
}

/// 待つ側が途中でやめたら（接続を切られたなど）、子のプロセスも止まり、枠が空く。
#[cfg(target_os = "linux")]
#[tokio::test]
async fn an_abandoned_run_is_stopped() {
    // ほかのテストの子と見分けられるように、別の名前で動かす
    let program = std::env::temp_dir().join(format!("yomi-script-{}", uuid::Uuid::new_v4()));
    std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_yomi-server"), &program).unwrap();
    let time = Duration::from_secs(60);
    let limits = Limits {
        memory_bytes: 64 * 1024 * 1024,
        time,
        async_time: time,
    };
    let engine = Engine::new(limits, program.clone());
    let endless = script("export default function () { for (;;) {} }");
    // 同時に動かせる数（CPUの数か2）より多く頼んで、途中でやめる
    let slots = std::thread::available_parallelism().map_or(2, |n| n.get().max(2));
    let input = json!({});
    let runs = (0..=slots).map(|_| engine.before_publish(&endless, host(), &input));
    let runs = async_graphql::futures_util::future::join_all(runs);
    let running = async {
        tokio::time::sleep(Duration::from_secs(1)).await;
        processes_of(&program)
    };
    tokio::select! {
        _ = runs => panic!("an endless function returned"),
        running = running => assert_eq!(running, slots),
    }
    let started = Instant::now();
    while processes_of(&program) > 0 {
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "a process is still running"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let quick = script("export default function () {}");
    assert_eq!(
        engine.before_publish(&quick, host(), &input).await,
        Ok(vec![])
    );
    std::fs::remove_file(&program).unwrap();
}

/// 権限の宣言は、子の側の検査に頼らず、本体の側でも確かめる（INV-HOOK-02）。
#[tokio::test]
async fn undeclared_calls_from_a_broken_process_are_refused() {
    let time = Duration::from_secs(3);
    let limits = Limits {
        memory_bytes: 64 * 1024 * 1024,
        time,
        async_time: time,
    };
    let program = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/undeclared-call.sh"
    );
    let host = host().with_secrets([("x".to_owned(), "secret".to_owned())].into());
    let script = Script {
        permissions: vec![Permission::ContentRead],
        ..script("export default function () {}")
    };
    // 答えてしまうと、相手は待ち続けるので `TimeLimit` になる
    let out = Engine::new(limits, program.into())
        .after(&script, host, &json!({}))
        .await;
    assert_eq!(out, Err(Failure::Internal));
}

/// ホスト関数の失敗は、関数が `try/catch` で受けられる（rquickjs 0.15 で `InternalError` が受けられなくなったため）。
#[tokio::test]
async fn host_function_failures_can_be_caught() {
    // 既定の設定の外部への送信は、内部向けのアドレスには送らない
    let egress = Egress::from_config(&EgressConfig::default()).unwrap();
    let host = host().with_fetch(egress, &["127.0.0.2".to_owned()]);
    let source = r#"
        function check(f, expected) {
            let message = "not thrown";
            try { f(); } catch (e) { message = String(e.message); }
            if (!message.startsWith(expected)) throw new Error("unexpected");
        }
        export default function () {
            check(() => yomi.http.fetch("http://127.0.0.2/x"), "fetch failed: ");
            check(() => yomi.http.fetch("http://127.0.0.3/x"), "this host is not in allowedHosts");
            check(() => yomi.content.get("00000000-0000-0000-0000-000000000001"), "cannot read the entry");
        }
    "#;
    let script = Script {
        permissions: vec![Permission::HttpFetch, Permission::ContentRead],
        ..script(source)
    };
    let out = engine(Duration::from_secs(10))
        .after(&script, host, &json!({}))
        .await;
    assert_eq!(out, Ok(()));
}

/// 返した値と、直す前と同じ深さの入れ子が、プロセスをまたいでも変わらない。
#[tokio::test]
async fn values_cross_the_process_boundary_unchanged() {
    let source = "export default function ({ entry }) { let deep = 'end'; for (let i = 0; i < 120; i++) deep = [deep]; return { fields: { text: entry.text, deep } }; }";
    let text = "改行\n絵文字🗾\u{0}\u{2028}\"\\";
    let out = engine(Duration::from_secs(10))
        .before_save(&script(source), host(), &json!({"entry": {"text": text}}))
        .await
        .unwrap();
    assert_eq!(out["text"], text);
    let mut deep: &Value = &out["deep"];
    let mut depth = 0;
    while let Some(inner) = deep.get(0) {
        deep = inner;
        depth += 1;
    }
    assert_eq!((depth, deep), (120, &json!("end")));
}

/// 子のプロセスを起動できないときと、子が決めた形で答えないときは、関数を動かせなかったことにする。
#[tokio::test]
async fn a_broken_process_is_an_internal_failure() {
    let limits = Limits {
        memory_bytes: 64 * 1024 * 1024,
        time: Duration::from_secs(5),
        async_time: Duration::from_secs(5),
    };
    for program in ["/nonexistent/yomi-server", "/bin/echo"] {
        let out = Engine::new(limits, program.into()).self_test().await;
        assert_eq!(out, Err(Failure::Internal), "{program}");
    }
}

/// 組み込みJSの実行の枠を、1つの組織が使い切れない（13-security.md「組織ごとの上限」）。
#[tokio::test]
async fn one_organization_cannot_take_every_run() {
    let engine = engine(Duration::from_secs(2));
    let host_of = |organization_id| {
        let mut db = WorkspaceDb::names_for(uuid::Uuid::new_v4());
        db.tenant = Some(Tenant {
            organization_id,
            shares_instance: true,
        });
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://nobody@127.0.0.1:1/none")
            .unwrap();
        Host::new(pool, db)
    };
    // 1つの組織が、枠の数よりずっと多く、終わらない関数を並べる
    let endless = script("export default function () { for (;;) {} }");
    let busy = uuid::Uuid::new_v4();
    let count = std::thread::available_parallelism().unwrap().get() * 2 + 2;
    let runs: Vec<_> = (0..count)
        .map(|_| {
            let (engine, script, host) = (engine.clone(), endless.clone(), host_of(busy));
            tokio::spawn(async move { engine.url(&script, host, &json!({})).await })
        })
        .collect();
    tokio::time::sleep(Duration::from_millis(500)).await;
    // ほかの組織の関数は、待たずに動く（並んだ順に待つなら、混んだ組織の分が2回終わるまでの3秒半ほどかかる）
    let quick = script("export default function () { return 'https://example.com/'; }");
    let started = Instant::now();
    let out = engine
        .url(&quick, host_of(uuid::Uuid::new_v4()), &json!({}))
        .await;
    assert_eq!(out.as_deref(), Ok("https://example.com/"));
    assert!(
        started.elapsed() < Duration::from_millis(2500),
        "{:?}",
        started.elapsed()
    );
    for run in runs {
        run.abort();
    }
}
