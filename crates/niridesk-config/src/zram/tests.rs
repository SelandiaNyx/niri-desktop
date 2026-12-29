//! In-memory regression fixtures for both sides of the ZRAM transaction.
//! Keep the previous installer output readable after switching to explicit setup.

use super::*;

#[test]
fn existing_templates_and_presets_are_compatible() {
    let template = "# Managed by NiriDesk · Compressed ZRAM Swap\n\
        [zram0]\nzram-size = min(ram / 2, 16384)\ncompression-algorithm = zstd\n";
    let fields = read_dropin(template).unwrap();
    assert_eq!(fields.size, Some("min(ram / 2, 16384)"));
    assert_eq!(fields.algorithm, Some("zstd"));
    assert_eq!(
        patch_dropin(template, fields.size.unwrap(), fields.algorithm.unwrap()).unwrap(),
        template
    );
    for size in [
        "min(ram / 2, 4096)",
        "min(ram / 2, 8192)",
        "ram / 2",
        "ram",
        "16384",
    ] {
        for algorithm in ["lz4", "lzo-rle", "zstd"] {
            let new = patch_dropin("", size, algorithm).unwrap();
            assert!(new.ends_with("swap-priority = 100\nfs-type = swap\n"));
            let changed = patch_dropin(template, size, algorithm).unwrap();
            assert_eq!(read_dropin(&new).unwrap(), read_dropin(&changed).unwrap());
            assert_eq!(
                read_dropin(&changed).unwrap(),
                Dropin {
                    size: Some(size),
                    algorithm: Some(algorithm)
                }
            );
            assert_eq!(patch_dropin(&changed, size, algorithm).unwrap(), changed);
            assert_eq!(
                patch_dropin(&changed, fields.size.unwrap(), fields.algorithm.unwrap()).unwrap(),
                template
            );
        }
    }
}

#[test]
fn replacements_touch_only_value_spans_in_either_order() {
    let text = "# 本地备注 = keep\r\n[zram0]\r\n\tcompression-algorithm\t= lzo-rle \t\r\n; 旧配置\r\nswap-priority = 32767\r\n  zram-size=ram/2 \r\nfs-type=swap";
    let changed = patch_dropin(text, "  min(ram / 2, 4096)  ", " zstd ").unwrap();
    assert_eq!(
        changed,
        text.replace("lzo-rle", "zstd")
            .replace("ram/2", "min(ram / 2, 4096)")
    );
    assert_eq!(patch_dropin(&changed, "ram/2", "lzo-rle").unwrap(), text);
    assert!(!changed.ends_with('\n'));
    let before = "[zram0]\nzram-size = 1024\nswap-priority = -1\ncompression-algorithm=lz4\n";
    assert_eq!(
        patch_dropin(before, "ram / 2", "lzo-rle").unwrap(),
        before.replace("1024", "ram / 2").replace("lz4", "lzo-rle")
    );
}

#[test]
fn inherited_fields_can_be_added_without_replacing_the_header_or_priority() {
    let before = "# local\n[zram0]\nswap-priority=12\ncompression-algorithm = lz4\n";
    let fields = read_dropin(before).unwrap();
    assert_eq!(fields.size, None);
    assert_eq!(fields.algorithm, Some("lz4"));
    assert_eq!(
        patch_dropin(before, "4096", "lz4").unwrap(),
        format!("{before}zram-size = 4096\n")
    );
    let partial = "[zram0]\r\nzram-size=ram";
    assert_eq!(
        patch_dropin(partial, "ram", "lz4").unwrap(),
        format!("{partial}\r\ncompression-algorithm = lz4")
    );
    for input in ["", "; 保留说明", "# title\r\n\r\n", " \n\t  "] {
        assert_eq!(read_dropin(input).unwrap(), Dropin::default());
        let patched = patch_dropin(input, "ram / 2", "lz4").unwrap();
        assert!(patched.starts_with(input));
        assert_eq!(patched.matches("[zram0]").count(), 1);
        assert_eq!(read_dropin(&patched).unwrap().size, Some("ram / 2"));
    }
}

