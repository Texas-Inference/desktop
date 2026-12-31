#!/usr/bin/env python3
"""Verify step for ti-agent (spec section 8.2 step 4, check CI-01).

- `--version` prints the expected line.
- The binary contains none of the byte strings in verify-strings.txt.
- Linkage: only system libraries. macOS: `otool -L` lists only /usr/lib and
  /System/Library. Linux: every DT_NEEDED entry is a glibc or compiler runtime
  library. Windows: every imported DLL exists in %SystemRoot%\\System32, is an
  api-ms-win or ext-ms-win set, or is the MSVC runtime.

Usage: verify_binary.py --binary PATH --target TRIPLE --version-line TEXT
                        --strings verify-strings.txt [--skip-version]
Prints PASS or FAIL lines and exits 1 on any failure.
"""

import argparse
import os
import re
import struct
import subprocess
import sys

LINUX_ALLOWED = re.compile(
    r"^(libc|libm|libgcc_s|libpthread|libdl|librt|libutil|ld-linux(-x86-64|-aarch64)?)\.so(\.\d+)*$"
)
WINDOWS_ALWAYS = re.compile(r"^(api-ms-win-.*|ext-ms-win-.*|vcruntime140(_1)?\.dll)$", re.I)


def load_strings(path: str) -> list[str]:
    needles = []
    with open(path, encoding="utf-8") as handle:
        for line in handle:
            line = line.rstrip("\n")
            if line and not line.startswith("#"):
                needles.append(line)
    return needles


def check_strings(data: bytes, needles: list[str]) -> list[str]:
    return [needle for needle in needles if needle.encode() in data]


def linux_needed(path: str) -> list[str]:
    output = subprocess.run(
        ["readelf", "-d", "-W", path], check=True, capture_output=True, text=True
    ).stdout
    return re.findall(r"\(NEEDED\)\s+Shared library: \[([^\]]+)\]", output)


def macos_libraries(path: str) -> list[str]:
    output = subprocess.run(["otool", "-L", path], check=True, capture_output=True, text=True).stdout
    return [line.split()[0] for line in output.splitlines()[1:] if line.strip()]


def pe_imports(data: bytes) -> list[str]:
    """DLL names from the import and delay-import tables of a PE32 or PE32+ file."""
    if data[:2] != b"MZ":
        raise ValueError("not a PE file")
    pe = struct.unpack_from("<I", data, 0x3C)[0]
    if data[pe : pe + 4] != b"PE\0\0":
        raise ValueError("missing PE signature")
    coff = pe + 4
    sections_count = struct.unpack_from("<H", data, coff + 2)[0]
    optional_size = struct.unpack_from("<H", data, coff + 16)[0]
    optional = coff + 20
    magic = struct.unpack_from("<H", data, optional)[0]
    directories = optional + (112 if magic == 0x20B else 96)
    sections = []
    table = optional + optional_size
    for index in range(sections_count):
        entry = table + index * 40
        vsize, vaddr, raw_size, raw_ptr = struct.unpack_from("<IIII", data, entry + 8)
        sections.append((vaddr, max(vsize, raw_size), raw_ptr))

    def offset(rva: int) -> int:
        for vaddr, size, raw_ptr in sections:
            if vaddr <= rva < vaddr + size:
                return raw_ptr + (rva - vaddr)
        raise ValueError(f"RVA {rva:#x} is outside every section")

    def name_at(rva: int) -> str:
        start = offset(rva)
        return data[start : data.index(b"\0", start)].decode("ascii", "replace")

    names = []
    import_rva = struct.unpack_from("<I", data, directories + 8)[0]
    if import_rva:
        cursor = offset(import_rva)
        while True:
            fields = struct.unpack_from("<IIIII", data, cursor)
            if not any(fields):
                break
            names.append(name_at(fields[3]))
            cursor += 20
    delay_rva = struct.unpack_from("<I", data, directories + 13 * 8)[0]
    if delay_rva:
        cursor = offset(delay_rva)
        while True:
            fields = struct.unpack_from("<IIIIIIII", data, cursor)
            if not any(fields):
                break
            names.append(name_at(fields[1]))
            cursor += 32
    return names


def windows_bad_imports(names: list[str]) -> list[str]:
    system32 = os.path.join(os.environ.get("SystemRoot", r"C:\Windows"), "System32")
    bad = []
    for name in names:
        if WINDOWS_ALWAYS.match(name):
            continue
        if os.path.isfile(os.path.join(system32, name)):
            continue
        bad.append(name)
    return bad


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", required=True)
    parser.add_argument("--target", required=True)
    parser.add_argument("--version-line", required=True)
    parser.add_argument("--strings", required=True)
    parser.add_argument("--skip-version", action="store_true")
    args = parser.parse_args()

    failed = False
    with open(args.binary, "rb") as handle:
        data = handle.read()

    if args.skip_version:
        print("SKIP version (cross build)")
    else:
        version = subprocess.run(
            [args.binary, "--version"], capture_output=True, text=True, timeout=60
        ).stdout.strip()
        if version == args.version_line:
            print(f"PASS version: {version}")
        else:
            print(f"FAIL version: expected '{args.version_line}', got '{version}'")
            failed = True

    found = check_strings(data, load_strings(args.strings))
    if found:
        print(f"FAIL CI-01 strings: ti-agent contains {', '.join(repr(s) for s in found)}")
        failed = True
    else:
        print("PASS CI-01 strings: no forbidden string in ti-agent")

    if "apple-darwin" in args.target:
        bad = [
            lib
            for lib in macos_libraries(args.binary)
            if not (lib.startswith("/usr/lib/") or lib.startswith("/System/Library/"))
        ]
    elif "linux" in args.target:
        bad = [lib for lib in linux_needed(args.binary) if not LINUX_ALLOWED.match(lib)]
    elif "windows" in args.target:
        bad = windows_bad_imports(pe_imports(data))
    else:
        print(f"FAIL linkage: unknown target {args.target}")
        return 1
    if bad:
        print(f"FAIL CI-01 linkage: non-system libraries {', '.join(bad)}")
        failed = True
    else:
        print("PASS CI-01 linkage: only system libraries")

    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
