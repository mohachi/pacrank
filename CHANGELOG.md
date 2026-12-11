# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.3.0] - 2026-12-11

### Added

- Added `--top <N>` to emit only the N fastest reachable mirrors.
- Added `--quiet` to suppress unreachable-mirror warnings.
- Added `--verbose` to print the latency ranking and probe details to stderr.
- Added `--https-only` to filter out HTTP mirrors.
- Added unit tests for parsing, formatting, and placeholder expansion.
- Added CLI integration tests covering stdin, `--top`, `--quiet`, `--verbose`, and `--https-only`.

## [0.2.0] - 2026-12-11

### Removed

- Removed the `-o` / `--output` option. Ranked output is written to stdout, so
  shell redirection or `tee` can be used instead.

## [0.1.0] - 2026-12-11

### Added

- Initial release.
- Read mirrorlists from a file, standard input, or a shell pipeline.
- Concurrent latency probing with a configurable semaphore limit.
- HTTP, TCP, and ICMP probe methods.
- Multiple samples per mirror with fastest-result selection.
- Input validation and ordered deduplication of mirror URLs.
- Placeholder expansion for probe targets while preserving original URLs in output.
- Fastest-first sorting of reachable mirrors.
- Optional output file support with automatic parent-directory creation.
- `--keep-failed` support for appending unreachable mirrors as comments.
- MIT license, README, changelog, and Rust project ignores.
