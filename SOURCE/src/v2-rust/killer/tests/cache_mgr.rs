//! Built-in cache management (src/cache_mgr.rs, docs/CACHE.md) exit tests (i)-(vi).
//! Every test builds synthetic caches in its own temp dir; the real ~/.killer is never touched.
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime};

use killer_native::cache_mgr::{self, Config, Reason, Root};

static NEXT: AtomicUsize = AtomicUsize::new(0);

fn fresh(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "killer_cachemgr_{tag}_{}_{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

/// A file of `kb` KiB last used `days_ago` days ago.
fn put(dir: &Path, name: &str, kb: usize, days_ago: u64) -> PathBuf {
    let p = dir.join(name);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(&p, vec![b'x'; kb * 1024]).unwrap();
    let t = SystemTime::now() - Duration::from_secs(days_ago * 86_400 + 60);
    let f = fs::File::options().write(true).open(&p).unwrap();
    f.set_times(fs::FileTimes::new().set_accessed(t).set_modified(t))
        .unwrap();
    p
}

fn root(path: &Path) -> Root {
    Root {
        name: "jit",
        path: path.to_path_buf(),
        evictable: true,
        per_file: true,
        accept: None,
    }
}

fn cfg(limit_kb: u64, days: u64, auto: bool) -> Config {
    Config {
        limit: limit_kb * 1024,
        max_age: Duration::from_secs(days * 86_400),
        auto,
    }
}

fn names(p: &[cache_mgr::Eviction]) -> Vec<String> {
    p.iter()
        .map(|e| e.path.file_name().unwrap().to_string_lossy().to_string())
        .collect()
}

fn total(dir: &Path) -> u64 {
    let s = cache_mgr::scan(&[root(dir)]);
    s.entries.iter().map(|e| e.bytes).sum()
}

#[test]
fn i_over_limit_pruned_oldest_used_first() {
    let d = fresh("limit");
    put(&d, "a_oldest", 10, 5);
    put(&d, "b", 10, 4);
    put(&d, "c", 10, 3);
    put(&d, "d_newest", 10, 1);
    let log = d.join("log").join("evictions.log");
    let gone = cache_mgr::auto_prune(&[root(&d)], &cfg(25, 30, true), SystemTime::now(), Some(&log));
    assert_eq!(names(&gone), ["a_oldest", "b"]);
    assert!(gone.iter().all(|e| e.reason == Reason::Limit));
    assert!(total(&d) <= 25 * 1024);
    assert!(d.join("c").exists() && d.join("d_newest").exists());
    let text = fs::read_to_string(&log).unwrap();
    assert_eq!(text.lines().count(), 2);
    assert!(text.contains("\tlimit\t10240\t") && text.contains("a_oldest"));
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn ii_entries_older_than_max_age_removed() {
    let d = fresh("age");
    put(&d, "old1", 1, 20);
    put(&d, "sub/old2", 1, 15);
    put(&d, "fresh", 1, 2);
    let gone = cache_mgr::auto_prune(&[root(&d)], &cfg(1 << 20, 14, true), SystemTime::now(), None);
    assert_eq!(names(&gone), ["old1", "old2"]);
    assert!(gone.iter().all(|e| e.reason == Reason::Age));
    assert!(!d.join("old1").exists() && !d.join("sub/old2").exists() && d.join("fresh").exists());
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn iii_in_use_entry_kept() {
    let d = fresh("inuse");
    let keep = put(&d, "keep_me", 10, 30);
    put(&d, "other", 10, 30);
    cache_mgr::mark_in_use(&keep);
    // Old (age rule) and over limit (limit rule), yet registered in use.
    let gone = cache_mgr::auto_prune(&[root(&d)], &cfg(1, 14, true), SystemTime::now(), None);
    assert_eq!(names(&gone), ["other"]);
    assert!(keep.exists());
    // Used since the process started counts as in use too.
    let started = SystemTime::now() - Duration::from_secs(3600);
    fs::write(d.join("touched_now"), b"x").unwrap();
    let p = cache_mgr::plan(
        &cache_mgr::scan(&[root(&d)]),
        &cfg(0, 14, true),
        true,
        SystemTime::now(),
        started,
    );
    assert!(p.is_empty(), "{:?}", names(&p));
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn iv_outside_root_and_symlink_escape_refused() {
    let base = fresh("escape");
    let cache = base.join("cache");
    let outside = base.join("outside");
    let victim = put(&outside, "precious.txt", 1, 100);
    put(&cache, "entry", 1, 100);
    // A path outside the root is refused, also through `..`.
    assert!(cache_mgr::safe_remove(&cache, &victim).unwrap_err().contains("outside"));
    assert!(cache_mgr::safe_remove(&cache, &cache.join("..").join("outside").join("precious.txt")).is_err());
    assert!(cache_mgr::safe_remove(&cache, &cache).is_err());
    assert!(victim.exists());
    // A symlink inside the root pointing outside: never followed, never removed.
    #[cfg(unix)]
    let made = std::os::unix::fs::symlink(&outside, cache.join("link")).is_ok();
    #[cfg(windows)]
    let made = std::os::windows::fs::symlink_dir(&outside, cache.join("link")).is_ok();
    for per_file in [true, false] {
        let r = Root {
            per_file,
            ..root(&cache)
        };
        let s = cache_mgr::scan(std::slice::from_ref(&r));
        assert_eq!(s.refused.len(), usize::from(made));
        assert!(s.entries.iter().all(|e| !e.path.ends_with("link")));
        let p = cache_mgr::plan(&s, &cfg(0, 1, true), true, SystemTime::now(), SystemTime::now());
        cache_mgr::execute(&p, &s.refused, None);
    }
    if made {
        assert!(cache_mgr::safe_remove(&cache, &cache.join("link"))
            .unwrap_err()
            .contains("symlink"));
        assert!(fs::symlink_metadata(cache.join("link")).is_ok());
    } else {
        eprintln!("symlink creation not permitted here; symlink part skipped");
    }
    assert!(victim.exists(), "target outside the cache root must survive");
    assert!(!cache.join("entry").exists());
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn v_dry_run_matches_real_clean_and_deletes_nothing() {
    let d = fresh("dry");
    for (i, days) in [40u64, 20, 9, 8, 7, 1].iter().enumerate() {
        put(&d, &format!("e{i}"), 4, *days);
    }
    let c = cfg(10, 14, true);
    let now = SystemTime::now();
    let before = cache_mgr::scan(&[root(&d)]).entries.len();
    let dry = cache_mgr::plan(&cache_mgr::scan(&[root(&d)]), &c, false, now, now);
    assert_eq!(
        cache_mgr::scan(&[root(&d)]).entries.len(),
        before,
        "dry run deleted something"
    );
    let real = cache_mgr::plan(&cache_mgr::scan(&[root(&d)]), &c, false, now, now);
    let (n, _) = cache_mgr::execute(&real, &[], None);
    assert_eq!(names(&dry), names(&real));
    assert_eq!(names(&dry), ["e0", "e1", "e2", "e3"]);
    assert_eq!(n, 4);
    assert_eq!(cache_mgr::scan(&[root(&d)]).entries.len(), before - 4);
    // --all: same equivalence.
    let dry_all = cache_mgr::plan(&cache_mgr::scan(&[root(&d)]), &c, true, now, now);
    assert_eq!(names(&dry_all), ["e4", "e5"]);
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn vi_auto_false_prunes_nothing() {
    let d = fresh("auto");
    put(&d, "old", 10, 100);
    put(&d, "big", 10, 1);
    let toml = "[cache]\nlimit = \"1KB\"\nmax_age = \"1d\"\nauto = false\n";
    let c = cache_mgr::config_from_toml(toml).unwrap();
    assert!(!c.auto);
    let gone = cache_mgr::auto_prune(&[root(&d)], &c, SystemTime::now(), None);
    assert!(gone.is_empty());
    assert!(d.join("old").exists() && d.join("big").exists());
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn kept_roots_and_name_filter_are_never_pruned() {
    let d = fresh("kept");
    let pk = d.join("packages");
    put(&pk, "dep/main.killer", 1, 100);
    let ai = d.join("ai");
    put(&ai, "ab/cd/user_file.txt", 1, 100);
    let roots = [
        Root {
            name: "packages",
            path: pk.clone(),
            evictable: false,
            per_file: false,
            accept: None,
        },
        Root {
            name: "ai",
            path: ai.clone(),
            evictable: true,
            per_file: true,
            accept: Some(|n| n.ends_with(".kac")),
        },
    ];
    let gone = cache_mgr::auto_prune(&roots, &cfg(0, 1, true), SystemTime::now(), None);
    assert!(gone.is_empty());
    assert!(pk.join("dep/main.killer").exists() && ai.join("ab/cd/user_file.txt").exists());
    let _ = fs::remove_dir_all(&d);
}
