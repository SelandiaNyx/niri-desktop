//! Timer inventory and compatibility API. The service transaction owns all mutations.
//! Keep the dashboard's small timer-only query. The Studio service controller already
//! has a combined catalog, so it only needs the schedule (one bounded extra read).
//! Automatic startup and current activity are independent. Running a task resolves its
//! actual Unit and Triggers properties instead of guessing a service from the timer name.

use std::collections::{HashMap, HashSet};

use super::current_unix_usec;
use super::timers_parse::{
    SystemdTimerInfo, TimerScope, is_protected_critical_system_timer, is_valid_timer_unit,
    parse_timer_units_state_json, parse_timers_json, parse_timers_text,
};
use crate::system_ops::{SystemOpsError, SystemdUnitAction};
#[cfg(test)]
use crate::systemd_ctrl::build_systemd_control_invocation;
use crate::systemd_ctrl::{
    ServiceError, apply_service_action, control_systemd_unit, list_systemd_unit_enablement,
    lookup_unit_enablement, prepare_timer_run, read_systemctl,
};

const MAX_TIMER_OUTPUT_BYTES: usize = 2 * 1024 * 1024;

pub async fn list_timer_schedules(
    scope: TimerScope,
) -> Result<Vec<SystemdTimerInfo>, ServiceError> {
    let user = scope.is_user();
    let response = read_systemctl(
        user,
        &["list-timers", "--all", "--output=json"],
        MAX_TIMER_OUTPUT_BYTES,
    )
    .await;
    if let Ok(raw) = response
        && let Ok(parsed) = parse_timers_json(&raw, scope, current_unix_usec())
    {
        return Ok(parsed);
    }
    let fallback = read_systemctl(user, &["list-timers", "--all"], MAX_TIMER_OUTPUT_BYTES).await?;
    Ok(parse_timers_text(&fallback, scope))
}

/// Dashboard compatibility. An unavailable runtime is never advertised as inactive.
pub async fn list_systemd_timers(scope: TimerScope) -> Vec<SystemdTimerInfo> {
    let user_scope = scope.is_user();
    let (schedules, runtime, enable_map) = tokio::join!(
        list_timer_schedules(scope),
        read_systemctl(
            user_scope,
            &["list-units", "--type=timer", "--all", "--output=json"],
            MAX_TIMER_OUTPUT_BYTES
        ),
        list_systemd_unit_enablement(user_scope)
    );
    let mut timers = schedules.unwrap_or_default();
    let unit_states = runtime
        .as_deref()
        .map(parse_timer_units_state_json)
        .unwrap_or_else(|_| HashMap::new());

    let mut seen: HashSet<String> = HashSet::with_capacity(timers.len() + enable_map.len());
    for timer in &mut timers {
        seen.insert(timer.unit.clone());
        if let Some((active, sub, desc)) = unit_states.get(&timer.unit) {
            timer.active_state = active.clone();
            timer.sub_state = sub.clone();
            if timer.description.is_empty() {
                timer.description = desc.clone();
            }
        }
        if let Some(en) = lookup_unit_enablement(&enable_map, &timer.unit) {
            timer.enabled_state = en.to_string();
        }
    }

    // Include non-template `.timer` unit files present on disk that are inactive/disabled and
    // therefore absent from `list-timers --all` (e.g. disabled optional Arch timers).
    for (unit, en_state) in &enable_map {
        if unit.ends_with(".timer")
            && !unit.contains("@.")
            && is_valid_timer_unit(unit)
            && !seen.contains(unit)
        {
            let (active_state, sub_state, description) = unit_states
                .get(unit)
                .cloned()
                .unwrap_or_else(|| ("unknown".to_string(), String::new(), String::new()));
            let is_protected = !user_scope && is_protected_critical_system_timer(unit);
            timers.push(SystemdTimerInfo {
                unit: unit.clone(),
                // A filename alone cannot tell us whether the timer sets Unit=.
                activates: String::new(),
                scope,
                next_unix_usec: None,
                left_usec: None,
                last_unix_usec: None,
                passed_usec: None,
                next_text: None,
                left_text: None,
                last_text: None,
                passed_text: None,
                active_state,
                sub_state,
                enabled_state: en_state.clone(),
                description,
                is_protected,
            });
        }
    }

    timers.sort_by(|a, b| {
        let a_has_next = a.next_unix_usec.is_some() || a.next_text.is_some();
        let b_has_next = b.next_unix_usec.is_some() || b.next_text.is_some();
        b_has_next
            .cmp(&a_has_next)
            .then_with(|| a.next_unix_usec.cmp(&b.next_unix_usec))
            .then_with(|| a.unit.cmp(&b.unit))
    });
    timers
}

#[cfg(test)]
pub(super) fn build_toggle_timer_invocation(
    scope: TimerScope,
    unit: &str,
    enable: bool,
) -> Result<(&'static str, Vec<String>), SystemOpsError> {
    if !is_valid_timer_unit(unit) {
        return Err(ServiceError::Invalid.into());
    }
    build_systemd_control_invocation(
        unit,
        scope.is_user(),
        if enable {
            SystemdUnitAction::Enable
        } else {
            SystemdUnitAction::Disable
        },
    )
}

/// Pure argv preview for an already resolved activation service. The execution
/// entry point requires a timer, not an arbitrary service supplied by the caller.
#[cfg(test)]
pub(super) fn build_trigger_timer_now_invocation(
    scope: TimerScope,
    activates_unit: &str,
) -> Result<(&'static str, Vec<String>), SystemOpsError> {
    if !activates_unit.ends_with(".service") {
        return Err(ServiceError::Invalid.into());
    }
    build_systemd_control_invocation(activates_unit, scope.is_user(), SystemdUnitAction::Start)
}

pub async fn toggle_timer_enabled(
    scope: TimerScope,
    unit: &str,
    enable: bool,
) -> Result<(), SystemOpsError> {
    if !is_valid_timer_unit(unit) {
        return Err(ServiceError::Invalid.into());
    }
    control_systemd_unit(
        unit,
        scope.is_user(),
        if enable {
            SystemdUnitAction::Enable
        } else {
            SystemdUnitAction::Disable
        },
    )
    .await
}

pub async fn trigger_timer_now(scope: TimerScope, timer: &str) -> Result<(), SystemOpsError> {
    let plan = prepare_timer_run(timer, scope.is_user()).await?;
    apply_service_action(plan).await.result.map_err(Into::into)
}
