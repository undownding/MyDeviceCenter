use std::process::Command;

use serde_json::Value;

fn run(args: &[&str]) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_mdc"))
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn rejects_invalid_arguments() {
    for args in [
        ["snapshot", "0"],
        ["snapshot", "-1"],
        ["probe", "extra"],
        ["board", "256"],
        ["fan-profiles", "extra"],
        ["uf2-check", "keyboard.hex"],
        ["dfu-check", "keyboard.uf2"],
        ["dfu-profiles", "extra"],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_mdc"))
            .args(args)
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        assert!(!output.stderr.is_empty());
    }
}

#[cfg(windows)]
#[test]
fn dfu_catalog_reports_keyboard_ids_and_shared_layouts() {
    let models: Vec<Value> = serde_json::from_str(&run(&["dfu-profiles"])).unwrap();
    let names = |vid: u16, pid: u16| {
        models
            .iter()
            .filter(|m| m["vid"] == vid && m["pid"] == pid)
            .map(|m| m["name"].as_str().unwrap())
            .collect::<Vec<_>>()
    };
    assert_eq!(names(0x3434, 0x0311), ["Keychron V1 ANSI 旋钮"]);
    assert_eq!(names(0x320f, 0x5044).len(), 2);
    assert!(names(0x0483, 0xdf11).is_empty());
}

#[cfg(windows)]
#[test]
fn catalog_lists_named_fans_with_separate_read_only_channels() {
    let catalog: Vec<Value> = serde_json::from_str(&run(&["fan-profiles"])).unwrap();
    let profile = catalog
        .iter()
        .find(|p| {
            p["models"]
                .as_array()
                .unwrap()
                .contains(&Value::from("Gigabyte B650 AORUS ELITE AX"))
        })
        .unwrap();
    assert_eq!(profile["headers"][4], "System Fan #4 / Pump");
    assert_eq!(profile["controls"], serde_json::json!([0, 1, 2, 3]));
}

#[cfg(windows)]
#[test]
fn missing_sensor_package_does_not_hide_the_wmi_result() {
    let output = Command::new(env!("CARGO_BIN_EXE_mdc"))
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .arg("board")
        .output()
        .unwrap();
    assert!(output.status.success());
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["fan_type"], 0);
    assert!(report["fan_policy"].is_object());
    assert!(
        report["sensors"]["Err"]
            .as_str()
            .unwrap()
            .contains("Missing LibreHardwareMonitor libraries")
    );
}

#[test]
fn single_snapshot_is_one_json_document() {
    let sample: Value = serde_json::from_str(&run(&["snapshot"])).unwrap();
    assert!(sample["logical_cpus"].as_u64().unwrap() > 0);
    assert!(sample["cpu_usage_percent"].is_number());
    assert!(sample["memory"]["total_bytes"].as_u64().unwrap() > 0);
}

#[test]
fn multiple_snapshots_are_json_lines() {
    let output = run(&["snapshot", "2"]);
    let times: Vec<_> = output
        .lines()
        .map(|line| {
            let sample: Value = serde_json::from_str(line).unwrap();
            sample["timestamp_ms"].as_u64().unwrap()
        })
        .collect();
    assert_eq!(times.len(), 2);
    assert!(times[1] >= times[0] + 900);
}

#[cfg(windows)]
#[test]
fn probe_reports_each_channel_even_when_access_is_denied() {
    let report: Value = serde_json::from_str(&run(&["probe"])).unwrap();
    for key in [
        "pawn_io_driver_state",
        "asus_get_fan_policy_inputs",
        "asus_active_instance",
        "hid_interfaces",
        "lighting_service_active",
        "ghub_service_active",
        "lamparray_service_active",
        "windows_dynamic_lighting_active",
    ] {
        let result = report[key].as_object().unwrap();
        assert!(result.contains_key("Ok") ^ result.contains_key("Err"));
    }
}
