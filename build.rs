fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        // grafton-ndi checks beside the executable before trying @rpath.
        println!("cargo::rustc-link-arg-bin=virtual-ndi=-Wl,-rpath,/usr/local/lib");
    }
    println!("cargo::rerun-if-changed=build.rs");
}
