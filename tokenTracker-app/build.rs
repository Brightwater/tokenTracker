/// Compiles the Slint interface for the desktop application.
fn main() {
    slint_build::compile("ui/app.slint").expect("compile the Slint UI");
}
