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
