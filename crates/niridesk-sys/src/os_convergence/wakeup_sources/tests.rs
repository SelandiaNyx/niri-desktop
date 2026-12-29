//! Static fixtures only. Never open a kernel wakeup table or toggle a device.

use super::*;

#[test]
fn table_preserves_continuation_rows_and_unknown_flags() {
    let input = "Device\tS-state\t  Status   Sysfs node\nXHC\t  S3\t*enabled   pci:0000:00:14.0\n\t\t*disabled  pci:0000:00:14.1\nGLAN\t  S4\tdisabled\n";
    let (rows, partial) = parse_proc_acpi_wakeup(input);
    assert!(!partial);
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0].enabled, Some(true));
    assert_eq!(rows[1].device, "XHC");
    assert_eq!(rows[1].s_state, "S3");
    assert_eq!(rows[1].sysfs_node, "pci:0000:00:14.1");
    assert_eq!(rows[1].enabled, Some(false));
    assert!(rows[2].sysfs_node.is_empty());
    assert_eq!(rows[2].enabled, Some(false));
    let (rows, partial) = parse_proc_acpi_wakeup("XHC S0 no_enabled pci:../x\n");
    assert!(partial);
    assert_eq!(rows[0].enabled, None);
    assert!(rows[0].sysfs_node.is_empty());
}

#[test]
fn malformed_rows_break_associations_and_large_lists_are_bounded() {
    let input = "\t\t*enabled\nXHC S3 enabled\n../oops S0 disabled\n\t\tdisabled\nAB S9 enabled\n";
    let (rows, partial) = parse_proc_acpi_wakeup(input);
    assert!(partial);
    assert_eq!(rows.len(), 1);
    let (rows, partial) = parse_proc_acpi_wakeup(&"AB S0 *enabled\n".repeat(MAX_ROWS + 1));
    assert!(partial);
    assert_eq!(rows.len(), MAX_ROWS);
}
