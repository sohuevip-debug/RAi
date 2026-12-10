fn main() {
    // OCCT Font_FontMgr uses the Windows registry API from Advapi32.
    // Keep this native dependency explicit for both the app and test harnesses.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        println!("cargo:rustc-link-lib=Advapi32");
    }
}
