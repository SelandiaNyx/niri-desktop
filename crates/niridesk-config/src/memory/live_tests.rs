//! Kernel protocol fixtures. Synthetic nodes only. Include inputs from
//! older kernels and verify that unsupported controls stay independent.
use super::*;
use Field::*;
fn one(field: Field, body: &str) -> io::Result<Reading> {
    Reading::parse(field, (11, 32), body, None)
}

#[test]
fn enforce_exact_kernel_choice_grammar_and_runtime_support() {
    let setting = one(Defrag, "always [madvise] never\n").unwrap();
    assert_eq!(setting.value(), "madvise");
    assert!(setting.replacing("never").is_ok());
    assert!(setting.replacing("defer+madvise").is_err());
    for body in [
        "",
        "always never",
        "[always] [never]",
        "[always] always",
        "[madvise] _",
        "always [never] \n",
        "[madvise]\r\n",
        "[madvise]\nnever",
        "[never]\0",
        "[always]\u{202e}",
        "[defer]",
        "[always] never [madvise]",
    ] {
        assert!(one(Enabled, body).is_err(), "{body:?}");
    }
    assert!(one(Defrag, "always defer [defer+madvise] madvise never\n").is_ok());
    assert!(one(Defrag, &"x".repeat(LIMIT + 1)).is_err());
}

#[test]
fn numeric_input_and_reversibility_are_distinct() {
    assert!(!one(CachePressure, "0").unwrap().reversible());
    assert!(!one(MapCount, "4096\n").unwrap().reversible());
    for bad in [
        " 5",
        "+5",
        "0005",
        "4294967296",
        "\n",
        "5\n\n",
        "5,0",
        "1\t2",
        "0x50",
    ] {
        assert!(one(Swappiness, bad).is_err());
    }
    assert!(Reading::parse(Swappiness, (1, 2), "60", Some(100)).is_err());
    assert!(Reading::parse(CachePressure, (1, 2), "60", Some(0)).is_err());
}

#[test]
fn image_requires_exact_support_and_matching_identity() {
    let group = Group::HugePages;
    let a = Image::capture(group, |field| one(field, "[madvise] never"));
    let edit = Edit::new(group, [(Enabled, "never")]).unwrap();
    let b = a.edited(&edit).unwrap();
    assert_eq!(a.changed_fields(&b).unwrap(), vec![Enabled]);
    assert_eq!(b.changed_fields(&a).unwrap(), vec![Enabled]);
    assert!(a.changed_fields(&a).is_err());
    for mut other in [b.clone(), a.clone()] {
        other.readings[0].ino += 1;
        assert!(a.changed_fields(&other).is_err());
        other.readings[0].ino -= 1;
        other.readings[0].choices.reverse();
        assert!(a.changed_fields(&other).is_err());
        other.readings.truncate(1);
        assert!(a.changed_fields(&other).is_err());
    }
    let raw = b.encode().unwrap();
    assert_eq!(Image::decode(group, &raw).unwrap(), b);
    assert!(Image::decode(Group::VirtualMemory, &raw).is_err());
    for bad in [
        format!("{raw} "),
        raw.replace("\"dev\":", "\"extra\":true,\"dev\":"),
        raw.replace("defrag", "enabled"),
        raw.replace("never", "unknown"),
        raw.replace("\"never\"", "\"never\",\"never\""),
        "[]".into(),
    ] {
        assert!(Image::decode(group, &bad).is_err(), "{bad}");
    }
}

#[test]
fn denominator_and_missing_nodes_do_not_change_silently() {
    let group = Group::VirtualMemory;
    let capture = |denom| {
        Image::capture(group, |field| match field {
            CachePressure => Reading::parse(field, (20, 21), "100", denom),
            Swappiness => one(field, "60"),
            _ => Err(invalid()),
        })
    };
    for d in [Some(100), Some(200)] {
        let a = capture(None);
        assert!(a.get(MapCount).is_none());
        assert!(
            a.edited(&Edit::new(group, [(MapCount, "65536")]).unwrap())
                .is_err()
        );
        let edit = Edit::new(group, [(Swappiness, "10")]).unwrap();
        assert!(a.changed_fields(&a.edited(&edit).unwrap()).is_ok());
        assert!(
            a.changed_fields(&capture(d).edited(&edit).unwrap())
                .is_err()
        );
    }
}

#[test]
fn live_and_boot_protocols_cannot_cross() {
    let req = LiveRequest {
        group: Group::VirtualMemory,
        operation: Operation::Undo,
        base: "a".repeat(64),
        desired: "b".repeat(64),
        nonce: "c".repeat(64),
    };
    let args = req.arguments();
    assert_eq!(LiveRequest::parse(&args), Some(req));
    assert!(proof::Request::parse(&args).is_none());
    for (i, invalid) in [
        (0, "v1"),
        (1, "write"),
        (2, "etc.sysctl_studio"),
        (3, "a"),
        (4, ""),
        (5, "../"),
    ] {
        let mut changed = args.clone();
        changed[i] = invalid.into();
        assert!(LiveRequest::parse(&changed).is_none());
    }
    assert!(LiveRequest::parse(&args[1..]).is_none());
}
