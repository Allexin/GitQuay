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
fn cli_mcp_stdio_handles_initialize_tools_list_and_offline_error_over_real_pipes() {
    use std::io::{BufRead, BufReader, Write};

    let temp = tempfile::tempdir().expect("tempdir for missing mcp-ipc.json");
    let missing_ipc = temp.path().join("mcp-ipc.json");

    let mut child = gitquay_bin()
        .arg("mcp")
        .env("GITQUAY_MCP_IPC_FILE", &missing_ipc)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("gitquay mcp should spawn");

    let mut stdin = child.stdin.take().expect("stdin pipe");
    let stdout = child.stdout.take().expect("stdout pipe");
    let mut reader = BufReader::new(stdout);

    let mut read_json_line = || -> serde_json::Value {
        let mut line = String::new();
        let n = reader
            .read_line(&mut line)
            .expect("should read JSON-RPC response line from gitquay mcp");
        assert!(n > 0, "unexpected EOF waiting for JSON-RPC response");
        serde_json::from_str(line.trim()).expect("stdout line must be valid JSON-RPC")
    };

    writeln!(
        stdin,
        r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{"protocolVersion":"2024-11-05","capabilities":{{}},"clientInfo":{{"name":"cli-smoke","version":"1.0"}}}}}}"#
    )
    .unwrap();
    writeln!(
        stdin,
        r#"{{"jsonrpc":"2.0","method":"notifications/initialized"}}"#
    )
    .unwrap();
    writeln!(
        stdin,
        r#"{{"jsonrpc":"2.0","id":2,"method":"tools/list"}}"#
    )
    .unwrap();
    writeln!(
        stdin,
        r#"{{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{{"name":"list_projects","arguments":{{}}}}}}"#
    )
    .unwrap();
    stdin.flush().unwrap();

    let resp_init = read_json_line();
    let resp_list = read_json_line();
    let resp_call = read_json_line();

    // Close stdin to signal clean MCP shutdown.
    drop(stdin);

    let status = child.wait().expect("gitquay mcp should exit cleanly on EOF");
    assert!(
        status.success(),
        "gitquay mcp should exit 0 cleanly on stdin EOF; code={:?}",
        status.code()
    );

    assert_eq!(resp_init["id"], 1);
    assert_eq!(resp_init["result"]["serverInfo"]["name"], "gitquay");
    assert_eq!(resp_list["id"], 2);
    assert!(resp_list["result"]["tools"].as_array().unwrap().len() >= 11);
    assert_eq!(resp_call["id"], 3);
    assert_eq!(resp_call["result"]["isError"], true);
    assert_eq!(
        resp_call["result"]["structuredContent"]["error"]["code"],
        "GUI_NOT_RUNNING"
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

    let err_out = Command::new("cmd")
        .arg("/C")
        .raw_arg(format!(
            "\"{exe}\" merge-proxy --editor Missing.exe --project Missing.uproject --mode diff --remote r --local l 2>NUL"
        ))
        .output()
        .expect("cmd merge-proxy 2>NUL should execute");
    assert!(
        !err_out.status.success(),
        "merge-proxy with missing inputs should exit non-zero"
    );
    assert!(
        err_out.stdout.is_empty(),
        "merge-proxy 2>NUL must not leak stdout: {}",
        String::from_utf8_lossy(&err_out.stdout)
    );
    assert!(
        err_out.stderr.is_empty(),
        "merge-proxy 2>NUL must not leak stderr: {}",
        String::from_utf8_lossy(&err_out.stderr)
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
