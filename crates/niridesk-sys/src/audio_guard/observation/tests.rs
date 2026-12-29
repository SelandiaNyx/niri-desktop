//! Synthetic PipeWire snapshots. Recycled ids, partial counters and
//! unrelated devices cannot authorize a write or produce a healthy zero.
use super::*;
use serde_json::json;

fn dump(serial: u64, card: u64) -> Value {
    json!([{
        "id":22, "type":"PipeWire:Interface:Node",
        "info":{
            "props": {
                "device.id":"7","object.serial":serial,"media.class":"Audio/Sink",
                "device.api":"alsa","node.name":"alsa_output.usb-DAC",
                "api.alsa.headroom":512,"api.alsa.period-size":"512"
            },
            "params":{"EnumFormat":[{"rate":192000}], "Format":[{"rate":192000}]}
        }
    },{
        "id":7, "type":"PipeWire:Interface:Device",
        "info":{"props":{"object.serial":card,"device.bus":"usb"}}
    }])
}

fn observe(input: Value) -> Observation {
    Observation::parse(&input.to_string(), None)
        .unwrap()
        .underbuffered()
}

#[test]
fn reused_graph_ids_and_wrong_physical_transport_are_not_an_identity() {
    let before = observe(dump(25, 12));
    assert_eq!(before.sinks.len(), 1);
    assert!(before == observe(dump(25, 12)));
    assert!(before != observe(dump(26, 12)));
    assert!(before != observe(dump(25, 13)));
    for (path, bad) in [
        ("/1/info/props/device.bus", json!("pci")),
        ("/1/info/props/object.serial", json!(0)),
        ("/0/info/props/device.id", json!(88)),
        ("/0/info/props/object.serial", json!("garbage")),
        ("/0/id", Value::Null),
    ] {
        let mut sample = dump(25, 12);
        *sample.pointer_mut(path).unwrap() = bad;
        assert!(observe(sample).sinks.is_empty());
    }
    let mut duplicate = dump(25, 12);
    duplicate[0]["id"] = json!(7);
    assert!(Observation::parse(&duplicate.to_string(), None).is_none());
}

#[test]
fn only_a_known_running_node_in_the_last_complete_sample_has_a_count() {
    let mut observed = observe(dump(25, 12));
    let header = "S ID QUANT RATE WAIT BUSY W/Q B/Q ERR FORMAT NAME";
    let row = "R 22 512 48000 1.0us 1.0us 0.00 0.00 15 F32 2 192000 + alsa_output.usb-DAC";
    let full = format!("{header}\n{row}\n");
    assert_eq!(observed.measure(&full), Some(15));
    assert_eq!(observed.measure(&full.replace(" 15 ", " 0 ")), Some(0));
    for invalid in [
        row.to_owned(),
        format!("{full}{header}"),
        format!("{full}{row}"),
        full.replace("R 22", "S 22"),
        full.replace("R 22", "R 23"),
        full.replace("usb-DAC", "usb-CARD"),
        full.replace(" ERR ", " ERR TAG "),
        full.replace(" 15 ", " --- "),
    ] {
        assert_eq!(observed.measure(&invalid), None, "{invalid}");
        assert_eq!(observed.sinks[0].xrun_errors, None);
    }
}
