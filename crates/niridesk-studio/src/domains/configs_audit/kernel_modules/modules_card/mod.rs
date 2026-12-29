//! Boot module policy and read-only runtime inspection. The card uses
//! ConfigDocument reviews and never requests live kernel operations.

mod view_build;

pub(in crate::domains::configs_audit) use view_build::build_kernel_modules_card;
