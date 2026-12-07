fn main() {
    // UI strings are embedded by `rust_i18n::i18n!`, which cargo can't track.
    println!("cargo:rerun-if-changed=../../locales");
}
