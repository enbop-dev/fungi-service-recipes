---
fungi: service/v1
id: static-site

run:
  provider: wasmtime
  source:
    url: https://github.com/enbop/static-site-wasi/releases/download/v0.1.0/static-site.wasm
  mounts:
    - from: $fungi.workspace/public
      to: workspace/public

publish:
  http:
    tcp:
      host: 127.0.0.1
      port: 18474
    client:
      kind: web
      path: /
---

# Static Site

Serve a trusted static site from `$fungi.workspace/public` with
[Static Site WASI](https://github.com/enbop/static-site-wasi) v0.1.0.
Fungi downloads the WASIp2 command from the
[release](https://github.com/enbop/static-site-wasi/releases/tag/v0.1.0).
It does not install site content or enforce component checksums.
See [verification](#source-and-verification) before running or extracting files.

## Install or upgrade

Use a Wasmtime-enabled Fungi build. Check the mount path and its parents for
symlinks and untrusted writers. Place `index.html` and its assets in a dedicated
`public` directory under the Fungi workspace. To start with the optional
[welcome page](https://github.com/enbop/static-site-wasi/releases/download/v0.1.0/welcome.zip),
extract it in an empty directory and copy the contents of its `public/`
folder into a new site directory.

With the daemon running, apply this manifest from the recipe directory and
inspect the service.

```sh
fungi service apply static-site ./static-site.fungi.md --start
fungi service inspect static-site --verbose
curl -I http://127.0.0.1:18474/
```

The [v0.9.2 recipe](https://github.com/enbop/fungi-service-recipes/tree/v0.9.2/recipes/static-site)
used a locally built component. Refreshing the catalog does not update existing
services. Reapply under the same instance name to switch to the release binary.
The site directory and port are unchanged. For a custom site directory,
edit only the mount's `from` in a local copy. Keep the single guest mount
at `workspace/public`.

The component binds IPv4 loopback on port 18474. Use the published `http`
endpoint through a Fungi client or open the URL locally. The Host header must
use `127.0.0.1` or `localhost`, optionally with a port. Only run one instance
per host. Site files are read on demand.

## Scope and limits

Paths such as `/game/` and `/robot/` on the same scheme, host and port share
a browser origin and `localStorage`. Keep mutually untrusted sites on separate
origins.

- GET and HEAD only. A trailing slash selects `index.html`. No listings,
  uploads, range requests or persistent connections. Weak ETags use file size
  and modification time when available. Preserve distinct timestamps on edits.
- Put scripts and styles in separate same-origin files. The content security
  policy blocks inline code, external resources, workers and framing.
- Use a dedicated directory with trusted writers and no links, special files
  or secrets. This includes checking who can write via other workspace services.
  The server rejects dot-prefixed path segments, symlinks and multiply linked
  files. Paths are limited to 16 segments of up to 255 bytes each.
- The command opens files for reading and makes no outbound connections.
  Fungi can grant writable directory and broader network capabilities to the
  component. Protect the installed binary and the directory above the mount.
  There is no HTTP authentication. Local processes and peers granted access to
  the endpoint can read the site.
- One poll loop handles up to 16 clients and admits up to 1024 connections
  per one-second window. Headers have an 8 KiB limit and a two-second deadline.
  Responses stream in chunks of up to 64 KiB with a 30-second total deadline.
  Slow transfers may be cut short. Filesystem metadata operations can stall
  the loop, so prefer a local directory.

## Source and verification

- [v0.1.0 checksums](https://github.com/enbop/static-site-wasi/releases/download/v0.1.0/SHA256SUMS)
- `static-site.wasm` SHA-256: `960b84fcbb5760afbf8d2d15e0c30fa6779ade98100df1b49b9ad5944369d72b`
- `welcome.zip` SHA-256: `7c4bfadddb1845d7657ac7ffea7fb2589dfaf00b1c1838d6df28907b27bffdf8`

To verify before running, download the component from `run.source.url` and compare
`sha256sum static-site.wasm` with the digest here. After a match, keep the
file outside the site directory and replace `run.source.url` with
`run.source.file` pointing to the verified file in a local manifest.
Check the optional ZIP before extracting it.
