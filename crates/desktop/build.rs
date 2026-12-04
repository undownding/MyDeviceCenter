fn main() {
    #[cfg(windows)]
    {
        println!("cargo:rerun-if-changed=desktop.manifest");
        println!("cargo:rerun-if-changed=desktop.rc");
        println!("cargo:rerun-if-changed=desktop.ico");
        // Recent MinGW GCC injects default-manifest.o unconditionally. Use its
        // normal search path to supply our manifest instead of linking two.
        if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("gnu")
            && std::process::Command::new("gcc")
                .arg("-print-file-name=default-manifest.o")
                .output()
                .is_ok_and(|out| {
                    std::path::Path::new(String::from_utf8_lossy(&out.stdout).trim()).is_file()
                })
        {
            let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
            let result = std::process::Command::new("windres")
                .args(["-O", "coff", "desktop.rc"])
                .arg(out.join("default-manifest.o"))
                .status()
                .expect("windres is required by MinGW");
            assert!(result.success(), "Compiling desktop resources failed");
            println!("cargo:rustc-link-arg=-B{}/", out.display());
            return;
        }
        embed_resource::compile_for_everything("desktop.rc", embed_resource::NONE)
            .manifest_required()
            .expect("Windows Common Controls v6 manifest");
    }
}
