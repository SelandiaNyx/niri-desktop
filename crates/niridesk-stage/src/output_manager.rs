//! Per-output multi-monitor registry, placement policy solver, and surface reconciliation planner
//! for `niridesk-stage`.
//!
//! # Responsibilities
//! - Tracks connected `wl_output` v4 objects keyed by registry name (connector name, description,
//!   logical dimensions, refresh rate, integer & fractional scale).
//! - Resolves target rail output(s) under [`StageRailOutputPolicy::{Primary, Focused, All}`].
//! - Computes deterministic secondary `Layer::Background` and `Layer::Top` surface add/remove plans
//!   so single-output compositors allocate **0** extra surfaces and multi-output hotplug reconciles
//!   without leaking EGL or Wayland proxies.
//!
//! # Non-Responsibilities
//! - Does NOT create Wayland surfaces or EGL contexts (handled by `wayland_host::multi_output`).
//! - Does NOT hardcode connector names, refresh rates, or monitor counts (`AGENTS.md` Rule 1).

use std::collections::BTreeMap;

use niridesk_ipc::stage::{StageOutputInfo, StageRailOutputPolicy};

/// Per-output metadata discovered via `wl_output` v4 and `wp_fractional_scale_v1`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputDescriptor {
    pub registry_name: u32,
    pub connector_name: Option<String>,
    pub description: Option<String>,
    pub logical_w: i32,
    pub logical_h: i32,
    pub refresh_mhz: i32,
    pub integer_scale: i32,
    pub fractional_scale_120: u32,
    pub done: bool,
}

impl OutputDescriptor {
    pub fn new(registry_name: u32) -> Self {
        Self {
            registry_name,
            connector_name: None,
            description: None,
            logical_w: 1920,
            logical_h: 1080,
            refresh_mhz: 60_000,
            integer_scale: 1,
            fractional_scale_120: 120,
            done: false,
        }
    }

    /// Physical pixel dimensions scaled by this output's fractional scale (`scale / 120`).
    pub fn phys_size(&self, logical_w: i32, logical_h: i32) -> (i32, i32) {
        let scale = f64::from(self.fractional_scale_120.max(60)) / 120.0;
        let pw = (f64::from(logical_w.max(1)) * scale).round().max(1.0) as i32;
        let ph = (f64::from(logical_h.max(1)) * scale).round().max(1.0) as i32;
        (pw, ph)
    }

    pub fn to_ipc_info(&self) -> StageOutputInfo {
        StageOutputInfo {
            registry_name: self.registry_name,
            connector: self.connector_name.clone(),
            logical_w: self.logical_w,
            logical_h: self.logical_h,
            scale_120: self.fractional_scale_120,
            refresh_mhz: self.refresh_mhz,
        }
    }
}

/// Deterministic reconciliation delta for secondary `wl_output`-bound Stage surfaces.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OutputReconcilePlan {
    pub bg_to_add: Vec<u32>,
    pub bg_to_remove: Vec<u32>,
    pub rail_to_add: Vec<u32>,
    pub rail_to_remove: Vec<u32>,
}

impl OutputReconcilePlan {
    pub fn is_empty(&self) -> bool {
        self.bg_to_add.is_empty()
            && self.bg_to_remove.is_empty()
            && self.rail_to_add.is_empty()
            && self.rail_to_remove.is_empty()
    }
}

/// Pure stateful multi-monitor output manager decoupled from Wayland/EGL handles.
#[derive(Debug, Clone, Default)]
pub struct OutputManager {
    outputs: BTreeMap<u32, OutputDescriptor>,
    policy: StageRailOutputPolicy,
    primary_output_name: Option<String>,
    focused_output_name: Option<String>,
}

