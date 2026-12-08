//! Win7 release links: VC-LTL5 replaces the UCRT import libraries, YY-Thunks supplies the
//! Windows 8+ APIs the CRT calls.  Opt-in with `STRATA_WIN7_LTL=1` (set by `tools/build-shell.ps1 -Win7`),
//! so an ordinary developer build stays a normal modern-CRT build.

use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=STRATA_WIN7_LTL");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    if std::env::var("STRATA_WIN7_LTL").as_deref() != Ok("1") {
        return;
    }
    // shell/crates/strata-server → <project>/assets/win7
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("..");
    let vc_ltl = root.join("assets").join("win7").join("vc-ltl").join("x64");
    let yy_obj = root
        .join("assets")
        .join("win7")
        .join("yy-thunks")
        .join("YY_Thunks_for_Win7.obj");
    if !vc_ltl.is_dir() || !yy_obj.is_file() {
        println!(
            "cargo:warning=STRATA_WIN7_LTL=1 but assets/win7 is missing; linking with the modern CRT"
        );
        return;
    }
    println!("cargo:rustc-link-search=native={}", vc_ltl.display());
    println!("cargo:rustc-link-arg=/NODEFAULTLIB:kernel32.lib");
    println!("cargo:rustc-link-arg={}", yy_obj.display());
    println!("cargo:rustc-link-arg=kernel32.lib");
}
