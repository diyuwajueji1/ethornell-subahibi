// Platform cfg aliases for file access.
fn main() {
    println!("cargo::rustc-check-cfg=cfg(fd_policy)");
    let os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let arch = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    let unix = std::env::var_os("CARGO_CFG_UNIX").is_some();
    if unix && arch != "wasm32" && os != "vita" && os != "horizon" {
        println!("cargo::rustc-cfg=fd_policy");
    }
}
