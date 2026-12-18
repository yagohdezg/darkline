//! tear tests of the shared core (crates/*), the code every app runs, and of the desktop updater's
//! decisions (apps/desktop/src/updater's protocol.rs and state.rs): each test opens the real
//! thing for a trial, takes seeded, shrinkable sequences of actions against it and checks what a
//! person or an app would see after every step. A failure prints its shortest sequence and a
//! replay token.
//!
//! selection reads pages of corpus/udhr_ar.pdf and attention.pdf (scripts/fetch-corpus.sh, in every
//! checkout's corpus; READER_CORPUS for another folder) and fails without them.
//!
//! Run with tear/run.sh, which builds this host and the CLI's mcp server agent-tools drives into
//! one target folder and runs tear test on it with the tear CLI from tear-host's pinned revision
//! (on the M4 through scripts/m4-run.sh):
//!   tear/run.sh --runs 1000                 # every test, the suite's count (~10 min on the M4)
//!   tear/run.sh --test editing --runs 1000 --time 8m
//!   tear/run.sh --test editing --plant-bug
//!   tear/run.sh --test editing --replay tpbt1_…

mod agent_tools;
mod common;
mod desktop_ui;
mod editing;
mod extensionless;
mod forms;
mod journal;
mod layers;
mod media;
mod mobile;
mod page_image_ctx;
mod pdf3d;
mod pdfjs;
mod presentation;
mod reading;
mod redaction;
mod reduce;
mod scan;
mod script_edits;
mod selection;
mod signature_ink;
mod submit;
mod tablet_tabs;
mod text;
mod updates;

fn main() {
    let tests = [desktop_ui::tests(), editing::tests(), extensionless::tests(), forms::tests(), journal::tests(), layers::tests(), pdfjs::tests(), media::tests(), mobile::tests(), page_image_ctx::tests(), pdf3d::tests(), presentation::tests(), redaction::tests(), reduce::tests(), text::tests(), agent_tools::tests(), reading::tests(), scan::tests(), script_edits::tests(), selection::tests(), signature_ink::tests(), submit::tests(), tablet_tabs::tests(), updates::tests()].into_iter().flatten().collect();
    if let Err(e) = tear_host::serve_tests(tests) {
        eprintln!("tear host: {e}");
        std::process::exit(1);
    }
}
