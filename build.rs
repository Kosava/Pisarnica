fn main() {
    // Compile ui/main.slint (and everything it imports) into Rust code.
    // No `std-widgets` are used: every widget is custom and themed via `Theme`,
    // so the Slint style setting is irrelevant and nothing extra is linked.
    slint_build::compile("ui/main.slint").expect("Slint compile failed");
}
