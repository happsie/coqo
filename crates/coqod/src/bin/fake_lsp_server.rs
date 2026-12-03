// SPDX-License-Identifier: Apache-2.0

//! A scripted language server over stdio (`coqo_lsp_client::mock`), for
//! `tests/it/lsp.rs`.

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    coqo_lsp_client::mock::run(&args);
}
