use std::io::Write;
use std::net::TcpListener;
use std::process::{Command, Output, Stdio};
use std::thread;

fn start_tcp_server() -> u16 {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("failed to bind test server");
    let port = listener
        .local_addr()
        .expect("failed to get test server address")
        .port();

    thread::spawn(move || {
        let (stream, _) = listener.accept().expect("test server failed to accept");
        drop(stream);
    });

    port
}

fn closed_tcp_port() -> u16 {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("failed to bind test socket");
    let port = listener
        .local_addr()
        .expect("failed to get test socket address")
        .port();
    drop(listener);
    port
}

fn run_pacrank(input: &str, args: &[&str]) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_pacrank"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("failed to start pacrank");

    let mut stdin = child.stdin.take().expect("failed to open pacrank stdin");
    stdin
        .write_all(input.as_bytes())
        .expect("failed to write pacrank stdin");
    drop(stdin);

    child
        .wait_with_output()
        .expect("failed to wait for pacrank")
}

#[test]
fn reads_stdin_and_outputs_reachable_mirror() {
    let port = start_tcp_server();
    let url = format!("http://127.0.0.1:{port}/$repo/os/$arch");
    let input = format!("Server = {url}\n");

    let output = run_pacrank(
        &input,
        &["--method", "tcp", "--timeout-ms", "1000", "--samples", "1"],
    );

    assert!(output.status.success());
    assert_eq!(
        String::from_utf8(output.stdout).expect("stdout was not UTF-8"),
        format!("Server = {url}\n")
    );
    assert!(
        output.stderr.is_empty(),
        "unexpected stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn top_limits_the_number_of_output_mirrors() {
    let first_port = start_tcp_server();
    let second_port = start_tcp_server();
    let first_url = format!("http://127.0.0.1:{first_port}/$repo/os/$arch");
    let second_url = format!("http://127.0.0.1:{second_port}/$repo/os/$arch");
    let input = format!("Server = {first_url}\nServer = {second_url}\n");

    let output = run_pacrank(
        &input,
        &[
            "--method",
            "tcp",
            "--timeout-ms",
            "1000",
            "--samples",
            "1",
            "--top",
            "1",
        ],
    );

    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).expect("stdout was not UTF-8");
    let servers: Vec<&str> = stdout
        .lines()
        .filter(|line| line.starts_with("Server = "))
        .collect();
    assert_eq!(servers.len(), 1);
    assert!(
        servers[0] == format!("Server = {first_url}")
            || servers[0] == format!("Server = {second_url}")
    );
}

#[test]
fn quiet_suppresses_unreachable_warnings() {
    let url = format!("http://127.0.0.1:{}/$repo/os/$arch", closed_tcp_port());
    let input = format!("Server = {url}\n");

    let output = run_pacrank(
        &input,
        &[
            "--method",
            "tcp",
            "--timeout-ms",
            "100",
            "--samples",
            "1",
            "--quiet",
        ],
    );

    assert!(output.status.success());
    assert!(output.stdout.is_empty());
    assert!(
        output.stderr.is_empty(),
        "unexpected stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn verbose_prints_latency_details_to_stderr() {
    let port = start_tcp_server();
    let url = format!("http://127.0.0.1:{port}/$repo/os/$arch");
    let input = format!("Server = {url}\n");

    let output = run_pacrank(
        &input,
        &[
            "--method",
            "tcp",
            "--timeout-ms",
            "1000",
            "--samples",
            "1",
            "--verbose",
        ],
    );

    assert!(output.status.success());
    assert_eq!(
        String::from_utf8(output.stdout).expect("stdout was not UTF-8"),
        format!("Server = {url}\n")
    );

    let stderr = String::from_utf8(output.stderr).expect("stderr was not UTF-8");
    assert!(stderr.contains("Ranked reachable mirrors:"));
    assert!(stderr.contains("1/1 samples"));
    assert!(stderr.contains(&url));
}

#[test]
fn https_only_skips_http_mirrors_without_probing_them() {
    let url = format!("http://127.0.0.1:{}/$repo/os/$arch", closed_tcp_port());
    let input = format!("Server = {url}\n");

    let output = run_pacrank(
        &input,
        &[
            "--method",
            "tcp",
            "--timeout-ms",
            "100",
            "--samples",
            "1",
            "--https-only",
        ],
    );

    assert!(output.status.success());
    assert!(output.stdout.is_empty());
    assert!(
        output.stderr.is_empty(),
        "unexpected stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}
