use std::{env, process::Command};

fn main() {
    println!("cargo:rerun-if-env-changed=VIDEOR_BUILD_NUMBER");
    println!("cargo:rerun-if-changed=Cargo.toml");
    println!("cargo:rerun-if-changed=src");

    let build_number = env::var("VIDEOR_BUILD_NUMBER")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .or_else(|| {
            Command::new("git")
                .args(["rev-list", "--count", "HEAD"])
                .output()
                .ok()
                .filter(|output| output.status.success())
                .and_then(|output| String::from_utf8(output.stdout).ok())
                .map(|value| value.trim().to_owned())
                .filter(|value| !value.is_empty())
        })
        .unwrap_or_else(|| "local".to_owned());

    println!("cargo:rustc-env=VIDEOR_BUILD_NUMBER={build_number}");
}
