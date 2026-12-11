use std::collections::HashSet;
use std::io::IsTerminal;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use clap::{Parser, ValueEnum};
use futures::stream::{FuturesUnordered, StreamExt};
use reqwest::StatusCode;
use tokio::io::AsyncReadExt;
use tokio::net::{lookup_host, TcpStream};
use tokio::process::Command;
use tokio::sync::Semaphore;
use tokio::time::timeout;
use url::{Host, Url};

/// Probe method used to measure mirror latency.
#[derive(Debug, Clone, Copy, ValueEnum)]
enum ProbeMethod {
    Http,
    Tcp,
    Icmp,
}

/// Rank pacman mirrors by latency.
#[derive(Debug, Parser)]
#[command(name = "pacrank", version, about = "Rank pacman mirrors by latency")]
struct Args {
    /// Mirrorlist file to read. Reads standard input when omitted or set to `-`.
    #[arg(value_name = "FILE")]
    file: Option<PathBuf>,

    /// Latency probe method.
    #[arg(short = 'm', long, value_enum, default_value_t = ProbeMethod::Http)]
    method: ProbeMethod,

    /// Parse only active `Server = ...` lines, ignoring commented entries.
    #[arg(long)]
    ignore_commented: bool,

    /// Use only HTTPS mirrors.
    #[arg(long)]
    https_only: bool,

    /// Append unreachable or timed-out mirrors at the bottom as comments.
    #[arg(long)]
    keep_failed: bool,

    /// Maximum number of simultaneous mirror probes.
    #[arg(short = 'c', long, value_name = "N", default_value_t = 32)]
    concurrency: usize,

    /// Per-probe timeout in milliseconds.
    #[arg(short = 't', long, value_name = "MS", default_value_t = 2000)]
    timeout_ms: u64,

    /// Number of probe attempts per mirror; the fastest result is kept.
    #[arg(short = 'n', long, value_name = "N", default_value_t = 2)]
    samples: usize,

    /// Keep only the N fastest reachable mirrors in the output.
    #[arg(long, value_name = "N")]
    top: Option<usize>,

    /// Suppress warnings about unreachable mirrors.
    #[arg(short = 'q', long)]
    quiet: bool,

    /// Print the latency ranking and probe details to stderr.
    #[arg(short = 'v', long)]
    verbose: bool,
}

#[derive(Debug)]
struct ProbeResult {
    /// Original mirror URL, with `$repo` and `$arch` placeholders intact.
    url: String,
    /// Fastest successful probe latency, if the mirror was reachable.
    latency: Option<Duration>,
    /// Number of attempts that completed successfully.
    successful_samples: usize,
}

/// Read the mirrorlist from a file, or from standard input when no file is given.
async fn load_mirrorlist_content(args: &Args) -> Result<String> {
    if args.concurrency == 0 {
        bail!("--concurrency must be greater than 0");
    }
    if args.samples == 0 {
        bail!("--samples must be greater than 0");
    }
    if args.top == Some(0) {
        bail!("--top must be greater than 0");
    }

    match args.file.as_deref() {
        Some(path) if path != Path::new("-") => tokio::fs::read_to_string(path)
            .await
            .with_context(|| format!("failed to read mirrorlist file {}", path.display())),
        _ => {
            if std::io::stdin().is_terminal() {
                bail!(
                    "no mirrorlist input provided; pass a FILE path or pipe a mirrorlist to stdin"
                );
            }

            let mut content = String::new();
            tokio::io::stdin()
                .read_to_string(&mut content)
                .await
                .context("failed to read mirrorlist from stdin")?;
            Ok(content)
        }
    }
}

/// Extract and deduplicate mirror URLs while preserving their original order.
fn parse_mirrorlist(content: &str, ignore_commented: bool, https_only: bool) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut urls = Vec::new();

    for line in content.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }

        let commented = line.starts_with('#');
        if commented && ignore_commented {
            continue;
        }

        let candidate = if commented {
            line.trim_start_matches('#').trim_start()
        } else {
            line
        };

        let Some(rest) = candidate.strip_prefix("Server") else {
            continue;
        };
        let Some(rest) = rest.trim_start().strip_prefix('=') else {
            continue;
        };

        let url = rest.trim();
        let accepted = url.starts_with("https://") || (!https_only && url.starts_with("http://"));
        if !accepted {
            continue;
        }

        if seen.insert(url.to_string()) {
            urls.push(url.to_string());
        }
    }

    urls
}

