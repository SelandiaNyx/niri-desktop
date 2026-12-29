//! Shape checks independent of any installed engine or container data.

use super::*;

#[test]
fn old_display_parsers_do_not_grant_control_authority() {
    let displayed =
        parse_docker_ps_json_lines(r#"{"ID":"abcdef123456","Names":"demo","State":"running"}"#)
            .unwrap();
    assert_eq!(displayed.len(), 1);
    assert_eq!(
        verify::ids(ContainerRuntime::Docker, &displayed),
        Err(ContainerIssue::Ambiguous)
    );
    assert!(
        ContainerInventory::default()
            .target(&displayed[0])
            .is_none()
    );
}

#[test]
fn partial_inventory_or_typed_id_aliases_are_not_silently_accepted() {
    for invalid in [
        "{}",
        "42",
        r#"{"ID":" a123 "}"#,
        r#"{"ID":"a123","Id":"b123"}"#,
    ] {
        assert!(parse::inventory(ContainerRuntime::Docker, invalid).is_err());
    }
    let too_many = format!(
        "{}\n",
        r#"{"ID":"abcdef123456","Names":"demo","State":"running"}"#
    )
    .repeat(MAX_CONTAINERS + 1);
    assert_eq!(
        parse::inventory(ContainerRuntime::Docker, &too_many),
        Err(ContainerIssue::TooLarge)
    );
}
