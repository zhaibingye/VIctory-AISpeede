fn main() {
    println!("cargo:rustc-link-arg-cdylib=/DELAYLOAD:victory-probe-delayed.dll");
    println!("cargo:rustc-link-lib=delayimp");
    println!("cargo:rustc-link-arg-cdylib=/EXPORT:probe_first=probe_pid,@1");
    println!("cargo:rustc-link-arg-cdylib=/EXPORT:probe_last=probe_pid,@128");
}
