//! End-to-end CLI smoke tests exercising the compiled `gitquay` binary.
//!
//! Covers `--help`, `merge-proxy`, `mcp` diagnostics, single-stream redirection with
//! Windows console attachment (`>NUL` / `2>NUL` and one-stream pipe), and Linux
//! headless GUI startup error handling.

use std::process::{Command, Stdio};

fn gitquay_bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_gitquay"))
}

#[test]
fn cli_help_prints_subcommands_to_stdout() {
    let output = gitquay_bin()
        .arg("--help")
        .output()
        .expect("gitquay --help should execute");

    assert!(
        output.status.success(),
        "expected exit 0, got {:?}; stderr={}",
        output.status.code(),
        String::from_utf8_lossy(&output.stderr)
    );

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("merge-proxy"),
        "help output should list merge-proxy: {stdout}"
    );
    assert!(
        stdout.contains("mcp"),
        "help output should list mcp: {stdout}"
    );
}

#[test]
fn cli_merge_proxy_missing_inputs_prints_structured_diagnostic_to_stderr() {
    let output = gitquay_bin()
        .args([
            "merge-proxy",
            "--editor",
            "NonexistentUnrealEditor.exe",
            "--project",
            "Game.uproject",
            "--mode",
            "diff",
            "--remote",
            "remote.uasset",
            "--local",
            "local.uasset",
        ])
        .output()
        .expect("gitquay merge-proxy should execute");

    assert_eq!(
        output.status.code(),
        Some(2),
        "merge-proxy with missing inputs should exit with InvalidArguments (2)"
    );

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("merge-proxy") && stderr.contains("[cli.merge_proxy.validate]"),
        "merge-proxy should print structured validation diagnostic to stderr: {stderr}"
    );
}

#[test]
fn cli_mcp_stub_prints_diagnostic_to_stderr() {
    let output = gitquay_bin()
        .arg("mcp")
        .output()
        .expect("gitquay mcp should execute");

    assert!(!output.status.success(), "mcp stub should exit non-zero");

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("mcp") && stderr.contains("not implemented"),
        "mcp stub should print clear diagnostic to stderr: {stderr}"
    );
}

#[test]
fn cli_help_preserves_piped_stdout_when_stderr_is_inherited() {
    // Only stdout is redirected; stderr inherits the parent console, exercising the
    // Windows AttachConsole + SetStdHandle preservation path in release builds.
    let child = gitquay_bin()
        .arg("--help")
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .expect("gitquay --help should spawn");

    let output = child
        .wait_with_output()
        .expect("gitquay --help should finish");
    assert!(output.status.success(), "expected exit 0");

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("merge-proxy") && stdout.contains("mcp"),
        "piped stdout should receive full help output: {stdout}"
    );
}

#[cfg(target_os = "windows")]
#[test]
fn windows_nul_redirection_suppresses_output_when_attaching_console() {
    use std::os::windows::process::CommandExt;

    let exe = env!("CARGO_BIN_EXE_gitquay");

    let help_out = Command::new("cmd")
        .arg("/C")
        .raw_arg(format!("\"{exe}\" --help >NUL"))
        .output()
        .expect("cmd --help >NUL should execute");
    assert!(
        help_out.status.success(),
        "--help >NUL should exit 0 (stderr={})",
        String::from_utf8_lossy(&help_out.stderr)
    );
    assert!(
        help_out.stdout.is_empty(),
        "--help >NUL must not leak stdout: {}",
        String::from_utf8_lossy(&help_out.stdout)
    );
    assert!(
        help_out.stderr.is_empty(),
        "--help >NUL must not leak stderr: {}",
        String::from_utf8_lossy(&help_out.stderr)
    );

    let mcp_out = Command::new("cmd")
        .arg("/C")
        .raw_arg(format!("\"{exe}\" mcp 2>NUL"))
        .output()
        .expect("cmd mcp 2>NUL should execute");
    assert!(!mcp_out.status.success(), "mcp 2>NUL should exit non-zero");
    assert!(
        mcp_out.stdout.is_empty(),
        "mcp 2>NUL must not leak stdout: {}",
        String::from_utf8_lossy(&mcp_out.stdout)
    );
    assert!(
        mcp_out.stderr.is_empty(),
        "mcp 2>NUL must not leak stderr: {}",
        String::from_utf8_lossy(&mcp_out.stderr)
    );
}

#[cfg(target_os = "linux")]
#[test]
fn linux_gui_without_display_returns_structured_error_without_panicking() {
    let output = gitquay_bin()
        .env("GDK_BACKEND", "x11")
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .output()
        .expect("gitquay without display should execute");

    assert!(
        !output.status.success(),
        "GUI launch without display should exit non-zero"
    );

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("[app.startup]"),
        "stderr should report structured [app.startup] error: {stderr}"
    );
    assert!(
        !stderr.contains("panicked at"),
        "GUI launch without display must not panic: {stderr}"
    );
}
