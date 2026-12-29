//! Unit tests for Omni-Ray app icon path cache, atomic decode permit, and safe icon resolution.

use std::os::unix::fs::symlink;
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Barrier};
use std::time::Duration;

use super::*;

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

const BIDI_CONTROLS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
    '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
    '\u{2068}', '\u{2069}', '\u{FEFF}',
];

const UNICODE_WS_NON_CTRL: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}',
    '\u{2005}', '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}',
    '\u{2029}', '\u{202F}', '\u{205F}', '\u{3000}',
];

fn c0_c1_controls() -> Vec<char> {
    let mut out = Vec::with_capacity(65);
    for c in '\u{0000}'..='\u{001F}' {
        out.push(c);
    }
    out.push('\u{007F}');
    for c in '\u{0080}'..='\u{009F}' {
        out.push(c);
    }
    out
}

fn app_item(id: &str, icon: Option<&str>) -> OmniItem {
    OmniItem::App(Box::new(DesktopAppEntry {
        desktop_id: id.to_string(),
        desktop_path: PathBuf::from(format!("/usr/share/applications/{id}")),
        name_en: id.to_string(),
        name_zh: None,
        generic_name: None,
        comment_en: None,
        comment_zh: None,
        icon: icon.map(str::to_string),
        exec_raw: "true".to_string(),
        exec_argv: vec!["true".to_string()],
        working_dir: None,
        terminal: false,
        categories: Vec::new(),
        keywords: Vec::new(),
        startup_wm_class: None,
        prefers_dgpu: false,
    }))
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum DecodeAttempt<T> {
    Hit(T),
    Failed,
    Busy,
}

fn decode_and_store_with<T: Clone>(
    path: &Path,
    cache: &Mutex<IconPathCache<T>>,
    decode_fn: impl FnOnce(&Path) -> Option<T>,
) -> Option<T> {
    if let Ok(guard) = cache.lock() {
        match guard.lookup(path) {
            PathCacheLookup::Hit(val) => return Some(val),
            PathCacheLookup::Failed => return None,
            PathCacheLookup::Miss => {}
        }
    }
    let decoded = decode_fn(path);
    if let Ok(mut guard) = cache.lock() {
        if let Some(ref val) = decoded {
            guard.insert_positive(path.to_path_buf(), val.clone());
        } else {
            guard.insert_negative(path.to_path_buf());
        }
    }
    decoded
}

fn decode_path_cached_with<T: Clone>(
    path: &Path,
    cache: &Mutex<IconPathCache<T>>,
    in_flight: &AtomicUsize,
    max_in_flight: usize,
    decode_fn: impl FnOnce(&Path) -> Option<T>,
) -> DecodeAttempt<T> {
    if let Ok(guard) = cache.lock() {
        match guard.lookup(path) {
            PathCacheLookup::Hit(val) => return DecodeAttempt::Hit(val),
            PathCacheLookup::Failed => return DecodeAttempt::Failed,
            PathCacheLookup::Miss => {}
        }
    }
    let Some(_permit) = InFlightPermit::try_acquire(in_flight, max_in_flight) else {
        return DecodeAttempt::Busy;
    };
    match decode_and_store_with(path, cache, decode_fn) {
        Some(val) => DecodeAttempt::Hit(val),
        None => DecodeAttempt::Failed,
    }
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "niridesk-omni-icons-{tag}-{}-{seq}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::create_dir_all(&dir);
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn icon_path_cache_bounds_positive_and_negative_entries_fifo() {
    let mut cache = IconPathCache::new(2, 2);
    let p1 = PathBuf::from("/icons/a.svg");
    let p2 = PathBuf::from("/icons/b.svg");
    let p3 = PathBuf::from("/icons/c.svg");
    let f1 = PathBuf::from("/icons/bad1.svg");
    let f2 = PathBuf::from("/icons/bad2.svg");
    let f3 = PathBuf::from("/icons/bad3.svg");

    assert_eq!(cache.lookup(&p1), PathCacheLookup::Miss);
    cache.insert_positive(p1.clone(), 1_u8);
    cache.insert_positive(p2.clone(), 2);
    // Updating p1 moves it to the back so p2 evicts next.
    cache.insert_positive(p1.clone(), 10);
    cache.insert_positive(p3.clone(), 3);
    assert_eq!(cache.lookup(&p2), PathCacheLookup::Miss);
    assert_eq!(cache.lookup(&p1), PathCacheLookup::Hit(10));
    assert_eq!(cache.lookup(&p3), PathCacheLookup::Hit(3));

    // Negative cache cannot overwrite a positive entry.
    cache.insert_negative(p1.clone());
    assert_eq!(cache.lookup(&p1), PathCacheLookup::Hit(10));

    // Negative cache enforces FIFO bound.
    cache.insert_negative(f1.clone());
    cache.insert_negative(f2.clone());
    cache.insert_negative(f3.clone());
    assert_eq!(cache.lookup(&f1), PathCacheLookup::Miss);
    assert_eq!(cache.lookup(&f2), PathCacheLookup::Failed);
    assert_eq!(cache.lookup(&f3), PathCacheLookup::Failed);

    // Positive insertion clears a matching negative entry.
    let mut zero_cap = IconPathCache::<u8>::new(0, 0);
    zero_cap.insert_positive(p1.clone(), 1);
    zero_cap.insert_negative(f1.clone());
    assert_eq!(zero_cap.lookup(&p1), PathCacheLookup::Miss);
    assert_eq!(zero_cap.lookup(&f1), PathCacheLookup::Miss);
}

#[test]
fn in_flight_permit_enforces_limit_and_releases_on_drop() {
    let counter = AtomicUsize::new(0);
    assert!(InFlightPermit::try_acquire(&counter, 0).is_none());

    let p1 = InFlightPermit::try_acquire(&counter, 2);
    assert!(p1.is_some());
    assert_eq!(counter.load(Ordering::Acquire), 1);

    let p2 = InFlightPermit::try_acquire(&counter, 2);
    assert!(p2.is_some());
    assert_eq!(counter.load(Ordering::Acquire), 2);
    assert!(InFlightPermit::try_acquire(&counter, 2).is_none());

    drop(p1);
    assert_eq!(counter.load(Ordering::Acquire), 1);
    let p3 = InFlightPermit::try_acquire(&counter, 2);
    assert!(p3.is_some());
    drop((p2, p3));
    assert_eq!(counter.load(Ordering::Acquire), 0);
}

#[test]
fn decode_path_cached_with_skips_redecode_on_hit_negative_and_busy() {
    let cache = Mutex::new(IconPathCache::new(4, 4));
    let in_flight = AtomicUsize::new(0);
    let calls = AtomicUsize::new(0);
    let ok_path = Path::new("/icons/ok.svg");
    let bad_path = Path::new("/icons/bad.svg");

    // Positive miss -> decode once -> subsequent calls hit without calling decode_fn.
    let first = decode_path_cached_with(ok_path, &cache, &in_flight, 1, |_| {
        calls.fetch_add(1, Ordering::Relaxed);
        Some(42_u32)
    });
    assert_eq!(first, DecodeAttempt::Hit(42));
    let second = decode_path_cached_with(ok_path, &cache, &in_flight, 1, |_| {
        calls.fetch_add(1, Ordering::Relaxed);
        Some(99)
    });
    assert_eq!(second, DecodeAttempt::Hit(42));
    assert_eq!(calls.load(Ordering::Relaxed), 1);

    // Negative miss -> decode once -> subsequent calls return Failed without decoding.
    let bad1 = decode_path_cached_with(bad_path, &cache, &in_flight, 1, |_| {
        calls.fetch_add(1, Ordering::Relaxed);
        None
    });
    assert_eq!(bad1, DecodeAttempt::Failed);
    let bad2 = decode_path_cached_with(bad_path, &cache, &in_flight, 1, |_| {
        calls.fetch_add(1, Ordering::Relaxed);
        Some(7)
    });
    assert_eq!(bad2, DecodeAttempt::Failed);
    assert_eq!(calls.load(Ordering::Relaxed), 2);

    // Busy slot does not invoke decode_fn and does not negative-cache the path.
    let held = InFlightPermit::try_acquire(&in_flight, 1);
    assert!(held.is_some());
    let uncached = Path::new("/icons/wait.svg");
    let busy = decode_path_cached_with(uncached, &cache, &in_flight, 1, |_| {
        calls.fetch_add(1, Ordering::Relaxed);
        Some(1)
    });
    assert_eq!(busy, DecodeAttempt::Busy);
    assert_eq!(calls.load(Ordering::Relaxed), 2);
    drop(held);
    let after = decode_path_cached_with(uncached, &cache, &in_flight, 1, |_| {
        calls.fetch_add(1, Ordering::Relaxed);
        Some(55)
    });
    assert_eq!(after, DecodeAttempt::Hit(55));
    assert_eq!(calls.load(Ordering::Relaxed), 3);
}

#[test]
fn decode_path_cached_with_bounds_concurrent_decodes_across_threads() {
    let cache = Arc::new(Mutex::new(IconPathCache::new(8, 8)));
    let in_flight = Arc::new(AtomicUsize::new(0));
    let active = Arc::new(AtomicUsize::new(0));
    let peak = Arc::new(AtomicUsize::new(0));
    let barrier = Arc::new(Barrier::new(6));
    let mut handles = Vec::new();

    for i in 0..6 {
        let cache_c = Arc::clone(&cache);
        let in_flight_c = Arc::clone(&in_flight);
        let active_c = Arc::clone(&active);
        let peak_c = Arc::clone(&peak);
        let barrier_c = Arc::clone(&barrier);
        handles.push(std::thread::spawn(move || {
            let p = PathBuf::from(format!("/icons/item-{i}.svg"));
            barrier_c.wait();
            decode_path_cached_with(&p, &cache_c, &in_flight_c, 1, |_| {
                let cur = active_c.fetch_add(1, Ordering::AcqRel) + 1;
                peak_c.fetch_max(cur, Ordering::AcqRel);
                std::thread::sleep(Duration::from_millis(15));
                active_c.fetch_sub(1, Ordering::AcqRel);
                Some(i)
            })
        }));
    }

    let mut hits = 0usize;
    let mut busy = 0usize;
    for h in handles {
        match h.join() {
            Ok(DecodeAttempt::Hit(_)) => hits += 1,
            Ok(DecodeAttempt::Busy) => busy += 1,
            Ok(DecodeAttempt::Failed) | Err(_) => panic!("unexpected decode outcome"),
        }
    }
    assert_eq!(peak.load(Ordering::Acquire), 1);
    assert_eq!(hits, 1);
    assert_eq!(busy, 5);
    assert_eq!(in_flight.load(Ordering::Acquire), 0);
}

#[test]
fn decode_icon_bitmap_from_path_handles_svg_symlink_and_safety_guards() {
    let dir = TempDir::new("svg-safety");
    let svg_body = br##"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32"><rect width="32" height="32" fill="#39c5bb"/></svg>"##;
    let svg_path = dir.0.join("valid.svg");
    let svg_link = dir.0.join("link.svg");
    let dangling = dir.0.join("dangling.svg");
    let txt_path = dir.0.join("notes.txt");
    let empty_svg = dir.0.join("empty.svg");
    let big_svg = dir.0.join("big.svg");
    let bad_target_link = dir.0.join("escape.svg");

    let _ = std::fs::write(&svg_path, svg_body);
    let _ = std::fs::write(&txt_path, svg_body);
    let _ = std::fs::write(&empty_svg, b"");
    let _ = std::fs::write(&big_svg, vec![b' '; 2 * 1024 * 1024 + 16]);
    let _ = symlink(&svg_path, &svg_link);
    let _ = symlink(dir.0.join("missing.svg"), &dangling);
    let _ = symlink(&txt_path, &bad_target_link);

    let bmp = decode_icon_bitmap_from_path(&svg_path);
    assert!(bmp.is_some());
    if let Some(bmp) = bmp {
        assert_eq!((bmp.width, bmp.height), (48, 48));
        assert!(bmp.has_alpha);
        assert_eq!(bmp.rowstride, 48 * 4);
        assert_eq!(bmp.pixels.len(), 48 * 48 * 4);
    }
    assert!(decode_icon_bitmap_from_path(&svg_link).is_some());

    // Reject unsafe or invalid paths cleanly without decoding.
    assert!(decode_icon_bitmap_from_path(&dangling).is_none());
    assert!(decode_icon_bitmap_from_path(&bad_target_link).is_none());
    assert!(decode_icon_bitmap_from_path(&txt_path).is_none());
    assert!(decode_icon_bitmap_from_path(&empty_svg).is_none());
    assert!(decode_icon_bitmap_from_path(&big_svg).is_none());
    assert!(decode_icon_bitmap_from_path(&dir.0).is_none());
    assert!(decode_icon_bitmap_from_path(Path::new("relative.svg")).is_none());
    assert!(decode_icon_bitmap_from_path(&dir.0.join("../valid.svg")).is_none());
    assert!(decode_icon_bitmap_from_path(Path::new("/tmp/bad\0.svg")).is_none());
}

#[test]
fn insert_failed_name_caps_at_max_failed_app_icons() {
    let mut failed = HashSet::new();
    for i in 0..MAX_FAILED_APP_ICONS {
        insert_failed_name(&mut failed, format!("missing-icon-{i}"));
    }
    assert_eq!(failed.len(), MAX_FAILED_APP_ICONS);

    // Duplicates and overflow entries beyond MAX_FAILED_APP_ICONS must be ignored.
    insert_failed_name(&mut failed, "missing-icon-0".to_string());
    insert_failed_name(&mut failed, "overflow-icon".to_string());
    assert_eq!(failed.len(), MAX_FAILED_APP_ICONS);
    assert!(!failed.contains("overflow-icon"));
}

#[test]
fn icon_path_cache_handles_positive_clearing_negative_and_asymmetric_caps() {
    let p1 = PathBuf::from("/icons/one.svg");
    let p2 = PathBuf::from("/icons/two.svg");

    // `pos_cap == 0` still removes a previously cached negative entry on positive insert.
    let mut zero_pos = IconPathCache::<u8>::new(0, 2);
    zero_pos.insert_negative(p1.clone());
    assert_eq!(zero_pos.lookup(&p1), PathCacheLookup::Failed);
    zero_pos.insert_positive(p1.clone(), 9);
    assert_eq!(zero_pos.lookup(&p1), PathCacheLookup::Miss);

    // `neg_cap == 0` stores positives up to cap and ignores negatives.
    let mut zero_neg = IconPathCache::<u8>::new(1, 0);
    zero_neg.insert_negative(p1.clone());
    assert_eq!(zero_neg.lookup(&p1), PathCacheLookup::Miss);
    zero_neg.insert_positive(p1.clone(), 1);
    zero_neg.insert_positive(p1.clone(), 2);
    assert_eq!(zero_neg.lookup(&p1), PathCacheLookup::Hit(2));
    zero_neg.insert_positive(p2.clone(), 3);
    assert_eq!(zero_neg.lookup(&p1), PathCacheLookup::Miss);
    assert_eq!(zero_neg.lookup(&p2), PathCacheLookup::Hit(3));

    // Positive insertion on a normal cache clears matching negative entry cleanly.
    let mut mixed = IconPathCache::<u8>::new(2, 2);
    mixed.insert_negative(p1.clone());
    assert_eq!(mixed.lookup(&p1), PathCacheLookup::Failed);
    mixed.insert_positive(p1.clone(), 42);
    assert_eq!(mixed.lookup(&p1), PathCacheLookup::Hit(42));
}

#[test]
fn enqueue_missing_lazy_icons_filters_variants_symbolic_duplicates_and_caps() {
    let mut failed = HashSet::new();
    failed.insert("broken-app".to_string());
    let mut queue = VecDeque::new();
    let mut queued = HashSet::new();
    queued.insert("already-queued".to_string());

    let items = vec![
        OmniItem::Calc(niridesk_sys::OmniEvalResult {
            primary_output: "2".to_string(),
            subtitle: "1+1".to_string(),
            color: None,
        }),
        app_item("no-icon.desktop", None),
        app_item("empty.desktop", Some("")),
        app_item("sym.desktop", Some("network-wired-symbolic")),
        app_item("cached.desktop", Some("already-cached")),
        app_item("failed.desktop", Some("broken-app")),
        app_item("queued.desktop", Some("already-queued")),
        app_item("ok1.desktop", Some("firefox")),
        app_item("ok1-dup.desktop", Some("firefox")),
        app_item("ok2.desktop", Some("alacritty")),
    ];

    let added = enqueue_missing_lazy_icons(
        &items,
        &[],
        |name| name == "already-cached",
        &failed,
        &mut queue,
        &mut queued,
    );
    assert_eq!(added, 2);
    assert_eq!(queue, VecDeque::from(["firefox".to_string(), "alacritty".to_string()]));

    // Bound outstanding requests independently from the resident FIFO cache.
    let mut q_full = VecDeque::from_iter((0..APP_ICON_CACHE_CAP).map(|k| format!("icon-{k}")));
    let mut set_full = HashSet::new();
    let added_full = enqueue_missing_lazy_icons(
        &items,
        &[],
        |_| false,
        &HashSet::new(),
        &mut q_full,
        &mut set_full,
    );
    assert_eq!(added_full, 0);
    assert_eq!(q_full.len(), APP_ICON_CACHE_CAP);
    q_full.pop_front();
    let added_one = enqueue_missing_lazy_icons(
        &items,
        &[],
        |_| false,
        &HashSet::new(),
        &mut q_full,
        &mut set_full,
    );
    assert_eq!(added_one, 1);
    assert_eq!(q_full.len(), APP_ICON_CACHE_CAP);
}

#[test]
fn enqueue_missing_lazy_icons_and_cache_handle_unicode_bidi_controls_and_whitespace() {
    let ctrls = c0_c1_controls();
    assert_eq!(ctrls.len(), 65);
    assert_eq!(BIDI_CONTROLS.len(), 17);
    assert_eq!(UNICODE_WS_NON_CTRL.len(), 18);

    let all_weird: Vec<char> = ctrls
        .into_iter()
        .chain(BIDI_CONTROLS)
        .chain(UNICODE_WS_NON_CTRL)
        .collect();
    assert_eq!(all_weird.len(), 100);

    let mut queue = VecDeque::new();
    let mut queued = HashSet::new();
    let mut items = Vec::with_capacity(all_weird.len() + 1);
    for (idx, ch) in all_weird.iter().enumerate() {
        items.push(app_item(
            &format!("weird-{idx}.desktop"),
            Some(&format!("{ch}icon-{idx}")),
        ));
    }
    // `-symbolic` suffix is still filtered even if preceded by bidi/control chars.
    items.push(app_item("sym-bidi.desktop", Some("\u{202e}evil-symbolic")));

    // Control, Bidi/format, and non-ASCII whitespace icon names are rejected before queueing.
    let added = enqueue_missing_lazy_icons(&items, &[], |_| false, &HashSet::new(), &mut queue, &mut queued);
    assert_eq!(added, 0);
    assert!(queue.is_empty());
    assert!(!queued.contains("\u{202e}evil-symbolic"));

    // Valid names and custom paths containing plain ASCII spaces remain accepted.
    let ok_items = [app_item("space.desktop", Some("/opt/My App/icon.png"))];
    assert_eq!(enqueue_missing_lazy_icons(&ok_items, &[], |_| false, &HashSet::new(), &mut queue, &mut queued), 1);

    // Verify `IconPathCache` and `decode_icon_bitmap_from_path` handle all 100 chars without panic.
    let mut cache = IconPathCache::<u8>::new(128, 128);
    for (idx, ch) in all_weird.iter().enumerate() {
        let p = PathBuf::from(format!("/icons/{ch}name-{idx}.svg"));
        cache.insert_positive(p.clone(), idx as u8);
        assert_eq!(cache.lookup(&p), PathCacheLookup::Hit(idx as u8));
        assert!(decode_icon_bitmap_from_path(&p).is_none());
    }
}

#[test]
fn in_flight_permit_handles_saturation_and_over_limit_counter() {
    let saturated = AtomicUsize::new(5);
    assert!(InFlightPermit::try_acquire(&saturated, 2).is_none());
    assert_eq!(saturated.load(Ordering::Acquire), 5);

    let max_limit = AtomicUsize::new(0);
    let permit = InFlightPermit::try_acquire(&max_limit, usize::MAX);
    assert!(permit.is_some());
    assert_eq!(max_limit.load(Ordering::Acquire), 1);
    drop(permit);
    assert_eq!(max_limit.load(Ordering::Acquire), 0);
}

#[test]
fn decode_icon_bitmap_from_path_handles_corrupt_case_and_symlink_chain() {
    let dir = TempDir::new("decode-edges");
    let svg_body = br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16"><rect width="16" height="16" fill="#39c5bb"/></svg>"##;

    let upper_svg = dir.0.join("ICON.SVG");
    let chain_1 = dir.0.join("chain1.svg");
    let chain_2 = dir.0.join("chain2.svg");
    let dir_link = dir.0.join("dir_link.svg");
    let corrupt_png = dir.0.join("corrupt.png");
    let corrupt_svg = dir.0.join("corrupt.svg");
    let bad_ext = dir.0.join("icon.pdf");
    let no_ext = dir.0.join("iconfile");

    let _ = std::fs::write(&upper_svg, svg_body);
    let _ = symlink(&upper_svg, &chain_1);
    let _ = symlink(&chain_1, &chain_2);
    let _ = symlink(&dir.0, &dir_link);
    let _ = std::fs::write(&corrupt_png, b"not-a-valid-png");
    let _ = std::fs::write(&corrupt_svg, b"<svg><unclosed");
    let _ = std::fs::write(&bad_ext, svg_body);
    let _ = std::fs::write(&no_ext, svg_body);

    assert!(decode_icon_bitmap_from_path(&upper_svg).is_some());
    assert!(decode_icon_bitmap_from_path(&chain_2).is_some());

    assert!(decode_icon_bitmap_from_path(&dir_link).is_none());
    assert!(decode_icon_bitmap_from_path(&corrupt_png).is_none());
    assert!(decode_icon_bitmap_from_path(&corrupt_svg).is_none());
    assert!(decode_icon_bitmap_from_path(&bad_ext).is_none());
    assert!(decode_icon_bitmap_from_path(&no_ext).is_none());
}
