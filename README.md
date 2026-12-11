# pacrank

`pacrank` ranks pacman mirrors by latency. It reads a pacman mirrorlist from a
file or standard input, probes every mirror concurrently, and writes the
reachable mirrors as active `Server = ...` entries ordered from fastest to
slowest.

## Features

- Reads from a local file, standard input, or a pipeline
- Concurrent latency probes with a configurable concurrency limit
- HTTP, TCP, and ICMP probe methods
- Multiple attempts per mirror, keeping the fastest successful result
- Preserves `$repo` and `$arch` placeholders in generated `Server =` lines
- Optional list of unreachable mirrors, included as comments
- Clean stdout suitable for redirecting directly to a mirrorlist file

## Building

Requires a Rust toolchain (Edition 2021).

```sh
cargo build --release
```

The binary is written to `target/release/pacrank`.

To install it into your Cargo binary directory:

```sh
cargo install --path .
```

## Usage

```text
pacrank [OPTIONS] [FILE]
```

`FILE` is optional. When it is omitted or set to `-`, the mirrorlist is read
from standard input. When no file is passed and stdin is a terminal, `pacrank`
exits with an error instead of waiting for input.

### Piping a mirrorlist

```sh
curl -fsSL https://archlinux.org/mirrorlist/all/ | pacrank
```

Write the ranked result directly to a file with shell redirection:

```sh
curl -fsSL https://archlinux.org/mirrorlist/all/ \
  | pacrank > /tmp/mirrorlist.ranked
```

Write to a privileged destination with `tee`:

```sh
curl -fsSL https://archlinux.org/mirrorlist/all/ \
  | pacrank | sudo tee /etc/pacman.d/mirrorlist >/dev/null
```

Rank a local mirrorlist:

```sh
pacrank /etc/pacman.d/mirrorlist
```

Use a different probe method and keep unreachable mirrors at the bottom:

```sh
curl -fsSL https://archlinux.org/mirrorlist/all/ \
  | pacrank --method tcp --keep-failed
```

Keep only the five fastest reachable mirrors:

```sh
curl -fsSL https://archlinux.org/mirrorlist/all/ | pacrank --top 5
```

Show the latency ranking on stderr while writing a clean mirrorlist to stdout:

```sh
curl -fsSL https://archlinux.org/mirrorlist/all/ \
  | pacrank --verbose > mirrorlist
```

### Options

| Flag / Short | Description | Default |
| :--- | :--- | :--- |
| `[FILE]` | Mirrorlist file to read; omit or use `-` for stdin | stdin |
| `-m`, `--method <METHOD>` | Probe method: `http`, `tcp`, or `icmp` | `http` |
| `--ignore-commented` | Parse only active `Server = ...` lines | `false` |
| `--https-only` | Use only HTTPS mirrors | `false` |
| `--keep-failed` | Append unreachable mirrors as `# Server = ...` | `false` |
| `-c`, `--concurrency <N>` | Maximum simultaneous probes | `32` |
| `-t`, `--timeout-ms <MS>` | Per-probe timeout in milliseconds | `2000` |
| `-n`, `--samples <N>` | Attempts per mirror; the fastest result is kept | `2` |
| `--top <N>` | Emit only the N fastest reachable mirrors | all |
| `-q`, `--quiet` | Suppress unreachable-mirror warnings | `false` |
| `-v`, `--verbose` | Print latency ranking and probe details to stderr | `false` |

### Probe methods

- **`http`** sends a `HEAD` request and retries with `GET` if the server returns
  `405 Method Not Allowed`. `2xx` and `3xx` responses count as reachable.
- **`tcp`** resolves the mirror host and opens a TCP connection to its port
  (`443` for HTTPS, `80` for HTTP).
- **`icmp`** runs `ping -c 1 -W <timeout_secs> <host>`.

Probe targets have `$repo` expanded to `core` and `$arch` expanded to `x86_64`.
The original template URLs are preserved in the output.

## Output

Reachable mirrors are sorted by latency and written as:

```text
Server = https://mirror.example.org/$repo/os/$arch
```

With `--keep-failed`, failed mirrors are appended after a comment header:

```text
# Unreachable or timed-out mirrors
# Server = https://unreachable.example.org/$repo/os/$arch
```

Diagnostics and warnings are written to stderr, so stdout stays clean for the
generated mirrorlist.

## Development

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo build --release
```

## License

MIT. See [LICENSE](LICENSE).
