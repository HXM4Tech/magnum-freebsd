use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=src/sys_shim.c");
    println!("cargo:rerun-if-env-changed=CC");
    println!("cargo:rerun-if-env-changed=AR");
    println!("cargo:rerun-if-env-changed=CFLAGS");

    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os != "freebsd" {
        return;
    }

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR not set"));
    let obj_path = out_dir.join("sys_shim.o");
    let lib_path = out_dir.join("libmagnum_shim.a");

    let cc = env::var("CC").unwrap_or_else(|_| "cc".to_string());
    let ar = env::var("AR").unwrap_or_else(|_| "ar".to_string());
    let extra_cflags = env::var("CFLAGS").unwrap_or_default();

    let mut cc_cmd = Command::new(&cc);
    cc_cmd.args(["-O2", "-Wall", "-Wextra", "-fPIE"]);
    for flag in extra_cflags.split_whitespace() {
        cc_cmd.arg(flag);
    }
    if let Ok(sysroot) = env::var("SYSROOT") {
        cc_cmd.arg(format!("--sysroot={}", sysroot));
    }
    cc_cmd
        .args(["-c", "src/sys_shim.c", "-o"])
        .arg(&obj_path);

    let status = cc_cmd
        .status()
        .unwrap_or_else(|e| panic!("failed to invoke CC ({}): {}", cc, e));
    assert!(status.success(), "compiling src/sys_shim.c failed");

    let status = Command::new(&ar)
        .args(["rcs"])
        .arg(&lib_path)
        .arg(&obj_path)
        .status()
        .unwrap_or_else(|e| panic!("failed to invoke AR ({}): {}", ar, e));
    assert!(status.success(), "archiving libmagnum_shim.a failed");

    println!("cargo:rustc-link-search=native={}", out_dir.display());
    println!("cargo:rustc-link-lib=static=magnum_shim");
    println!("cargo:rustc-link-lib=crypt");
}