/// Expand pacman placeholders for the actual probe target.
fn expand_placeholders(url: &str) -> String {
    url.replace("$repo", "core").replace("$arch", "x86_64")
}

/// Probe every mirror concurrently, returning results in input order.
async fn probe_all(
    urls: &[String],
    method: ProbeMethod,
    concurrency: usize,
    timeout: Duration,
    samples: usize,
    quiet: bool,
) -> Result<Vec<ProbeResult>> {
    let client = reqwest::Client::builder()
        .user_agent(concat!("pacrank/", env!("CARGO_PKG_VERSION")))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .context("failed to build HTTP probe client")?;

    let semaphore = Arc::new(Semaphore::new(concurrency));
    let mut tasks = FuturesUnordered::new();
    let mut ordered: Vec<Option<ProbeResult>> = (0..urls.len()).map(|_| None).collect();

    for (index, url) in urls.iter().enumerate() {
        let url = url.clone();
        let client = client.clone();
        let semaphore = Arc::clone(&semaphore);

        tasks.push(async move {
            let permit = match semaphore.acquire_owned().await {
                Ok(permit) => permit,
                Err(_) => {
                    return (
                        index,
                        ProbeResult {
                            url,
                            latency: None,
                            successful_samples: 0,
                        },
                    );
                }
            };

            let result = probe_single_mirror(method, &client, url, timeout, samples, quiet).await;
            drop(permit);
            (index, result)
        });
    }

    while let Some((index, result)) = tasks.next().await {
        ordered[index] = Some(result);
    }

    Ok(ordered.into_iter().flatten().collect())
}

/// Run up to `samples` probes for one mirror and keep the fastest successful time.
async fn probe_single_mirror(
    method: ProbeMethod,
    client: &reqwest::Client,
    url: String,
    timeout: Duration,
    samples: usize,
    quiet: bool,
) -> ProbeResult {
    let target = expand_placeholders(&url);
    let mut best_latency: Option<Duration> = None;
    let mut successful_samples = 0;
    let mut last_error = None;

    for _ in 0..samples {
        let measurement = match method {
            ProbeMethod::Http => measure_http(client, &target, timeout).await,
            ProbeMethod::Tcp => measure_tcp(&target, timeout).await,
            ProbeMethod::Icmp => measure_icmp(&target, timeout).await,
        };

        match measurement {
            Ok(latency) => {
                successful_samples += 1;
                best_latency = Some(best_latency.map_or(latency, |current| current.min(latency)));
            }
            Err(error) => last_error = Some(error),
        }
    }

    if best_latency.is_none() && !quiet {
        let error = last_error
            .map(|error| error.to_string())
            .unwrap_or_else(|| "unknown error".to_string());
        eprintln!("warning: mirror {url} is unreachable after {samples} attempt(s): {error}");
    }

    ProbeResult {
        url,
        latency: best_latency,
        successful_samples,
    }
}

/// Measure latency with a HEAD request, retrying with GET on HTTP 405.
async fn measure_http(
    client: &reqwest::Client,
    url: &str,
    timeout_duration: Duration,
) -> Result<Duration> {
    let start = Instant::now();

    let status = match timeout(timeout_duration, async {
        let response = client
            .head(url)
            .send()
            .await
            .context("HTTP HEAD request failed")?;

        if response.status() == StatusCode::METHOD_NOT_ALLOWED {
            let response = client
                .get(url)
                .send()
                .await
                .context("HTTP GET retry failed")?;
            Ok::<StatusCode, anyhow::Error>(response.status())
        } else {
            Ok(response.status())
        }
    })
    .await
    {
        Ok(result) => result?,
        Err(_) => bail!("timed out after {} ms", timeout_duration.as_millis()),
    };

    let elapsed = start.elapsed();
    if status.is_success() || status.is_redirection() {
        Ok(elapsed)
    } else {
        bail!("HTTP status {status}")
    }
}

