//! Pure-Rust exact `libalpm` / Arch Linux `vercmp` comparator for Omni-Ray (`omniray_dev`).
//!
//! - **What this file owns**:
//!   - `alpm_pkg_vercmp`: exact port of `libalpm/version.c` (`parseEVR` + `rpmvercmp`) handling
//!     optional `epoch:`, alphanumeric/non-alphanumeric `pkgver` segments with separator-length
//!     and leading-zero numeric rules, pre-release alpha tails (`1.0rc < 1.0`), and optional
//!     `-pkgrel` (compared only when present on both sides, matching `libalpm`).
//!   - `eval_arch_vercmp`: Omni-Ray command handler for `vercmp <v1> <v2>`.
//! - **Explicitly does NOT own**: Spawning external `vercmp`/`pacman` binaries, package database
//!   queries, or desktop launcher UI rendering.
//! - **Safety invariants**:
//!   - Zero allocations in `alpm_pkg_vercmp`, zero integer overflows on arbitrarily long digit
//!     segments (compared as leading-zero-stripped ASCII byte slices), zero panics, zero `unsafe`.
//!   - Input tokens capped at `MAX_VERCMP_TOKEN_BYTES = 128` and must be printable non-control ASCII.

use std::cmp::Ordering;

use crate::apps_and_store::omniray_eval::OmniEvalResult;

const MAX_VERCMP_INPUT_BYTES: usize = 256;
const MAX_VERCMP_TOKEN_BYTES: usize = 128;

/// Split an Arch EVR string `[epoch:]pkgver[-pkgrel]` following `libalpm`'s `parseEVR`.
///
/// Missing epoch defaults to `"0"`. `pkgrel` is split at the last `'-'` in the post-epoch slice
/// and returned as `Option<&str>` because `libalpm` only compares `pkgrel` when both inputs carry one.
fn parse_evr(evr: &str) -> (&str, &str, Option<&str>) {
    let bytes = evr.as_bytes();
    let mut idx = 0;
    while idx < bytes.len() && bytes[idx].is_ascii_digit() {
        idx += 1;
    }

    let (epoch, rest) = if idx < bytes.len() && bytes[idx] == b':' {
        let ep = if idx == 0 { "0" } else { &evr[..idx] };
        (ep, &evr[idx + 1..])
    } else {
        ("0", evr)
    };

    match rest.rfind('-') {
        Some(pos) => (epoch, &rest[..pos], Some(&rest[pos + 1..])),
        None => (epoch, rest, None),
    }
}

/// Compare two version segments using `libalpm`'s `rpmvercmp` algorithm.
fn rpmvercmp(a: &str, b: &str) -> Ordering {
    if a == b {
        return Ordering::Equal;
    }

    let ab = a.as_bytes();
    let bb = b.as_bytes();
    let mut i = 0;
    let mut j = 0;

    while i < ab.len() || j < bb.len() {
        let sep_start_a = i;
        let sep_start_b = j;

        // Skip non-alphanumeric separators in C locale (`is_ascii_alphanumeric`).
        while i < ab.len() && !ab[i].is_ascii_alphanumeric() {
            i += 1;
        }
        while j < bb.len() && !bb[j].is_ascii_alphanumeric() {
            j += 1;
        }

        // Reaching the end of either string ends segment iteration. Compare separator presence
        // first so `1.0 < 1.0.`, `1.0. == 1.0_`, `1.0 < 1.0.a`, and `1.0. > 1.0.a` match `libalpm`.
        if i >= ab.len() || j >= bb.len() {
            let has_sep_a = i > sep_start_a;
            let has_sep_b = j > sep_start_b;
            if has_sep_a != has_sep_b {
                return has_sep_a.cmp(&has_sep_b);
            }
            if i >= ab.len() && j >= bb.len() {
                return Ordering::Equal;
            }
            // Remaining alpha tail loses to empty (`1.0rc < 1.0`), while remaining numeric tail
            // beats empty (`1.0.1 > 1.0`).
            let a_empty = i >= ab.len();
            let b_is_alpha = j < bb.len() && bb[j].is_ascii_alphabetic();
            let a_is_alpha = i < ab.len() && ab[i].is_ascii_alphabetic();
            return if (a_empty && !b_is_alpha) || a_is_alpha {
                Ordering::Less
            } else {
                Ordering::Greater
            };
        }

        // Differing consecutive separator counts terminate immediately in `libalpm`.
        let sep_len_a = i - sep_start_a;
        let sep_len_b = j - sep_start_b;
        if sep_len_a != sep_len_b {
            return sep_len_a.cmp(&sep_len_b);
        }

        let seg_start_a = i;
        let seg_start_b = j;
        let is_num = ab[i].is_ascii_digit();

        if is_num {
            while i < ab.len() && ab[i].is_ascii_digit() {
                i += 1;
            }
            while j < bb.len() && bb[j].is_ascii_digit() {
                j += 1;
            }
        } else {
            while i < ab.len() && ab[i].is_ascii_alphabetic() {
                i += 1;
            }
            while j < bb.len() && bb[j].is_ascii_alphabetic() {
                j += 1;
            }
        }

        // Mixed segment types (numeric vs alpha) leave the second scan empty; numeric wins.
        if j == seg_start_b {
            return if is_num {
                Ordering::Greater
            } else {
                Ordering::Less
            };
        }

        let mut cmp_start_a = seg_start_a;
        let mut cmp_start_b = seg_start_b;
        if is_num {
            // Strip leading zeros (`01` == `1`) and compare lengths to avoid integer overflow.
            while cmp_start_a < i && ab[cmp_start_a] == b'0' {
                cmp_start_a += 1;
            }
            while cmp_start_b < j && bb[cmp_start_b] == b'0' {
                cmp_start_b += 1;
            }
            let len_a = i - cmp_start_a;
            let len_b = j - cmp_start_b;
            if len_a != len_b {
                return len_a.cmp(&len_b);
            }
        }

        let ord = ab[cmp_start_a..i].cmp(&bb[cmp_start_b..j]);
        if ord != Ordering::Equal {
            return ord;
        }
    }

    Ordering::Equal
}

