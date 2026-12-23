//! Unit tests for `performance_gaming::gaming_affinity`.

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;
use niridesk_sys::{CpuTopologyInfo, MangoHudPosition, MangoHudPreset};

use super::cpu_affinity_popover::{format_cpu_binding_button_label, format_cpu_topology_badge};
use super::custom_env::format_custom_env_button_label;
use super::mangohud_card::{mangohud_position_label, mangohud_preset_copy};


    #[test]
    fn mangohud_preset_and_position_copy_obeys_strict_single_language_rules() {
        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            for preset in MangoHudPreset::ALL {
                let (title, tag, desc) = mangohud_preset_copy(preset, loc);
                assert!(
                    validate_single_language_copy(loc, title).is_ok(),
                    "invalid title for {preset:?} ({loc:?}): {title}"
                );
                assert!(
                    validate_single_language_copy(loc, tag).is_ok(),
                    "invalid tag for {preset:?} ({loc:?}): {tag}"
                );
                assert!(
                    validate_single_language_copy(loc, desc).is_ok(),
                    "invalid desc for {preset:?} ({loc:?}): {desc}"
                );
            }
            for pos in MangoHudPosition::ALL {
                let lbl = mangohud_position_label(pos, loc);
                assert!(
                    validate_single_language_copy(loc, lbl).is_ok(),
                    "invalid pos for {pos:?} ({loc:?}): {lbl}"
                );
            }
        }
    }

    #[test]
    fn cpu_topology_and_affinity_badges_obey_strict_single_language_rules() {
        let hybrid_ht = CpuTopologyInfo {
            model_name: "Intel Core".into(),
            cpus: Vec::new(),
            p_core_ids: vec![0, 2, 4, 6],
            e_core_ids: vec![8, 9, 10, 11],
            ht_thread_ids: vec![1, 3, 5, 7],
            all_online_ids: (0..12).collect(),
            is_hybrid: true,
            has_smt: true,
        };
        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            let topo_lbl = format_cpu_topology_badge(&hybrid_ht, loc);
            assert!(
                validate_single_language_copy(loc, &topo_lbl).is_ok(),
                "invalid topo badge ({loc:?}): {topo_lbl}"
            );
            for sample in [
                None,
                Some(&[0, 2, 4, 6][..]),
                Some(&[8, 9, 10, 11][..]),
                Some(&[1, 3, 5, 7][..]),
                Some(&[0, 1, 2, 3, 4, 5, 6, 7][..]),
                Some(&[0, 1, 8][..]),
            ] {
                let lbl = format_cpu_binding_button_label(sample, &hybrid_ht, loc);
                assert!(
                    validate_single_language_copy(loc, &lbl).is_ok(),
                    "invalid cpu binding label ({loc:?}): {lbl}"
                );
            }
            for count in [0, 3] {
                let env_lbl = format_custom_env_button_label(count, loc);
                assert!(
                    validate_single_language_copy(loc, &env_lbl).is_ok(),
                    "invalid custom env button label ({loc:?}): {env_lbl}"
                );
            }
        }
    }
