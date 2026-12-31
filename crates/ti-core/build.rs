//! Sets `cfg(ti_release)` when `TI_RELEASE_BUILD=1`. Release CI sets it for
//! every build that can ship, and `breaks.rs` then refuses the `breaks` and
//! `test-upstream` features whatever the profile says about debug
//! assertions.

fn main() {
    println!("cargo::rustc-check-cfg=cfg(ti_release)");
    println!("cargo::rerun-if-env-changed=TI_RELEASE_BUILD");
    if std::env::var("TI_RELEASE_BUILD").as_deref() == Ok("1") {
        println!("cargo::rustc-cfg=ti_release");
    }
}
