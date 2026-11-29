// SPDX-License-Identifier: Apache-2.0

//! The scripted language server of `coqo_lsp_client::mock`, for this
//! crate's integration tests.

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    coqo_lsp_client::mock::run(&args);
}
