//! Async queue, target and cancellation regressions. Observe updates with
//! a bounded wait instead of racing fixed sleeps against a worker thread.
use super::{transport::Mock, *};
use crate::brightness::{BrightnessController, BrightnessFeedback, transaction::Driver};
use BrightnessError::*;
use std::{
    sync::atomic::Ordering,
    time::{Duration, Instant},
};
use tokio::sync::watch;

async fn until(
    rx: &mut watch::Receiver<BrightnessFeedback>,
    f: impl Fn(&BrightnessFeedback) -> bool,
) -> BrightnessFeedback {
    tokio::time::timeout(Duration::from_secs(3), rx.wait_for(f))
        .await
        .unwrap()
        .unwrap()
        .clone()
}

#[tokio::test]
async fn cached_slider_responds_under_1ms_with_write_coalescing() {
    let m = Mock::new(false);
    let ctrl = BrightnessController::start(m.clone(), Duration::from_millis(10));
    let key = Some(m.key());
    let mut rx = ctrl.subscribe();
    let now = Instant::now();
    for pct in (35..=95).rev() {
        ctrl.set(key, pct).unwrap();
    }
    assert!(now.elapsed() < Duration::from_millis(1));
    assert!(ctrl.current().result.is_err());
    let result = until(&mut rx, |v| {
        v.result.as_ref().is_ok_and(|r| r.percent() == 35)
    })
    .await;
    assert!(!result.announce);
    assert_eq!(m.writes(), vec![350]);
}

#[tokio::test]
async fn steps_before_probe_accumulate_from_current_not_100() {
    let m = Mock::new(false);
    let ctrl = BrightnessController::start(m.clone(), Duration::from_millis(3));
    let mut rx = ctrl.subscribe();
    ctrl.step(None, -5).unwrap();
    ctrl.step(None, -5).unwrap();
    assert_eq!(
        until(&mut rx, |m| m.announce)
            .await
            .result
            .unwrap()
            .percent(),
        30
    );
    assert_eq!(m.writes(), vec![300]);
    *m.0.level.lock().unwrap() = Level::checked(725, 1000).unwrap();
    ctrl.step(None, 5).unwrap();
    until(&mut rx, |v| {
        v.result.as_ref().is_ok_and(|r| r.percent() == 78)
    })
    .await;
    assert_eq!(m.writes(), vec![300, 780]);
}

#[tokio::test]
async fn no_ddc_exchange_on_startup_or_snapshot_and_no_optimistic_publication() {
    let m = Mock::new(true);
    let key = m.key();
    let ctrl = BrightnessController::start(m.clone(), Duration::from_millis(3));
    let mut rx = ctrl.subscribe();
    until(&mut rx, |v| v.target == Some(key)).await;
    assert_eq!(ctrl.current().result, Err(NotRead));
    assert_eq!(m.0.reads.load(Ordering::SeqCst), 0);
    ctrl.refresh().unwrap();
    until(&mut rx, |v| v.result.is_ok()).await;
    m.0.replaced.store(true, Ordering::SeqCst);
    ctrl.step(Some(key), 2).unwrap();
    let fail = until(&mut rx, |v| v.report_errors).await;
    assert_eq!(fail.result, Err(Changed));
    assert!(m.writes().is_empty());
    assert_eq!(m.0.reads.load(Ordering::SeqCst), 1);
    // Even an unlabelled shortcut stays bound after a disconnect.
    ctrl.step(None, 2).unwrap();
    assert_eq!(ctrl.review(m.key(), false).await, Err(Changed));
    assert!(m.writes().is_empty());
}

#[tokio::test]
async fn explicit_selection_is_required_and_refresh_does_not_switch() {
    let m = Mock::new(true);
    let old = m.key();
    m.0.fixture.display("card1-DP-1", 27, 2);
    let other = m
        .catalog()
        .devices
        .iter()
        .find(|d| d.key != old)
        .unwrap()
        .key;
    let ctrl = BrightnessController::start(m.clone(), Duration::from_millis(5));
    let mut rx = ctrl.subscribe();
    until(&mut rx, |v| v.result == Err(Ambiguous)).await;
    ctrl.step(None, 5).unwrap();
    until(&mut rx, |v| v.report_errors).await;
    assert!(m.writes().is_empty());
    ctrl.review(old, true).await.unwrap();
    assert_eq!(ctrl.review(other, false).await, Err(Changed));
    ctrl.review(other, true).await.unwrap();
    ctrl.set(Some(old), 24).unwrap();
    ctrl.set(Some(other), 55).unwrap();
    until(&mut rx, |v| {
        v.result.as_ref().is_ok_and(|r| r.percent() == 55)
    })
    .await;
    assert_eq!(*m.0.writes.lock().unwrap(), vec![(other, 550)]);
}

#[tokio::test]
async fn dropping_the_last_handle_discards_pending_gestures() {
    let m = Mock::new(false);
    let ctrl = BrightnessController::start(m.clone(), Duration::from_millis(10));
    let mut rx = ctrl.subscribe();
    until(&mut rx, |v| v.result.is_ok()).await;
    ctrl.set(Some(m.key()), 99).unwrap();
    drop(ctrl);
    tokio::time::timeout(Duration::from_secs(3), async {
        while rx.changed().await.is_ok() {}
    })
    .await
    .unwrap();
    assert!(m.writes().is_empty());
}

#[test]
fn disabled_controllers_do_not_invent_a_percent_or_a_queue() {
    for ctrl in [
        BrightnessController::unavailable(),
        BrightnessController::spawn_auto(),
    ] {
        assert_eq!(ctrl.current().result, Err(Unavailable));
        assert_eq!(ctrl.step(None, 1), Err(Unavailable));
        assert_eq!(ctrl.set(None, 99), Err(Unavailable));
    }
}

#[tokio::test]
async fn blackout_and_unrepresentable_levels_are_rejected_before_writing() {
    let m = Mock::new(false);
    let ctrl = BrightnessController::start(m.clone(), Duration::ZERO);
    let mut rx = ctrl.subscribe();
    let reading = until(&mut rx, |state| state.result.is_ok())
        .await
        .result
        .unwrap();
    for pct in [0, 101, 255] {
        assert_eq!(ctrl.set(Some(m.key()), pct), Err(InvalidLevel));
        // Validation occurs before accessing the system tree.
        assert_eq!(reading.set(pct).await, Err(InvalidLevel));
    }
    assert!(m.writes().is_empty());
}