impl OutputManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register_output(&mut self, registry_name: u32) {
        self.outputs
            .entry(registry_name)
            .or_insert_with(|| OutputDescriptor::new(registry_name));
    }

    pub fn remove_output(&mut self, registry_name: u32) -> bool {
        self.outputs.remove(&registry_name).is_some()
    }

    pub fn update_name(&mut self, registry_name: u32, name: String) {
        let entry = self
            .outputs
            .entry(registry_name)
            .or_insert_with(|| OutputDescriptor::new(registry_name));
        let clean = name.trim();
        entry.connector_name = (!clean.is_empty()).then(|| clean.to_string());
    }

    pub fn update_description(&mut self, registry_name: u32, description: String) {
        let entry = self
            .outputs
            .entry(registry_name)
            .or_insert_with(|| OutputDescriptor::new(registry_name));
        let clean = description.trim();
        entry.description = (!clean.is_empty()).then(|| clean.to_string());
    }

    pub fn update_mode(&mut self, registry_name: u32, width: i32, height: i32, refresh_mhz: i32) {
        let entry = self
            .outputs
            .entry(registry_name)
            .or_insert_with(|| OutputDescriptor::new(registry_name));
        if width > 0 {
            entry.logical_w = width;
        }
        if height > 0 {
            entry.logical_h = height;
        }
        if refresh_mhz > 0 {
            entry.refresh_mhz = refresh_mhz;
        }
    }

    pub fn update_integer_scale(&mut self, registry_name: u32, factor: i32, has_fractional_mgr: bool) {
        let entry = self
            .outputs
            .entry(registry_name)
            .or_insert_with(|| OutputDescriptor::new(registry_name));
        let clamped = factor.clamp(1, 4);
        entry.integer_scale = clamped;
        if !has_fractional_mgr {
            entry.fractional_scale_120 = (clamped as u32) * 120;
        }
    }

    pub fn update_fractional_scale(&mut self, registry_name: u32, scale_120: u32) -> bool {
        if scale_120 == 0 {
            return false;
        }
        let entry = self
            .outputs
            .entry(registry_name)
            .or_insert_with(|| OutputDescriptor::new(registry_name));
        if entry.fractional_scale_120 == scale_120 {
            return false;
        }
        entry.fractional_scale_120 = scale_120;
        true
    }

    pub fn mark_done(&mut self, registry_name: u32) {
        if let Some(entry) = self.outputs.get_mut(&registry_name) {
            entry.done = true;
        }
    }

    pub fn set_policy(
        &mut self,
        policy: StageRailOutputPolicy,
        primary_output: Option<String>,
        focused_output: Option<String>,
    ) {
        self.policy = policy;
        self.primary_output_name = primary_output.and_then(|s| {
            let t = s.trim();
            (!t.is_empty()).then(|| t.to_string())
        });
        self.focused_output_name = focused_output.and_then(|s| {
            let t = s.trim();
            (!t.is_empty()).then(|| t.to_string())
        });
    }

    pub fn policy(&self) -> StageRailOutputPolicy {
        self.policy
    }

    pub fn len(&self) -> usize {
        self.outputs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.outputs.is_empty()
    }

    pub fn get(&self, registry_name: u32) -> Option<&OutputDescriptor> {
        self.outputs.get(&registry_name)
    }

    fn find_by_connector(&self, connector: &str) -> Option<u32> {
        self.outputs
            .values()
            .find(|o| {
                o.connector_name
                    .as_deref()
                    .is_some_and(|name| name.eq_ignore_ascii_case(connector))
            })
            .map(|o| o.registry_name)
    }

    /// Resolve the authoritative primary output registry ID (falls back to first registered).
    pub fn primary_registry_name(&self) -> Option<u32> {
        if let Some(name) = self.primary_output_name.as_deref()
            && let Some(reg) = self.find_by_connector(name)
        {
            return Some(reg);
        }
        self.outputs.keys().next().copied()
    }

    /// Resolve which output registry ID(s) should host an optical rail under the active policy.
    pub fn resolve_rail_target_outputs(&self) -> Vec<u32> {
        if self.outputs.is_empty() {
            return Vec::new();
        }
        match self.policy {
            StageRailOutputPolicy::Primary => self.primary_registry_name().into_iter().collect(),
            StageRailOutputPolicy::Focused => {
                let target = self
                    .focused_output_name
                    .as_deref()
                    .and_then(|name| self.find_by_connector(name))
                    .or_else(|| self.primary_registry_name());
                target.into_iter().collect()
            }
            StageRailOutputPolicy::All => self.outputs.keys().copied().collect(),
        }
    }

    /// Compute secondary background & rail surface additions/removals beyond `primary_reg`.
    ///
    /// On single-output systems (`self.outputs.len() <= 1`), always returns an empty plan.
    pub fn reconcile_secondary_surfaces(
        &self,
        primary_reg: Option<u32>,
        active_bg: &[u32],
        active_rail: &[u32],
    ) -> OutputReconcilePlan {
        if self.outputs.len() <= 1 {
            return OutputReconcilePlan {
                bg_to_add: Vec::new(),
                bg_to_remove: active_bg.to_vec(),
                rail_to_add: Vec::new(),
                rail_to_remove: active_rail.to_vec(),
            };
        }

        let eff_primary = primary_reg.or_else(|| self.primary_registry_name());
        let desired_bg: Vec<u32> = self
            .outputs
            .keys()
            .copied()
            .filter(|reg| Some(*reg) != eff_primary)
            .collect();
        let desired_rail: Vec<u32> = self
            .resolve_rail_target_outputs()
            .into_iter()
            .filter(|reg| Some(*reg) != eff_primary)
            .collect();

        let bg_to_add = desired_bg
            .iter()
            .copied()
            .filter(|r| !active_bg.contains(r))
            .collect();
        let bg_to_remove = active_bg
            .iter()
            .copied()
            .filter(|r| !desired_bg.contains(r))
            .collect();
        let rail_to_add = desired_rail
            .iter()
            .copied()
            .filter(|r| !active_rail.contains(r))
            .collect();
        let rail_to_remove = active_rail
            .iter()
            .copied()
            .filter(|r| !desired_rail.contains(r))
            .collect();

        OutputReconcilePlan {
            bg_to_add,
            bg_to_remove,
            rail_to_add,
            rail_to_remove,
        }
    }

    pub fn snapshot_infos(&self) -> Vec<StageOutputInfo> {
        self.outputs.values().map(OutputDescriptor::to_ipc_info).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seed_dual_heterogeneous(mgr: &mut OutputManager) {
        mgr.register_output(10);
        mgr.update_name(10, "OUT-A".to_string());
        mgr.update_mode(10, 3840, 2160, 160_000);
        mgr.update_fractional_scale(10, 150); // 1.25x
        mgr.mark_done(10);

        mgr.register_output(20);
        mgr.update_name(20, "OUT-B".to_string());
        mgr.update_mode(20, 2560, 1440, 60_000);
        mgr.update_fractional_scale(20, 120); // 1.0x
        mgr.mark_done(20);
    }

    #[test]
    fn single_output_allocates_zero_secondary_surfaces() {
        let mut mgr = OutputManager::new();
        mgr.register_output(1);
        mgr.update_name(1, "OUT-SINGLE".to_string());
        mgr.set_policy(StageRailOutputPolicy::All, None, None);

        assert_eq!(mgr.resolve_rail_target_outputs(), vec![1]);
        let plan = mgr.reconcile_secondary_surfaces(Some(1), &[], &[]);
        assert!(plan.is_empty());
        assert_eq!(mgr.snapshot_infos().len(), 1);
    }

    #[test]
    fn primary_focused_and_all_policies_reconcile_and_fail_over_cleanly() {
        let mut mgr = OutputManager::new();
        seed_dual_heterogeneous(&mut mgr);
        mgr.register_output(30);
        mgr.update_name(30, "OUT-C".to_string());
        mgr.update_mode(30, 1920, 1080, 240_000);
        mgr.update_fractional_scale(30, 240); // 2.0x

        mgr.set_policy(
            StageRailOutputPolicy::Primary,
            Some("OUT-A".to_string()),
            Some("OUT-B".to_string()),
        );
        assert_eq!(mgr.primary_registry_name(), Some(10));
        assert_eq!(mgr.resolve_rail_target_outputs(), vec![10]);
        let p_primary = mgr.reconcile_secondary_surfaces(Some(10), &[], &[]);
        assert_eq!(p_primary.bg_to_add, vec![20, 30]);
        assert!(p_primary.rail_to_add.is_empty());

        mgr.set_policy(
            StageRailOutputPolicy::Focused,
            Some("OUT-A".to_string()),
            Some("OUT-B".to_string()),
        );
        assert_eq!(mgr.resolve_rail_target_outputs(), vec![20]);
        let p_focused = mgr.reconcile_secondary_surfaces(Some(10), &[20, 30], &[]);
        assert!(p_focused.bg_to_add.is_empty());
        assert_eq!(p_focused.rail_to_add, vec![20]);

        mgr.set_policy(
            StageRailOutputPolicy::All,
            Some("OUT-A".to_string()),
            Some("OUT-B".to_string()),
        );
        assert_eq!(mgr.resolve_rail_target_outputs(), vec![10, 20, 30]);
        let p_all = mgr.reconcile_secondary_surfaces(Some(10), &[20, 30], &[20]);
        assert_eq!(p_all.rail_to_add, vec![30]);
        assert!(p_all.rail_to_remove.is_empty());

        // Hotplug removal of OUT-A fails primary over to OUT-B and cleans up stale secondaries.
        assert!(mgr.remove_output(10));
        assert_eq!(mgr.primary_registry_name(), Some(20));
        assert_eq!(mgr.get(30).unwrap().phys_size(100, 50), (200, 100));
        assert_eq!(mgr.get(20).unwrap().phys_size(100, 50), (100, 50));
        let p_after_unplug = mgr.reconcile_secondary_surfaces(Some(20), &[20, 30], &[20, 30]);
        assert_eq!(p_after_unplug.bg_to_remove, vec![20]);
        assert_eq!(p_after_unplug.rail_to_remove, vec![20]);
    }
}
