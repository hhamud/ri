use std::{env, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=native/browser.m");
    println!("cargo:rerun-if-env-changed=SDKROOT");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let sdk = Command::new("xcrun")
        .args(["--sdk", "macosx", "--show-sdk-path"])
        .output()
        .expect("macOS SDK required");
    assert!(sdk.status.success(), "xcrun could not locate macOS SDK");
    let target = match env::var("CARGO_CFG_TARGET_ARCH").unwrap().as_str() {
        "aarch64" => "arm64-apple-macos11",
        "x86_64" => "x86_64-apple-macos11",
        arch => panic!("unsupported macOS arch {arch}"),
    };
    let status = Command::new("xcrun")
        .args([
            "clang",
            "-target",
            target,
            "-isysroot",
            String::from_utf8_lossy(&sdk.stdout).trim(),
            "-fobjc-arc",
            "-fblocks",
            "-c",
            "native/browser.m",
            "-o",
        ])
        .arg(out.join("browser.o"))
        .status()
        .unwrap();
    assert!(status.success(), "failed to compile native browser bridge");
    assert!(
        Command::new("ar")
            .arg("crs")
            .arg(out.join("libri_browser.a"))
            .arg(out.join("browser.o"))
            .status()
            .unwrap()
            .success()
    );
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=ri_browser");
    for framework in ["AppKit", "Foundation", "WebKit"] {
        println!("cargo:rustc-link-lib=framework={framework}");
    }
}
