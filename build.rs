fn main() {
    // SQLx embeds migrations at compile time.
    println!("cargo:rerun-if-changed=migrations");
}
