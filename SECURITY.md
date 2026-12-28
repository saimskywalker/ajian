# Security policy

## Supported versions

Ajian is not released yet. Only `main` gets security fixes.

| Version | Supported |
|---|---|
| `main` | yes |

## Reporting a vulnerability

Please do not open a public issue for a vulnerability.

Report it privately through GitHub's private vulnerability reporting: open the
[Security tab](https://github.com/saimskywalker/ajian/security)
and choose "Report a vulnerability". Only the maintainer can see the report.

Relevant cases include:

- a crafted disk, card or image that makes the engine or a worker crash,
  hang, read out of bounds or run code;
- a way to make `ajian-broker` open a device for writing, erase a device
  other than the confirmed one, or act on a request from another program;
- recovery or repair writing anything to the source;
- an erase method that reports success while data remains recoverable;
- a worker escaping its sandbox.

Please include:

- the smallest input that shows it (a generated image, never one with real
  personal data)
- what happened and what you expected
- the commit, the OS and version, and `rustc --version`

You should hear back usually within a week. Once a fix is ready it is merged
and the advisory is published, with credit to you unless you prefer otherwise.