/// Measure latency by opening a TCP connection to the mirror.
async fn measure_tcp(url: &str, timeout_duration: Duration) -> Result<Duration> {
    let parsed = Url::parse(url).with_context(|| format!("invalid mirror URL: {url}"))?;
    let host = parsed
        .host()
        .with_context(|| format!("mirror URL has no host: {url}"))?;
    let port = parsed.port_or_known_default().unwrap_or_else(|| {
        if parsed.scheme() == "https" {
            443
        } else {
            80
        }
    });

    let start = Instant::now();
    let connect = async {
        let addresses: Vec<SocketAddr> = match host {
            Host::Domain(domain) => lookup_host((domain, port))
                .await
                .with_context(|| format!("failed to resolve {domain}:{port}"))?
                .collect(),
            Host::Ipv4(address) => vec![SocketAddr::new(IpAddr::V4(address), port)],
            Host::Ipv6(address) => vec![SocketAddr::new(IpAddr::V6(address), port)],
        };

        if addresses.is_empty() {
            bail!("no addresses resolved for {url}");
        }

        let mut last_error = None;
        for address in addresses {
            match TcpStream::connect(address).await {
                Ok(stream) => {
                    drop(stream);
                    return Ok::<(), anyhow::Error>(());
                }
                Err(error) => last_error = Some(error),
            }
        }

        Err(anyhow!(
            "failed to connect: {}",
            last_error.expect("at least one address was available")
        ))
    };

    match timeout(timeout_duration, connect).await {
        Ok(result) => {
            result?;
            Ok(start.elapsed())
        }
        Err(_) => bail!("timed out after {} ms", timeout_duration.as_millis()),
    }
}

/// Measure latency by running a single ICMP echo request.
async fn measure_icmp(url: &str, timeout_duration: Duration) -> Result<Duration> {
    let parsed = Url::parse(url).with_context(|| format!("invalid mirror URL: {url}"))?;
    let host = match parsed.host() {
        Some(Host::Domain(domain)) => domain.to_string(),
        Some(Host::Ipv4(address)) => address.to_string(),
        Some(Host::Ipv6(address)) => address.to_string(),
        None => bail!("mirror URL has no host: {url}"),
    };
    let timeout_secs = timeout_duration.as_secs().max(1);

    let start = Instant::now();
    let mut command = Command::new("ping");
    command
        .arg("-c")
        .arg("1")
        .arg("-W")
        .arg(timeout_secs.to_string())
        .arg(&host)
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command.kill_on_drop(true);

    let status = match timeout(timeout_duration, command.status()).await {
        Ok(result) => result.with_context(|| format!("failed to execute ping for {host}"))?,
        Err(_) => bail!("timed out after {} ms", timeout_duration.as_millis()),
    };

    if !status.success() {
        bail!("ping exited with status {status}");
    }

    Ok(start.elapsed())
}

/// Return reachable mirrors sorted from fastest to slowest.
fn sorted_reachable(results: &[ProbeResult]) -> Vec<&ProbeResult> {
    let mut reachable: Vec<&ProbeResult> = results
        .iter()
        .filter(|result| result.latency.is_some())
        .collect();
    reachable.sort_by_key(|result| result.latency.expect("filtered to successful probes"));
    reachable
}

/// Sort reachable mirrors by latency and produce pacman mirrorlist text.
fn format_output(results: &[ProbeResult], keep_failed: bool, top: Option<usize>) -> String {
    let mut reachable = sorted_reachable(results);

    if let Some(limit) = top {
        reachable.truncate(limit);
    }

    let mut output = String::new();
    for result in reachable {
        output.push_str("Server = ");
        output.push_str(&result.url);
        output.push('\n');
    }

    if keep_failed {
        let failed: Vec<&ProbeResult> = results
            .iter()
            .filter(|result| result.latency.is_none())
            .collect();

        if !failed.is_empty() {
            output.push_str("\n# Unreachable or timed-out mirrors\n");
            for result in failed {
                output.push_str("# Server = ");
                output.push_str(&result.url);
                output.push('\n');
            }
        }
    }

    output
}

/// Print the latency ranking and probe details to stderr.
fn print_verbose(results: &[ProbeResult], top: Option<usize>, samples: usize) {
    let mut reachable = sorted_reachable(results);
    if let Some(limit) = top {
        reachable.truncate(limit);
    }

    if reachable.is_empty() {
        eprintln!("No reachable mirrors.");
    } else {
        eprintln!("Ranked reachable mirrors:");
        for (index, result) in reachable.iter().enumerate() {
            let latency = result
                .latency
                .expect("sorted reachable mirrors have a latency");
            eprintln!(
                "{:>3}. {:>9.3} ms  {}/{} samples  {}",
                index + 1,
                latency.as_secs_f64() * 1000.0,
                result.successful_samples,
                samples,
                result.url
            );
        }
    }

    let failed: Vec<&ProbeResult> = results
        .iter()
        .filter(|result| result.latency.is_none())
        .collect();
    if !failed.is_empty() {
        eprintln!("Unreachable or timed-out mirrors:");
        for result in failed {
            eprintln!(
                "  failed  {}/{} samples  {}",
                result.successful_samples, samples, result.url
            );
        }
    }
}

