// Copyright 2026 MonoTelemetry Developers
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

use std::env;
use std::path::Path;
use std::process;
use std::process::Command;

const USAGE: &str = "Usage: cargo x <check|test|lint|miri> [options]";

fn main() {
    let mut args = env::args().skip(1);
    let command = args.next();
    let mut args: Vec<_> = args.collect();
    match command.as_deref() {
        None | Some("-h" | "--help") => println!("{USAGE}"),
        Some("check") if args.is_empty() => {
            for targets in [
                &["--package", "scopelocal", "--no-default-features"][..],
                &[
                    "--package",
                    "tests-integration",
                    "--no-default-features",
                    "--all-targets",
                ],
                &["--workspace", "--all-targets", "--all-features"],
            ] {
                run(Command::new("cargo")
                    .arg("check")
                    .args(targets)
                    .arg("--locked")
                    .env("RUSTFLAGS", "-Dwarnings"));
            }
        }
        Some("test") => {
            if let Some(index) = args
                .iter()
                .take_while(|arg| *arg != "--")
                .position(|arg| arg == "--no-capture")
            {
                args.remove(index);
                if !args.iter().any(|arg| arg == "--") {
                    args.push("--".into());
                }
                args.push("--nocapture".into());
            }
            for targets in [
                &["--package", "scopelocal", "--no-default-features"][..],
                &["--package", "tests-integration", "--no-default-features"],
                &["--workspace", "--all-features"],
            ] {
                run(Command::new("cargo")
                    .arg("test")
                    .args(targets)
                    .arg("--locked")
                    .args(&args));
            }
        }
        Some("lint") if args.is_empty() || args == ["--fix"] => lint(!args.is_empty()),
        Some("miri") => {
            let mut miri = Command::new("cargo");
            miri.args([
                "+nightly",
                "miri",
                "test",
                "--package",
                "tests-integration",
                "--all-features",
                "--locked",
            ])
            .args(args);
            if env::var_os("MIRIFLAGS").is_some() {
                run(&mut miri);
            } else {
                let flags = "-Zmiri-strict-provenance -Zmiri-symbolic-alignment-check";
                run(miri.env("MIRIFLAGS", flags));
                run(miri.env("MIRIFLAGS", format!("-Zmiri-tree-borrows {flags}")));
            }
        }
        _ => {
            eprintln!("{USAGE}");
            process::exit(2);
        }
    }
}

fn lint(fix: bool) {
    let check = (!fix).then_some("--check");
    run(Command::new("cargo")
        .args(["+nightly", "fmt", "--all"])
        .args(check));
    let mut clippy = Command::new("cargo");
    clippy.args([
        "+nightly",
        "clippy",
        "--workspace",
        "--all-targets",
        "--all-features",
        "--locked",
    ]);
    if fix {
        clippy.args(["--allow-staged", "--allow-dirty", "--fix"]);
    } else {
        clippy.args(["--", "-Dwarnings"]);
    }
    run(&mut clippy);
    run(Command::new("taplo").arg("format").args(check));
    run(&mut Command::new("typos"));
    run(Command::new("hawkeye").arg(if fix { "format" } else { "check" }));
    run(Command::new("cargo")
        .args([
            "+nightly",
            "doc",
            "--package",
            "scopelocal",
            "--all-features",
            "--no-deps",
            "--locked",
        ])
        .env("RUSTDOCFLAGS", "-Dwarnings --cfg docsrs"));
}

fn run(command: &mut Command) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let status = command.current_dir(root).status().unwrap_or_else(|error| {
        eprintln!("{command:?}: {error}");
        process::exit(1);
    });
    if !status.success() {
        process::exit(status.code().unwrap_or(1));
    }
}
