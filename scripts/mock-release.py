#!/usr/bin/env python3
"""A pretend GitHub for trying the updater without a published release.

  scripts/mock-release.py [--version 9.9.9] [--port 8765] [--rate 6] [--size 24] [--bad-sum]

Serves one release on 127.0.0.1: /latest (what api.github.com/repos/schme16/barro/releases/latest
answers), the Linux tarball and its checksums file. --rate is MB per second (so the progress bar
is on screen long enough to look at), --size is the tarball's size in MB, --bad-sum publishes a
wrong checksum, to see the update refuse. Point Barro at it, and at a file to replace instead of
the running program:

  BARRO_UPDATE_URL=http://127.0.0.1:8765/latest BARRO_UPDATE_TARGET=/tmp/barro-copy ./target/release/barro
"""
import argparse, hashlib, http.server, io, json, os, tarfile, time

ap = argparse.ArgumentParser()
ap.add_argument("--version", default="9.9.9")
ap.add_argument("--port", type=int, default=8765)
ap.add_argument("--rate", type=float, default=6.0)
ap.add_argument("--size", type=float, default=24.0)
ap.add_argument("--bad-sum", action="store_true")
a = ap.parse_args()

name = f"barro-{a.version}-linux-x86_64.tar.gz"
sums_name = f"barro-{a.version}-SHA256SUMS.txt"
buf = io.BytesIO()
with tarfile.open(fileobj=buf, mode="w:gz") as t:
    program = b"#!/bin/sh\necho 'this is the pretend Barro'\n" + os.urandom(int(a.size * 1e6))
    info = tarfile.TarInfo(f"barro-{a.version}-linux-x86_64/barro")
    info.size, info.mode = len(program), 0o755
    t.addfile(info, io.BytesIO(program))
archive = buf.getvalue()
digest = "0" * 64 if a.bad_sum else hashlib.sha256(archive).hexdigest()
sums = f"{digest}  {name}\n".encode()
base = f"http://127.0.0.1:{a.port}"
release = json.dumps({
    "tag_name": f"v{a.version}", "draft": False, "prerelease": False,
    "html_url": "https://github.com/schme16/barro/releases/tag/v" + a.version,
    "body": f"Barro {a.version}, built from pull request #12 at 3f9c2ab.\n\n- Masking: a menu with invert, grow, shrink and blur\n- Files: saving shares the triangles, so a big model saves in a blink\n- Updates: Barro tells you when a newer one is out",
    "assets": [
        {"name": name, "size": len(archive), "browser_download_url": f"{base}/{name}"},
        {"name": sums_name, "size": len(sums), "browser_download_url": f"{base}/{sums_name}"},
    ]}).encode()
files = {"/latest": release, f"/{name}": archive, f"/{sums_name}": sums}

class H(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        body = files.get(self.path)
        if body is None:
            self.send_error(404)
            return
        self.send_response(200)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        step = max(1, int(a.rate * 1e6 / 20)) if self.path.endswith(".tar.gz") else len(body)
        for i in range(0, len(body), step):
            self.wfile.write(body[i:i + step])
            if step != len(body):
                time.sleep(0.05)
    def log_message(self, *args):
        pass

print(f"pretend release {a.version} on {base}/latest ({len(archive) / 1e6:.1f} MB)", flush=True)
http.server.ThreadingHTTPServer(("127.0.0.1", a.port), H).serve_forever()
