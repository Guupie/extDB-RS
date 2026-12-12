/* extDB-RS
 * Copyright (C) 2026 Luke Grandke
 * SPDX-License-Identifier: GPL-3.0-or-later
 * See LICENSE and NOTICE in the repository root. */
//! Interactive test REPL (port of the original `test.cpp` TEST_APP):
//! reads lines, `quit` exits, `test` spams 10k × five
//! `1:SQL:TEST{1..5}:testing` calls. Output size defaults to 80 like the
//! original (env `EXTDB_TEST_OUTPUTSIZE` overrides).
//!
//! Build with: cargo build --features test-app

use extdb3::Ext;
use std::io::{BufRead, Write};
use std::path::Path;

fn main() {
    let output_size: usize = std::env::var("EXTDB_TEST_OUTPUTSIZE")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(80);
    let limit = output_size.saturating_sub(1);

    let ext = Ext::new(Path::new(""));
    println!("Welcome to extDB3 Test Application");
    println!("OutputSize is set to {output_size} for Test Application, just so it is readable");
    println!("OutputSize for Arma3 is more like 10k in size ");
    println!();
    println!("Typing test will spam 1:SQL:TEST<1-5>:testing");
    println!("This is used for poor man stress testing");
    println!();
    println!("Type 'test' for spam test");
    println!("Type 'quit' to exit");
    let _ = std::io::stdout().flush();

    let stdin = std::io::stdin();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let line = line.trim_end_matches(['\r', '\n']);
        if line.eq_ignore_ascii_case("quit") {
            break;
        } else if line.eq_ignore_ascii_case("test") {
            for _ in 0..10000 {
                for i in 1..=5 {
                    let input = format!("1:SQL:TEST{i}:testing");
                    let result = ext.call(input.as_bytes(), limit);
                    println!("extDB3: {}", String::from_utf8_lossy(&result));
                }
            }
            let _ = std::io::stdout().flush();
            continue;
        }
        let result = ext.call(line.as_bytes(), limit);
        println!("extDB3: {}", String::from_utf8_lossy(&result));
        let _ = std::io::stdout().flush();
    }
    ext.stop();
}
