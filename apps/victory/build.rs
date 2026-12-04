fn main() {
    if std::env::var("TARGET").as_deref() == Ok("x86_64-pc-windows-msvc") {
        // PE data exports on the executable, not on any of the renderer DLLs.
        for symbol in ["D3D12SDKVersion", "D3D12SDKPath"] {
            println!("cargo::rustc-link-arg-bin=victory=/EXPORT:{symbol},DATA");
        }
    }
}
