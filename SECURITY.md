# Security policy

## Reporting a vulnerability

Report vulnerabilities privately with GitHub's [private vulnerability reporting](https://github.com/kadupulhq/rondi/security/advisories/new). Do not open a public issue or pull request for one.

Include the Rondi version (`rondi --version`), the platform, the command or request, and a small file that shows the problem if there is one. Say whether RRDtool 1.11.0 behaves the same way, if you know.

## Supported versions

Rondi is before 1.0. Fixes go to `main` and the next release; earlier releases are not patched.

## What counts

Rondi reads files, command lines and network requests that may not be trustworthy. These are vulnerabilities:

- memory unsafety, or a crash, hang or unbounded memory use caused by an `.rrd` file, an XML dump, a graph definition or a daemon request
- a request that reaches files outside the `-b` directory of an `rrdcached` started with `-B`
- a Unix socket, journal or state file that other local accounts can use without having been given access
- a release artifact whose attestation or signature does not verify

These follow from RRDtool's design and are documented, not vulnerabilities:

- `rrdcached` on TCP has no authentication or encryption
- without `-B`, `rrdcached` clients can name any file the daemon's account can open
- `rrdtool` writes through symbolic links given as output names

[docs/operations.md](docs/operations.md#security) describes how to run the daemon safely.
