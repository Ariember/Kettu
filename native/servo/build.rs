fn main() {
    // winapi 0.3 strips opengl32 on aarch64-pc-windows-msvc, while surfman's wgl module
    // still references wgl* symbols even when Servo selects ANGLE as the default backend.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows")
        && std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("aarch64")
    {
        println!("cargo:rustc-link-lib=opengl32");
    }
}