/// Pure-Rust exact `libalpm` package version comparator (`alpm_pkg_vercmp`).
pub(super) fn alpm_pkg_vercmp(a: &str, b: &str) -> Ordering {
    if a == b {
        return Ordering::Equal;
    }

    let (epoch_a, ver_a, rel_a) = parse_evr(a);
    let (epoch_b, ver_b, rel_b) = parse_evr(b);

    let ep_ord = rpmvercmp(epoch_a, epoch_b);
    if ep_ord != Ordering::Equal {
        return ep_ord;
    }

    let ver_ord = rpmvercmp(ver_a, ver_b);
    if ver_ord != Ordering::Equal {
        return ver_ord;
    }

    // `libalpm` compares `pkgrel` only when present on both inputs.
    if let (Some(ra), Some(rb)) = (rel_a, rel_b) {
        rpmvercmp(ra, rb)
    } else {
        Ordering::Equal
    }
}

fn is_valid_ver_token(tok: &str) -> bool {
    !tok.is_empty()
        && tok.len() <= MAX_VERCMP_TOKEN_BYTES
        && tok.bytes().all(|b| b.is_ascii_graphic())
}

/// Evaluate `vercmp <v1> <v2>` offline with epoch/pkgver/pkgrel breakdown.
pub(in crate::apps_and_store::omniray_dev) fn eval_arch_vercmp(arg: &str) -> Option<OmniEvalResult> {
    let trimmed = arg.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_VERCMP_INPUT_BYTES {
        return None;
    }

    let mut parts = trimmed.split_whitespace();
    let v1 = parts.next()?;
    let v2 = parts.next()?;
    if parts.next().is_some() || !is_valid_ver_token(v1) || !is_valid_ver_token(v2) {
        return None;
    }

    let (e1, ver1, rel1) = parse_evr(v1);
    let (e2, ver2, rel2) = parse_evr(v2);
    let ord = alpm_pkg_vercmp(v1, v2);
    let sym = match ord {
        Ordering::Less => "<",
        Ordering::Equal => "=",
        Ordering::Greater => ">",
    };

    let decided = if rpmvercmp(e1, e2) != Ordering::Equal {
        "epoch"
    } else if rpmvercmp(ver1, ver2) != Ordering::Equal {
        "pkgver"
    } else if let (Some(r1), Some(r2)) = (rel1, rel2) {
        if rpmvercmp(r1, r2) != Ordering::Equal {
            "pkgrel"
        } else {
            "equal"
        }
    } else if rel1.is_some() || rel2.is_some() {
        "equal, pkgrel ignored"
    } else {
        "equal"
    };

    let r1_disp = rel1.unwrap_or("-");
    let r2_disp = rel2.unwrap_or("-");

    Some(OmniEvalResult {
        primary_output: format!("{v1} {sym} {v2}"),
        subtitle: format!(
            "Arch vercmp ({decided}) · A[e={e1}, v={ver1}, r={r1_disp}] vs B[e={e2}, v={ver2}, r={r2_disp}]"
        ),
        color: None,
    })
}