/// Write formatted mirrorlist text to stdout.
fn write_output(content: &str) -> Result<()> {
    use std::io::Write;

    let mut stdout = std::io::stdout().lock();
    stdout
        .write_all(content.as_bytes())
        .context("failed to write output to stdout")?;
    stdout.flush().context("failed to flush stdout")
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = Args::parse();

    let content = load_mirrorlist_content(&args).await?;
    let urls = parse_mirrorlist(&content, args.ignore_commented, args.https_only);

    let results = probe_all(
        &urls,
        args.method,
        args.concurrency,
        Duration::from_millis(args.timeout_ms),
        args.samples,
        args.quiet,
    )
    .await?;

    if args.verbose {
        print_verbose(&results, args.top, args.samples);
    }

    let output = format_output(&results, args.keep_failed, args.top);
    write_output(&output)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn probe_result(url: &str, latency_ms: Option<u64>, successful_samples: usize) -> ProbeResult {
        ProbeResult {
            url: url.to_string(),
            latency: latency_ms.map(Duration::from_millis),
            successful_samples,
        }
    }

    #[test]
    fn parse_mirrorlist_keeps_first_seen_order_and_deduplicates() {
        let input = "\n\
Server = https://mirror-b.example/$repo/os/$arch\n\
#Server = http://mirror-a.example/$repo/os/$arch\n\
# Server = https://mirror-c.example/$repo/os/$arch\n\
Server = https://mirror-b.example/$repo/os/$arch\n\
Server = ftp://ignored.example/$repo/os/$arch\n";

        assert_eq!(
            parse_mirrorlist(input, false, false),
            vec![
                "https://mirror-b.example/$repo/os/$arch",
                "http://mirror-a.example/$repo/os/$arch",
                "https://mirror-c.example/$repo/os/$arch",
            ]
        );
    }

    #[test]
    fn parse_mirrorlist_can_ignore_commented_entries() {
        let input = "\
Server = https://active.example/$repo/os/$arch\n\
#Server = https://commented.example/$repo/os/$arch\n";

        assert_eq!(
            parse_mirrorlist(input, true, false),
            vec!["https://active.example/$repo/os/$arch"]
        );
    }

    #[test]
    fn parse_mirrorlist_can_filter_to_https_only() {
        let input = "\
Server = http://insecure.example/$repo/os/$arch\n\
Server = https://secure.example/$repo/os/$arch\n\
#Server = http://commented.example/$repo/os/$arch\n";

        assert_eq!(
            parse_mirrorlist(input, false, true),
            vec!["https://secure.example/$repo/os/$arch"]
        );
    }

    #[test]
    fn expand_placeholders_replaces_repo_and_arch() {
        assert_eq!(
            expand_placeholders("https://mirror.example/$repo/os/$arch"),
            "https://mirror.example/core/os/x86_64"
        );
    }

    #[test]
    fn format_output_sorts_reachable_and_appends_failed_mirrors() {
        let results = vec![
            probe_result("https://slow.example/$repo/os/$arch", Some(50), 2),
            probe_result("https://fast.example/$repo/os/$arch", Some(10), 1),
            probe_result("https://failed.example/$repo/os/$arch", None, 0),
        ];

        assert_eq!(
            format_output(&results, true, None),
            "Server = https://fast.example/$repo/os/$arch\n\
Server = https://slow.example/$repo/os/$arch\n\
\n\
# Unreachable or timed-out mirrors\n\
# Server = https://failed.example/$repo/os/$arch\n"
        );
    }

    #[test]
    fn format_output_applies_top_limit() {
        let results = vec![
            probe_result("https://slow.example/$repo/os/$arch", Some(50), 1),
            probe_result("https://fast.example/$repo/os/$arch", Some(10), 1),
        ];

        assert_eq!(
            format_output(&results, false, Some(1)),
            "Server = https://fast.example/$repo/os/$arch\n"
        );
    }
}
