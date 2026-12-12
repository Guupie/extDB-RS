#!/usr/bin/env python3
# Copyright (C) 2026 Luke Grandke
# SPDX-License-Identifier: GPL-3.0-or-later
# See LICENSE and NOTICE in the repository root.
"""Smoke-test a built extDB3 library via ctypes (stdlib only).

Usage: python3 scripts/smoke_test.py <path-to-extdb3.dll|.so>
Expects extdb3-conf.ini next to the library (or one level up).
"""
import ctypes
import os
import sys


def main() -> int:
    if len(sys.argv) != 2:
        print(__doc__)
        return 2
    path = os.path.abspath(sys.argv[1])
    lib = ctypes.CDLL(path)
    fn = lib.RVExtension
    fn.restype = None
    fn.argtypes = [ctypes.c_char_p, ctypes.c_int, ctypes.c_char_p]

    def call(inp: bytes, size: int = 8192) -> bytes:
        buf = ctypes.create_string_buffer(size)
        fn(buf, size, inp)
        return buf.value

    checks = [
        (b"9:VERSION", b"0.1"),
        (b"9:LOCK_STATUS", b"[0]"),
        (b"9:OUTPUTSIZE", b"8191"),
        (b"", b'[0,"Error Invalid Message"]'),
        (b"9:NOPE", b'[0,"Error Invalid Format"]'),
        (b"3:abc", b'[0,"Error Invalid Message"]'),
        (b"9:LOCK:secret", b"[1]"),
        (b"9:LOCK_STATUS", b"[1]"),
        (b"9:UNLOCK:bad", b"[0]"),
        (b"9:UNLOCK:secret", b"[1]"),
        (b"9:ADD_PROTOCOL:LOG:SMOKELOG", b"[1]"),
        (b"0:SMOKELOG:hello from smoke test", b"[1]"),
        (b"9:ADD_PROTOCOL:LOG:SMOKELOG", b'[0,"Error Protocol Name Already Taken"]'),
    ]
    failures = 0
    for inp, expected in checks:
        got = call(inp)
        ok = got == expected
        print(f"{'OK ' if ok else 'FAIL'} {inp!r} -> {got!r} (expected {expected!r})")
        failures += 0 if ok else 1

    # Tiny buffer: payload clamped to outputSize-1.
    got = call(b"9:VERSION", size=3)
    ok = got == b"0."
    print(f"{'OK ' if ok else 'FAIL'} tiny-buffer clamp -> {got!r} (expected b'0.')")
    failures += 0 if ok else 1

    # Null function pointer: must not crash, yields empty string.
    buf = ctypes.create_string_buffer(64)
    fn(buf, 64, None)
    ok = buf.value == b""
    print(f"{'OK ' if ok else 'FAIL'} null function -> {buf.value!r}")
    failures += 0 if ok else 1

    print("SMOKE", "FAILED" if failures else "OK", f"({failures} failures)")
    return 1 if failures else 0


if __name__ == "__main__":
    raise SystemExit(main())
