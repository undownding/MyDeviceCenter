use std::{env, path::PathBuf, process::Command};

fn main() {
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let workspace_root = manifest_dir
        .parent()
        .and_then(|p| p.parent())
        .expect("Expected crates/core inside workspace root");
    let source = workspace_root
        .join("helpers")
        .join("mdc-sensors")
        .join("Program.cs");
    let libs_dir = workspace_root
        .join("vendor")
        .join("LibreHardwareMonitor")
        .join("libs");
    let lhm_dll = libs_dir.join("LibreHardwareMonitorLib.dll");
    let hid_dll = libs_dir.join("HidSharp.dll");

    println!("cargo:rerun-if-changed={}", source.display());
    println!("cargo:rerun-if-changed={}", lhm_dll.display());
    println!("cargo:rerun-if-changed={}", hid_dll.display());

    let system_root = env::var_os("SystemRoot")
        .map(PathBuf::from)
        .expect("Missing SystemRoot environment variable");
    let csc = system_root.join(r"Microsoft.NET\Framework64\v4.0.30319\csc.exe");
    assert!(
        csc.is_file(),
        "Missing 64-bit .NET Framework C# compiler at {}",
        csc.display()
    );

    let out_exe = PathBuf::from(env::var("OUT_DIR").unwrap()).join("mdc-sensors.exe");
    let status = Command::new(&csc)
        .args([
            "/nologo",
            "/target:exe",
            "/platform:x64",
            "/optimize+",
            "/warn:4",
            "/warnaserror+",
        ])
        .arg(format!("/out:{}", out_exe.display()))
        .args([
            "/r:System.dll",
            "/r:System.Core.dll",
            "/r:System.Web.Extensions.dll",
        ])
        .arg(format!("/r:{}", lhm_dll.display()))
        .arg(format!("/r:{}", hid_dll.display()))
        .arg(&source)
        .status()
        .expect("Failed to invoke csc.exe");

    assert!(status.success(), "Failed to compile mdc-sensors.exe");
    println!(
        "cargo:rustc-env=MDC_SENSORS_BUILD_EXE={}",
        out_exe.display()
    );
}
