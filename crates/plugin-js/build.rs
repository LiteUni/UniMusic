use std::path::Path;
use std::process::Command;

fn main() {
    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR");
    let prelude_dir = Path::new(&manifest_dir).join("prelude");

    println!("cargo:rerun-if-changed=prelude/src");
    println!("cargo:rerun-if-changed=prelude/package.json");
    println!("cargo:rerun-if-changed=prelude/pnpm-lock.yaml");
    println!("cargo:rerun-if-changed=prelude/pnpm-workspace.yaml");
    println!("cargo:rerun-if-changed=prelude/tsconfig.json");
    println!("cargo:rerun-if-changed=prelude/tsdown.config.ts");

    let status = Command::new("pnpm")
        .args(["install", "--frozen-lockfile"])
        .current_dir(&prelude_dir)
        .status()
        .expect("failed to execute pnpm install");
    assert!(status.success(), "pnpm install failed with {status}");

    let status = Command::new("pnpm")
        .arg("build")
        .current_dir(&prelude_dir)
        .status()
        .expect("failed to execute pnpm build");
    assert!(status.success(), "pnpm build failed with {status}");
}