#[test]
fn refuses_unsupported_sources_without_even_replacing_a_bad_value() {
    for source in [
        "set! size = arbitrary\n[zram0]",
        "zram-size = 4096",
        "[zram1]",
        "[ZRAM0]",
        "[zram0]\n[zram0]",
        "[zram0]\n[zram1]",
        "[zram0]\n[Service]\nExecStart=x",
        "[zram0]\nset! size=anything",
        "[zram0]\nwriteback-device=/dev/example",
        "[zram0]\nmount-point=/srv",
        "[zram0]\nfs-type=ext4",
        "[zram0]\nzram-fraction=0.5",
        "[zram0]\nmax-zram-size=4096",
        "[zram0]\noptions=discard",
        "[zram0]\nswap-priority=-2",
        "[zram0]\nswap-priority=32768",
        "[zram0]\nzram-size=ram/0",
        "[zram0]\ncompression-algorithm=gzip",
        "[zram0]\ncompression-algorithm=zstd lz4",
        "[zram0]\ncompression-algorithm=zstd(level=3)",
        "[zram0]\ncompression-algorithm=\"lz4\"",
        "[zram0]\nzram-size=ram\\\n/2",
        "[zram0]\nzram-size: 4096",
        "[zram0]\nzram-size=ram ; comment",
        "[zram0]\ncompression-algorithm=lz4 # comment",
        "  # indented\n[zram0]",
        "# bad\u{202e}text",
        "# \0",
        "# hidden\r[zram0]",
        "[zram0]\r",
    ] {
        assert!(validate_dropin(source).is_err(), "{source:?}");
        assert!(patch_dropin(source, "ram", "zstd").is_err(), "{source:?}");
    }
    for key in [
        "compression-algorithm=lz4",
        "swap-priority=10",
        "fs-type=swap",
        "zram-size=512",
    ] {
        let duplicate = format!("[zram0]\n{key}\n# more\n\t{key}");
        assert!(patch_dropin(&duplicate, "2048", "lz4").is_err());
    }
}

#[test]
fn valid_size_subset_handles_priority_grouping_and_nested_limits() {
    for valid in [
        " 256 ",
        "262144",
        "ram",
        "ram * 2",
        "2 * ram",
        "50 / 100 * ram",
        "ram/ (2 + 1)",
        "min(ram / 2, 16384)",
        "max(min(ram, 8192), 4096)",
        "min(min(ram, 4096) + max(ram - 4096, 0) / 2, 32 * 1024)",
        "min( ram\t/ 2, 8 * 1024 )",
        "((((((((ram))))))))",
    ] {
        assert_eq!(validate_size(valid), Ok(()), "{valid:?}");
    }
}

#[test]
fn rejects_invalid_or_unbounded_expressions_in_every_branch() {
    for invalid in [
        "",
        " ",
        "0",
        "255",
        "262145",
        "999999999999999999999",
        "-256",
        "+512",
        "min(4096, 8192)",
        "min(ram)",
        "max(ram,)",
        "min(ram,1,2)",
        "ram()",
        "ram ram",
        "ram(2)",
        "2ram",
        "ram+",
        "ram * / 2",
        "ram /",
        "ram -",
        "ram///2",
        "/ram",
        ")ram(",
        "ram/0",
        "ram/(3-3)",
        "ram/(1-2)",
        "ram/(ram - ram)",
        "min(4096,ram/0)",
        "ram/ram",
        "ram - ram",
        "ram - 1024",
        "ram*ram",
        "ram*0",
        "ram * 3",
        "max(ram,262145)",
        "min(ram,0)",
        "min(ram,1)",
        "ram / 99999",
        "ram * (9999*9999)",
        "min(ram/2, 4096",
        "(((((((((ram)))))))))",
        "max(ram, 0))",
        "ram\nset! x=a",
        "ram\r",
        "ram\0",
        "ram\u{202e}",
        "ram_1",
        "1.5 * ram",
        "ram^2",
        "sqrt(ram)",
        "RAM",
        "ram; x",
        "ram$(x)",
        "ram\t+ exec()",
        "ram / cpu",
    ] {
        assert!(validate_size(invalid).is_err(), "{invalid:?}");
        assert!(patch_dropin("", invalid, "lz4").is_err());
    }
    assert!(validate_size(&format!("ram{} + 1", " ".repeat(60))).is_err());
    let error = validate_size("ram\u{202e}").unwrap_err();
    assert!(error.contains("control/bidi"));
    assert!(!error.contains('\u{202e}'));
    for algo in [
        "zstd\n",
        "gzip",
        "lz4;id",
        "lz4\0",
        "lzo-rle\u{202e}",
        "zstd\r\n[zram1]",
    ] {
        assert!(patch_dropin("", "ram", algo).is_err(), "{algo:?}");
    }
}

#[test]
fn rejects_both_oversized_input_and_oversized_output() {
    let max = "#".repeat(MAX_DROPIN_BYTES);
    assert!(validate_dropin(&max).is_ok());
    assert!(patch_dropin(&max, "ram", "lz4").is_err());
    assert!(validate_dropin(&(max + "a")).is_err());
}

#[test]
fn one_field_keeps_exact_inheritance_and_size_spelling() {
    let size_only = "[zram0]\nzram-size = min(ram/2,16384)\n";
    let changed = patch_fields(size_only, None, Some("lz4")).unwrap();
    assert_eq!(changed, format!("{size_only}compression-algorithm = lz4\n"));
    assert_eq!(patch_fields(size_only, None, None).unwrap(), size_only);
    let new = patch_fields("", None, Some("zstd")).unwrap();
    assert_eq!(read_dropin(&new).unwrap().size, None);
    let new = patch_fields("", Some("ram / 2"), None).unwrap();
    assert_eq!(read_dropin(&new).unwrap().algorithm, None);
    assert!(patch_fields("[zram1]", None, None).is_err());
    assert!(validate_size("max(ram - 8192,1 / 262144 / 262144)").is_err());
}
