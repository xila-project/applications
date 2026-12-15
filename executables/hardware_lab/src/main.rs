#[cfg(target_arch = "wasm32")]
mod line;

/// Prints one line per GPIO node: its name, then the capabilities that it
/// reports, or the reason why it could not be read. The output is for
/// programs and is not translated.
#[cfg(target_arch = "wasm32")]
fn list() {
    use hardware_lab::Failure;

    for name in line::names() {
        let words = match line::open_readable(&name).and_then(|file| line::capabilities(&file)) {
            Ok(capabilities) => [
                (capabilities.input, "input"),
                (capabilities.output, "output"),
                (capabilities.pull_up, "pull_up"),
                (capabilities.pull_down, "pull_down"),
                (capabilities.open_drain, "open_drain"),
            ]
            .into_iter()
            .filter_map(|(supported, word)| supported.then_some(word))
            .collect::<Vec<_>>()
            .join(" "),
            Err(error) => match line::failure(&error) {
                Failure::Busy => "busy".into(),
                Failure::Permission => "permission_denied".into(),
                Failure::Missing => "missing".into(),
                _ => format!("error {}", error.raw_os_error().unwrap_or(0)),
            },
        };
        println!("{name} {words}");
    }
}

#[cfg(target_arch = "wasm32")]
fn main() {
    list();
}

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    println!("Hardware Lab is a Xila WebAssembly application. Build for wasm32-wasip1.");
}
