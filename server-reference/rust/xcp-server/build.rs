//! Link settings of the host demos in `examples/`, as the C server's
//! CMakeLists.txt gives its `xcp_demo`: not position independent, so that
//! the variables' addresses fit XCP's 32 bits and are those of the ELF file,
//! and with the `xcp_symbols` records kept by ld.lld. Nothing here applies
//! to programs that use the crate.

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux") {
        println!("cargo::rustc-link-arg-examples=-no-pie");
        println!("cargo::rustc-link-arg-examples=-Wl,-z,nostart-stop-gc");
    }
}
