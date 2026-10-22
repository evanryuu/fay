//! Smoke test against the real, signed-in `meegle` CLI. Read-only, except a comment dry run.
//! Run with `cargo test --no-default-features --test tracker_meegle_live -- --ignored --nocapture`.
use fay::tracker::{Tracker, WriteMode, meegle::Meegle, registry::Trackers};

#[test]
#[ignore = "needs a signed-in meegle CLI and network access"]
fn reads_todos_and_details_from_real_meegle() {
    let meegle = Meegle::detect().expect("meegle CLI not found");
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
