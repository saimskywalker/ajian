//! Linker settings of the elevated program.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let msvc = std::env::var("CARGO_CFG_TARGET_ENV").is_ok_and(|env| env == "msvc");
    if msvc {
        // The app may lie in a folder the user can write to. A library put
        // next to the program must not be loaded with administrator rights:
        // LOAD_LIBRARY_SEARCH_SYSTEM32 for everything it is linked to.
        println!("cargo:rustc-link-arg-bins=/DEPENDENTLOADFLAG:0x800");
    }
}
