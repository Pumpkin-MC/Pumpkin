//! Formats the generated files and writes them.

use std::{
    fs,
    io::Write,
    path::Path,
    process::{Command, Stdio},
};

use proc_macro2::TokenStream;

use crate::layout;

/// Formats generated Rust code.
pub fn format_tokens(tokens: TokenStream) -> String {
    layout::format(tokens, rustfmt)
}

/// Pipes code through `rustfmt`. Failing is fatal: unformatted output would be a diff over the
/// whole file.
pub fn rustfmt(code: &str) -> String {
    let mut child = Command::new("rustfmt")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect(
            "rustfmt is required to generate code, install it with `rustup component add rustfmt`",
        );
    child
        .stdin
        .take()
        .expect("stdin is piped")
        .write_all(code.as_bytes())
        .expect("rustfmt stopped reading");
    let output = child.wait_with_output().expect("rustfmt did not finish");
    assert!(output.status.success(), "rustfmt rejected generated code");
    String::from_utf8(output.stdout).expect("rustfmt output is UTF-8")
}

/// Writes a file, unless it already has this content. This keeps Cargo from rebuilding.
pub fn write_if_changed(path: &Path, content: &str) {
    if fs::read(path).is_ok_and(|existing| existing == content.as_bytes()) {
        return;
    }
    fs::write(path, content).unwrap_or_else(|e| panic!("failed to write {}: {e}", path.display()));
}
