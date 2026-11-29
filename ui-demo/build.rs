/// Compiles the Slint interface for the demo executable.
fn main() {
    slint_build::compile("ui/demo.slint").expect("compile the Slint demo");
}
