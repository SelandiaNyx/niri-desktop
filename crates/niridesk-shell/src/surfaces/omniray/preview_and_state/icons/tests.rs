//! Unit tests for Omni-Ray app icon path cache, atomic decode permit, and safe icon resolution.

use std::os::unix::fs::symlink;
use std::sync::{Arc, Barrier};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::*;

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
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!(
            "niridesk-omni-icons-{tag}-{}-{nanos}",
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
