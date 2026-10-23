//! Smoke test against the real, signed-in `meegle` CLI. Read-only, except a comment dry run.
//! Set FAY_LIVE_MEEGLE_SITE to your team's Meegle address, then run `cargo test --no-default-features --test tracker_meegle_live -- --ignored --nocapture`.
use fay::tracker::{Tracker, WriteMode, meegle::Meegle, registry::Trackers};

fn live_meegle() -> Meegle {
    let site = std::env::var("FAY_LIVE_MEEGLE_SITE").expect("FAY_LIVE_MEEGLE_SITE not set");
    Meegle::detect(&site).expect("meegle CLI not found")
}

#[test]
#[ignore = "needs a signed-in meegle CLI and network access"]
fn reads_todos_and_details_from_real_meegle() {
    let meegle = live_meegle();
    let todos = meegle.my_todos().expect("todos");
    println!("{} todos", todos.len());
    assert!(
        !todos.is_empty(),
        "the signed-in user should have at least one todo"
    );
    let with_url = todos.iter().filter(|todo| todo.url.is_some()).count();
    println!("{with_url} todos have URLs");
    assert!(with_url > 0);

    let first = &todos[0];
    let detail = meegle.item(&first.reference).expect("detail");
    println!("{}\n{:?}", detail.item.title, detail.item.url);
    assert_eq!(detail.item.reference, first.reference);
    assert_eq!(
        detail.item.url, first.url,
        "detail and todo build the same URL"
    );
    assert!(!detail.item.title.is_empty());

    let url = detail.item.url.clone().expect("detail URL");
    let resolved = meegle.resolve_url(&url).expect("resolve").expect("own URL");
    assert_eq!(
        resolved, first.reference,
        "URLs resolve back to the canonical space key"
    );

    let trackers = Trackers::new(vec![std::sync::Arc::new(meegle)]);
    let detected = trackers.detect_refs(&format!("请看 {url}，谢谢"));
    assert!(detected.failures.is_empty());
    assert_eq!(detected.refs, vec![first.reference.clone()]);

    let outcome = trackers
        .get(first.reference.tracker)
        .unwrap()
        .comment(&first.reference, "fay smoke test", WriteMode::DryRun)
        .expect("dry run");
    assert!(!outcome.executed);
}

/// Creates a real work item. Runs only when FAY_LIVE_TEMPLATE_URL is set, so `--ignored` alone never writes.
#[test]
#[ignore = "creates a real Meegle work item; needs FAY_LIVE_TEMPLATE_URL"]
fn creates_a_work_item_from_a_template() {
    let Ok(template_url) = std::env::var("FAY_LIVE_TEMPLATE_URL") else {
        println!("FAY_LIVE_TEMPLATE_URL not set; skipped");
        return;
    };
    let meegle = live_meegle();
    let template = meegle
        .resolve_url(&template_url)
        .expect("resolve")
        .expect("template URL");
    let created = meegle
        .create_from_template(
            &template,
            "[测试] fay 照模板建单，可删除",
            "fay 冒烟测试自动创建，验证复制模板字段。",
            &["Product Manager".to_string()],
            WriteMode::Execute,
        )
        .expect("create");
    println!("warnings: {:?}", created.warnings);
    let item = created.item.expect("created item");
    println!("created {:?}", item.url);
    let detail = meegle.item(&item.reference).expect("read back");
    assert_eq!(detail.item.title, "[测试] fay 照模板建单，可删除");
    println!("people: {:?}", detail.people);
    assert!(
        created.warnings.is_empty(),
        "warnings: {:?}",
        created.warnings
    );
    assert!(
        !detail.people.is_empty(),
        "roles staffed on the template are taken by the creator"
    );
}
