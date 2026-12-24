# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- Send caller-built DNS messages with `Resolver::exchange_udp` and `Resolver::exchange_tcp` under the `client` feature.

## [0.1.0](https://github.com/RawSocketLabs/rsl/compare/dns-v0.0.3-pre1...dns-v0.1.0) - 2026-07-05

### Added

- *(dns)* add typed record accessors on Message ([#4](https://github.com/RawSocketLabs/rsl/pull/4))

### Other

- *(deps)* bump the blessed stack (consolidates dependabot PRs) ([#18](https://github.com/RawSocketLabs/rsl/pull/18))
