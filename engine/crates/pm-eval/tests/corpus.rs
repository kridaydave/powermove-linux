//! Main-thread evaluator/font corpus gate. CoreText is available on macOS.

#[cfg(target_os = "macos")]
#[path = "support/corpus_gate.rs"]
mod corpus_gate;

fn main() {
    #[cfg(target_os = "macos")]
    corpus_gate::run();

    #[cfg(not(target_os = "macos"))]
    {
        eprintln!(
            "ignored: pm-eval corpus requires macOS CoreText and the frozen PM_ENGINE_CORPUS witness"
        );
    }
}
