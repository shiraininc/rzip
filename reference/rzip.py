#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""
rzip 1.0 -- repetition-aware ultra compressor.

How it works
    1. SHA-256 chunk dedup : repeated blocks (default 1 MiB) are stored once
    2. LZMA ultra          : preset 9 | EXTREME squeezes the remaining bytes

What to expect (honest numbers)
    logs / backups / datasets with repeated blocks : 50x - 1000x+ ratio
    source code, documents, mixed text data        : 2x - 5x ratio
    photos, videos, .zip/.mp4/.jpg (pre-compressed): ~1x (no magic possible)

Archive layout (.rz, RZIP v1)
    [magic 'RZIP'][version 1][u32 meta_len]
    [xz payload: unique chunks in first-seen order]
    [json metadata: entries, chunk index, digests]

Usage
    python rzip.py compress big.log              -> big.log.rz
    python rzip.py c dir1 file2.txt -o pack.rz
    python rzip.py extract big.log.rz -d outdir
    python rzip.py verify big.log.rz
    python rzip.py info big.log.rz
"""

import argparse
import hashlib
import json
import lzma
import os
import struct
import sys
import time

MAGIC = b"RZIP"
VERSION = 1
MIB = 1 << 20
READ_BLOCK = 4 * MIB
STORE_RAM_LIMIT = 512 * MIB   # keep decoded unique chunks in RAM up to this

try:
    from rich.console import Console
    from rich.panel import Panel
    from rich.progress import (BarColumn, Progress, ProgressColumn,
                               TextColumn, TimeRemainingColumn,
                               TransferSpeedColumn)
    from rich.markup import escape
    from rich.text import Text
    HAVE_RICH = True
except Exception:
    HAVE_RICH = False


# ---------------------------------------------------------------- helpers --

def hsize(n):
    """Human readable size."""
    n = float(n)
    for unit in ("B", "KB", "MB", "GB", "TB"):
        if n < 1024.0 or unit == "TB":
            if unit == "B":
                return "%d B" % int(n)
            return "%.1f %s" % (n, unit)
        n /= 1024.0


def hnum(n):
    return "{:,}".format(int(n))


def die(msg, code=1):
    sys.stderr.write("rzip: error: %s\n" % msg)
    sys.exit(code)


if HAVE_RICH:
    class _BytesColumn(ProgressColumn):
        """Completed / total as human sizes."""

        def render(self, task):
            return Text("%s / %s" % (hsize(int(task.completed)),
                                     hsize(int(task.total or 0))))


class Progressor:
    """Progress bar: rich when available, plain stderr ticker otherwise."""

    def __init__(self, desc, total):
        self.desc = desc
        self.total = max(int(total), 1)
        self.done = 0
        self.t0 = time.time()
        self._last = 0.0
        self._dirty = False
        self._rich = None
        if HAVE_RICH:
            self._rich = Progress(
                TextColumn("[bold cyan]{task.description}"),
                BarColumn(bar_width=None),
                _BytesColumn(),
                TransferSpeedColumn(),
                TimeRemainingColumn(),
                console=Console(stderr=True, highlight=False),
            )
            self._task = self._rich.add_task(desc, total=self.total)
            self._rich.start()

    def advance(self, n):
        self.done += int(n)
        if self._rich is not None:
            self._rich.update(self._task, completed=min(self.done, self.total))
        else:
            now = time.time()
            if now - self._last >= 1.0 or self.done >= self.total:
                self._last = now
                el = max(now - self.t0, 0.001)
                speed = self.done / el
                eta = (self.total - self.done) / speed if speed > 0 else 0.0
                sys.stderr.write(
                    "\r  %s: %5.1f%%  %s / %s  %s/s  eta %3.0fs   "
                    % (self.desc, 100.0 * self.done / self.total,
                       hsize(self.done), hsize(self.total),
                       hsize(int(speed)), eta))
                self._dirty = True

    def close(self):
        if self._rich is not None:
            self._rich.stop()
        elif self._dirty:
            sys.stderr.write("\n")
            self._dirty = False


def stats_panel(title, rows):
    """Print a summary block to stdout."""
    if HAVE_RICH:
        c = Console(highlight=False)
        body = "\n".join("[bold]%s:[/] %s" % (escape(k), escape(str(v)))
                         for k, v in rows)
        c.print(Panel(body, title=title, expand=False, border_style="cyan"))
    else:
        width = max(len(k) for k, _ in rows)
        print("--- %s %s" % (title, "-" * max(8, 46 - len(title))))
        for k, v in rows:
            print("  %-*s : %s" % (width, k, v))


def sha256_file(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        while True:
            b = f.read(READ_BLOCK)
            if not b:
                break
            h.update(b)
    return h.hexdigest()


def safe_name(name):
    """Sanitize an archived file name for extraction (no traversal)."""
    name = name.replace("\\", "/")
    parts = [p for p in name.split("/")
             if p not in ("", ".", "..") and "\x00" not in p]
    return "/".join(parts) or "unnamed"


def collect_files(paths):
    """Expand inputs (files or directories) to [(archive_name, full_path)]."""
    out = []
    seen_names = set()
    for p in paths:
        if os.path.isfile(p):
            name = os.path.basename(p.rstrip("/\\")) or "file"
        elif os.path.isdir(p):
            base = os.path.dirname(os.path.abspath(p))
            for root, dirs, fns in os.walk(p):
                dirs.sort()
                fns.sort()
                for fn in fns:
                    fp = os.path.join(root, fn)
                    rel = os.path.relpath(fp, base)
                    out.append(_unique_name(safe_name(rel), seen_names))
                    out[-1] = (out[-1][0], fp)
            continue
        else:
            die("input not found: %s" % p)
        out.append(_unique_name(name, seen_names))
        out[-1] = (out[-1][0], os.path.abspath(p))
    return out


def _unique_name(name, seen):
    if name not in seen:
        seen.add(name)
        return (name, None)
    stem, ext = os.path.splitext(name)
    i = 2
    while "%s_%d%s" % (stem, i, ext) in seen:
        i += 1
    uniq = "%s_%d%s" % (stem, i, ext)
    seen.add(uniq)
    return (uniq, None)


# ------------------------------------------------------------ container IO --

def read_container(path):
    """Parse .rz header + metadata. Returns (meta, payload_end)."""
    size = os.path.getsize(path)
    if size < 9:
        die("not an rzip archive (too small): %s" % path)
    with open(path, "rb") as f:
        head = f.read(9)
        if head[:4] != MAGIC:
            die("not an rzip archive (bad magic): %s" % path)
        ver = head[4]
        if ver != VERSION:
            die("unsupported rzip version %d in %s" % (ver, path))
        (meta_len,) = struct.unpack("<I", head[5:9])
        if meta_len > size - 9:
            die("corrupt archive header (metadata length overruns file)")
        f.seek(size - meta_len)
        try:
            meta = json.loads(f.read(meta_len).decode("utf-8"))
        except (UnicodeDecodeError, json.JSONDecodeError):
            die("corrupt archive metadata in %s" % path)
    return meta, size - meta_len


class XZReader:
    """Streaming reader over the xz payload region of the archive."""

    def __init__(self, fh, start, end):
        self.fh = fh
        self.end = end
        self.d = lzma.LZMADecompressor(format=lzma.FORMAT_XZ)
        self.buf = b""
        self.eof = False
        fh.seek(start)

    def read(self, n):
        while len(self.buf) < n:
            if self.eof:
                break
            raw = self.fh.read(min(READ_BLOCK, self.end - self.fh.tell()))
            if not raw:
                break
            try:
                out = self.d.decompress(raw)
            except lzma.LZMAError as exc:
                die("archive payload corrupt: %s" % exc)
            if self.d.eof:
                self.eof = True
            self.buf += out
        if len(self.buf) < n:
            die("archive payload truncated or corrupt (expected %d more bytes)"
                % (n - len(self.buf)))
        data, self.buf = self.buf[:n], self.buf[n:]
        return data


def reconstruct(fh, meta, payload_end, dest_dir=None, progress_desc=None):
    """Rebuild entries from the payload, correctly handling any pattern of
    duplicate chunk references (a chunk may be referenced many times,
    non-adjacently, by one or several entries).

    Phase A: decode xz payload once into a store (RAM if it fits, else a
             temporary file) with one copy of every unique chunk.
    Phase B: assemble each entry by pulling its referenced chunks from the
             store in entry order.

    dest_dir=None  -> verify mode: hash in memory, write nothing.
    dest_dir=path  -> extract mode: write files, preserve mtime.
    Returns list of dicts: name, size_ok, sha_ok, size, sha_hex.
    """
    entries = meta["entries"]
    unique = meta["unique"]
    ns = [u["n"] for u in unique]
    total_stored = sum(ns)
    total_orig = sum(e["size"] for e in entries)
    store_fh, tmp_path = None, None

    # ---- phase A: decode payload -> store -------------------------------
    pr = Progressor(progress_desc + " - decode" if progress_desc else "decode",
                    total_stored) if progress_desc else None
    reader = XZReader(fh, 9, payload_end)
    try:
        if total_stored <= STORE_RAM_LIMIT:
            store = bytearray(total_stored)
            offsets = []
            pos = 0
            for n in ns:
                offsets.append(pos)
                store[pos:pos + n] = reader.read(n)
                pos += n
                if pr:
                    pr.advance(n)

            def get_chunk(k):
                return bytes(store[offsets[k]:offsets[k] + ns[k]])
        else:
            import tempfile
            with tempfile.NamedTemporaryFile(
                    delete=False, prefix="rzip-store-") as tf:
                tmp_path = tf.name
                offsets = []
                pos = 0
                for n in ns:
                    offsets.append(pos)
                    tf.write(reader.read(n))
                    pos += n
                    if pr:
                        pr.advance(n)
            store_fh = open(tmp_path, "rb")

            def get_chunk(k):
                store_fh.seek(offsets[k])
                return store_fh.read(ns[k])

        if not reader.eof:
            die("xz payload did not end cleanly; archive is truncated "
                "or corrupt")
    finally:
        if pr:
            pr.close()

    # ---- phase B: assemble entries from the store ------------------------
    pr2 = Progressor(progress_desc + " - assemble"
                     if progress_desc else "assemble",
                     total_orig) if progress_desc else None
    results = []
    try:
        for j, e in enumerate(entries):
            hasher = hashlib.sha256()
            size = 0
            target = None
            f = None
            if dest_dir is not None:
                target = os.path.join(dest_dir, safe_name(e["name"]))
                parent = os.path.dirname(target)
                if parent:
                    os.makedirs(parent, exist_ok=True)
                f = open(target, "wb")
            try:
                for idx in e["chunks"]:
                    data = get_chunk(idx)
                    hasher.update(data)
                    size += len(data)
                    if f is not None:
                        f.write(data)
                    if pr2:
                        pr2.advance(len(data))
            finally:
                if f is not None:
                    f.close()
            sha_hex = hasher.hexdigest()
            sha_ok = sha_hex == e.get("sha") and size == e["size"]
            results.append({"name": e["name"], "size": e["size"],
                            "size_ok": size == e["size"], "sha_ok": sha_ok,
                            "sha_hex": sha_hex})
            if dest_dir is not None and e.get("mtime"):
                os.utime(target, (e["mtime"], e["mtime"]))
    finally:
        if store_fh is not None:
            store_fh.close()
        if tmp_path:
            try:
                os.unlink(tmp_path)
            except OSError:
                pass
        if pr2:
            pr2.close()
    return results


# ----------------------------------------------------------------- command --

def cmd_compress(args):
    if args.chunk_mib < 1:
        die("--chunk-mib must be >= 1")
    files = collect_files(args.inputs)
    if not files:
        die("no input files to compress")

    first_name = files[0][0]
    if args.output:
        out = args.output
    elif len(args.inputs) == 1:
        base_p = args.inputs[0].rstrip("/\\")
        d, base = os.path.split(os.path.abspath(base_p))
        out = os.path.join(d, base + ".rz")
    else:
        out = "archive.rz"
    out = os.path.abspath(out)
    if any(os.path.abspath(fp) == out for _, fp in files):
        die("output archive would overwrite an input file")
    parent = os.path.dirname(out)
    if parent:
        os.makedirs(parent, exist_ok=True)

    chunk = args.chunk_mib * MIB
    total_bytes = sum(os.path.getsize(fp) for _, fp in files)

    # ---- pass 1: hash every chunk, build dedup index --------------------
    seen = {}
    unique = []          # [hash_hex, nbytes] in first-seen order
    entries = []
    t0 = time.time()
    pr = Progressor("scan / dedup index", total_bytes)
    for name, fp in files:
        fh_chunks = []
        size = 0
        whole = hashlib.sha256()
        with open(fp, "rb") as f:
            while True:
                b = f.read(chunk)
                if not b:
                    break
                whole.update(b)
                h = hashlib.sha256(b).hexdigest()
                idx = seen.get(h)
                if idx is None:
                    idx = len(unique)
                    seen[h] = idx
                    unique.append([h, len(b)])
                fh_chunks.append(idx)
                size += len(b)
                pr.advance(len(b))
        entries.append({"name": name, "size": size,
                        "mtime": int(os.path.getmtime(fp)),
                        "sha": whole.hexdigest(), "chunks": fh_chunks})
    pr.close()
    t_scan = time.time() - t0

    stored_bytes = sum(u[1] for u in unique)
    dup_slots = sum(len(e["chunks"]) for e in entries) - len(unique)
    dup_bytes = total_bytes - stored_bytes

    # ---- pass 2: write unique chunks through LZMA ultra ------------------
    filters = [{"id": lzma.FILTER_LZMA2,
                "preset": (6 if args.fast else 9) | lzma.PRESET_EXTREME}]
    if args.dict_mib:
        filters[0]["dict_size"] = args.dict_mib * MIB

    t1 = time.time()
    written = set()
    pr2 = Progressor("compress (LZMA ultra)", total_bytes)
    with open(out, "wb") as o:
        o.write(MAGIC + bytes([VERSION]) + struct.pack("<I", 0))
        xz = lzma.LZMAFile(o, "wb", format=lzma.FORMAT_XZ, filters=filters)
        for (name, fp), e in zip(files, entries):
            whole = hashlib.sha256()
            with open(fp, "rb") as f:
                while True:
                    b = f.read(chunk)
                    if not b:
                        break
                    whole.update(b)
                    h = hashlib.sha256(b).hexdigest()
                    if h not in written:
                        written.add(h)
                        xz.write(b)
                    pr2.advance(len(b))
            if whole.hexdigest() != e["sha"]:
                xz.close()
                die("input changed while compressing: %s" % fp)
        xz.close()

    meta = {"rzip": VERSION, "chunk": chunk, "entries": entries,
            "unique": [{"h": h, "n": n} for h, n in unique]}
    mbytes = json.dumps(meta, separators=(",", ":")).encode("utf-8")
    with open(out, "r+b") as o:
        o.seek(0, os.SEEK_END)
        o.write(mbytes)
        o.seek(5)
        o.write(struct.pack("<I", len(mbytes)))
    pr2.close()
    elapsed = time.time() - t1

    arch_size = os.path.getsize(out)
    ratio = total_bytes / max(arch_size, 1)
    saved = 100.0 * (1.0 - arch_size / max(total_bytes, 1))
    rows = [
        ("Original", "%s (%s bytes)" % (hsize(total_bytes), hnum(total_bytes))),
        ("Deduplicated", "%s stored  (removed %s across %s duplicate chunks)"
         % (hsize(stored_bytes), hsize(dup_bytes), hnum(dup_slots))),
        ("Archive", "%s  ->  %s" % (hsize(arch_size), out)),
        ("Ratio", "%.1f : 1   ( %.1f%% smaller )" % (ratio, saved)),
        ("Time", "%.1fs scan + %.1fs compress" % (t_scan, elapsed)),
        ("Integrity", "SHA-256 per file, XZ integrity checksum"),
    ]
    stats_panel("rzip compress", rows)


def cmd_extract(args):
    meta, payload_end = read_container(args.archive)
    results = reconstruct(open(args.archive, "rb"), meta, payload_end,
                          dest_dir=args.dest, progress_desc="extract")
    ok = True
    for r in results:
        if not r["sha_ok"]:
            ok = False
        if HAVE_RICH:
            Console(highlight=False).print(
                ("[green]OK[/] " if r["sha_ok"] else "[red]CORRUPT[/] ")
                + "%s  %s  sha256 %s..." % (
                    escape(r["name"]), hsize(r["size"]), r["sha_hex"][:12]))
        else:
            print("  [%s] %-40s %12s  sha256 %s..." % (
                "OK " if r["sha_ok"] else "BAD", r["name"][:40],
                hsize(r["size"]), r["sha_hex"][:12]))
    n = len(results)
    if ok:
        print("extracted %d file%s to %s -- all checksums verified"
              % (n, "" if n == 1 else "s", os.path.abspath(args.dest)))
    else:
        die("some files failed checksum verification", 2)


def cmd_verify(args):
    meta, payload_end = read_container(args.archive)
    results = reconstruct(open(args.archive, "rb"), meta, payload_end,
                          dest_dir=None, progress_desc="verify")
    ok = all(r["sha_ok"] for r in results)
    for r in results:
        if HAVE_RICH:
            Console(highlight=False).print(
                ("[green]VERIFIED[/] " if r["sha_ok"] else "[red]FAILED[/] ")
                + "%s  %s  sha256 %s..." % (
                    escape(r["name"]), hsize(r["size"]), r["sha_hex"][:12]))
        else:
            print("  %s %-40s %12s  sha256 %s..." % (
                "VERIFIED" if r["sha_ok"] else "FAILED",
                r["name"][:40], hsize(r["size"]), r["sha_hex"][:12]))
    if ok:
        print("all %d file%s verified: SHA-256 + size match" %
              (len(results), "" if len(results) == 1 else "s"))
    else:
        die("checksum verification FAILED", 2)


def cmd_info(args):
    meta, payload_end = read_container(args.archive)
    arch = os.path.getsize(args.archive)
    meta_len = arch - payload_end
    entries = meta["entries"]
    unique = meta["unique"]
    total = sum(e["size"] for e in entries)
    stored = sum(u["n"] for u in unique)
    slots = sum(len(e["chunks"]) for e in entries)
    dup_slots = slots - len(unique)
    payload_len = payload_end - 9

    print("Archive      : %s (%s)" % (os.path.abspath(args.archive),
                                      hsize(arch)))
    print("Format       : RZIP v%d, chunk %.1f MiB, xz payload %s, meta %s"
          % (meta.get("rzip", 1), meta["chunk"] / MIB,
             hsize(payload_len), hsize(meta_len)))
    print("Files        : %d  (total %s)" % (len(entries), hsize(total)))
    for e in entries:
        print("    %-44s %14s  sha256 %s..." % (e["name"][:44],
                                                hsize(e["size"]),
                                                e.get("sha", "?")[:12]))
    print("Dedup        : %s chunks referenced, %s unique, %s duplicate slots"
          % (hnum(slots), hnum(len(unique)), hnum(dup_slots)))
    if total:
        print("Redundancy   : %.1f%% of bytes removed by dedup before LZMA"
              % (100.0 * (1.0 - stored / total)))
        print("Ratio so far : %.1f : 1 (original -> archive)" %
              (total / max(arch, 1)))


# ------------------------------------------------------------------- main --

def build_parser():
    ap = argparse.ArgumentParser(
        prog="rzip",
        description="rzip - repetition-aware ultra compressor "
                    "(SHA-256 chunk dedup + LZMA ultra). "
                    "Huge ratios on repetitive data; ~1x on random or "
                    "already-compressed data (information theory).")
    ap.add_argument("--version", action="version", version="rzip 1.0")
    sub = ap.add_subparsers(dest="command", required=True, metavar="command")

    p = sub.add_parser("compress", aliases=["c"],
                       help="compress files/directories into a .rz archive")
    p.add_argument("inputs", nargs="+", help="files or directories")
    p.add_argument("-o", "--output",
                   help="output archive (default: <name>.rz, or archive.rz)")
    p.add_argument("--chunk-mib", type=int, default=1,
                   help="dedup chunk size in MiB (default: 1)")
    p.add_argument("--dict-mib", type=int, default=None,
                   help="override LZMA dictionary size in MiB "
                        "(default: 64 for preset 9); needs more RAM")
    p.add_argument("--fast", action="store_true",
                   help="faster LZMA preset 6 instead of ultra 9")
    p.set_defaults(func=cmd_compress)

    p = sub.add_parser("extract", aliases=["x"], help="extract a .rz archive")
    p.add_argument("archive", help=".rz archive path")
    p.add_argument("-d", "--dest", default=".",
                   help="destination directory (default: current dir)")
    p.set_defaults(func=cmd_extract)

    p = sub.add_parser("verify", aliases=["t"],
                       help="decompress in memory and verify all digests")
    p.add_argument("archive", help=".rz archive path")
    p.set_defaults(func=cmd_verify)

    p = sub.add_parser("info", aliases=["i"],
                       help="show archive contents and statistics")
    p.add_argument("archive", help=".rz archive path")
    p.set_defaults(func=cmd_info)
    return ap


def main():
    args = build_parser().parse_args()
    try:
        args.func(args)
    except KeyboardInterrupt:
        die("interrupted", 130)


if __name__ == "__main__":
    main()
