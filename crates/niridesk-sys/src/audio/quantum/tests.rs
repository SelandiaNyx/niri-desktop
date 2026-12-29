//! Synthetic pw-metadata transcript following a 1.6 client. The tests
//! never contact a real service or read the host audio configuration.

use super::*;
use ClockIssue::Invalid;

const RAW: &str = "Found \"settings\" metadata 6
update: id:0 key:'log.level' value:'2' type:''
update: id:0 key:'clock.rate' value:'44100' type:''
update: id:0 key:'clock.allowed-rates' value:'[ 44100 ]' type:''
update: id:0 key:'clock.quantum' value:'256' type:''
update: id:0 key:'clock.min-quantum' value:'64' type:''
update: id:0 key:'clock.max-quantum' value:'1024' type:''
update: id:0 key:'clock.force-quantum' value:'0' type:''
update: id:0 key:'clock.force-rate' value:'0' type:''
";

#[test]
fn reads_a_single_complete_settings_object_without_assuming_a_rate() {
    let initial = Reading::parse(RAW).unwrap();
    assert_eq!(
        initial,
        Reading {
            id: 6,
            rate: 44100,
            quantum: 256,
            min: 64,
            max: 1024,
            force_rate: None,
            forced: None
        }
    );
    assert!(initial.accepts(None));
    assert!(initial.accepts(Some(64)));
    assert!(initial.accepts(Some(1024)));
    assert!(!initial.accepts(Some(63)));
    assert!(!initial.accepts(Some(1025)));
    let custom = RAW
        .replace("quantum' value:'0", "quantum' value:'96")
        .replace("force-rate' value:'0", "force-rate' value:'96000");
    let forced = Reading::parse(&custom).unwrap();
    assert_eq!((forced.forced, forced.force_rate), (Some(96), Some(96000)));
}

#[test]
fn no_last_writer_wins_for_ambiguous_or_truncated_settings() {
    for bad in [
        String::new(),
        RAW.repeat(2),
        RAW.replace("id:0", "id:1"),
        RAW.replace("settings", "default"),
        RAW.replace("force-quantum", "unknown-key"),
        RAW.replace("force-rate", "force-quantum"),
        RAW.replace("value:'0' type:''", "value:'0\n' type:''"),
        RAW.replace("type:''", "type:'number'"),
        RAW.replace("1024", "255"),
        RAW.replace("64'", "0'"),
        RAW.replace("value:'0' type:''", "value:'1200' type:''"),
        RAW.trim_end().trim_end_matches('\'').to_string(),
    ] {
        assert_eq!(Reading::parse(&bad), Err(Invalid), "{bad:?}");
    }
    for numeric in [
        "0",
        "-1",
        "+4",
        "2.5",
        "4\u{202e}8",
        "17\0",
        "003",
        " 44100 ",
        "2147483648",
        "4294967296",
    ] {
        assert_eq!(
            Reading::parse(&RAW.replace("value:'44100'", &format!("value:'{numeric}'"))),
            Err(Invalid)
        );
    }
}
