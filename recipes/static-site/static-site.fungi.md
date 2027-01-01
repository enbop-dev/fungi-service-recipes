---
fungi: service/v1
id: static-site

run:
  provider: wasmtime
  source:
    file: $fungi.root/components/static-site.wasm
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

Serve a trusted static site from `$fungi.workspace/public` with a long-running
WASIp2 command. The catalog distributes the manifest only. Build and install the
component on the service host before applying this recipe.

## Install

Use a Wasmtime-enabled Fungi build and a recent stable Rust toolchain. From the
[Fungi Service Recipes](https://github.com/enbop/fungi-service-recipes) checkout
matching the manifest, run the following on a Unix host. Set `root` to the
daemon's `$fungi.root` (normally `$HOME/Fungi` for stable or `$HOME/FungiDev`
for development builds). Check the mount path and its parents for symlinks
and untrusted writers before installing. Use a new site directory or review
its contents first.

```sh
cd recipes/static-site
rustup target add wasm32-wasip2
cargo build --locked --release --target wasm32-wasip2
root="$HOME/Fungi"
mkdir -p "$root/components" "$root/workspace/public"
install -m 0644 target/wasm32-wasip2/release/static-site.wasm "$root/components/static-site.wasm"
```

Place `index.html` and its assets in `$root/workspace/public`. With the Fungi
daemon running, apply the local manifest and check the service.

```sh
fungi service apply static-site ./static-site.fungi.md --start
fungi service inspect static-site --verbose
curl -I http://127.0.0.1:18474/
```

The component binds IPv4 loopback on port 18474. Use the published `http`
endpoint through a Fungi client or open the URL locally. The Host header must
use `127.0.0.1` or `localhost`, optionally with a port. Only run one instance
per host. Reapply after replacing the component. Site files are read on demand.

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
