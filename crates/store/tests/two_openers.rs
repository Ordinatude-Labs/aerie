//! Two openers on one fresh database file.
//!
//! The window starts its hub on a thread that opens the store, and the window's own first-run helper
//! opens the same store a moment later. Both run the migrations. This test is the race as a test.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::time::Instant;

#[test]
fn two_threads_can_open_one_fresh_database() {
    let dir = std::env::temp_dir().join(format!("aerie-two-openers-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("a scratch directory");
    let path = dir.join("hub.db");

    let started = Instant::now();
    let a = std::thread::spawn({
        let path = path.clone();
        move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("a runtime");
            runtime.block_on(async {
                let store = aerie_store::Store::open(&path).await;
                (store.is_ok(), store.err().map(|e| e.message().to_owned()))
            })
        }
    });
    let b = std::thread::spawn({
        let path = path.clone();
        move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("a runtime");
            runtime.block_on(async {
                let store = aerie_store::Store::open(&path).await;
                (store.is_ok(), store.err().map(|e| e.message().to_owned()))
            })
        }
    });
    let a = a.join().expect("the first thread");
    let b = b.join().expect("the second thread");
    eprintln!("elapsed {:?}", started.elapsed());
    eprintln!("a: {a:?}\nb: {b:?}");
    assert!(a.0, "the first opener failed: {a:?}");
    assert!(b.0, "the second opener failed: {b:?}");
    let _ = std::fs::remove_dir_all(&dir);
}
