#!/usr/bin/env python3
"""Reject comments in Rust sources.

Every comment is banned, doc comments included. Only toolchain directives survive.
The scanner is a real lexer over Rust's literal grammar -- raw strings with any hash
count, byte and c-string literals, char literals against lifetimes, nested block
comments -- so `//` inside a URL in a string is not a comment.

  python3 scripts/no-comments.py --check [paths]   # file:line per comment, exit 1 on hit
  python3 scripts/no-comments.py --fix   [paths]   # strip comments in place
  python3 scripts/no-comments.py --self-test

With no paths it checks every `crates/**/*.rs` git knows (tracked or new) and delegates
(`ui/src`, `ui/tests`) to ui/scripts/no-comments.mjs, so one command covers the rule.
"""

from __future__ import annotations

import argparse
import os
import re
import subprocess
import tempfile
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))

SKIP_DIRS = {".git", "target", "node_modules", "dist"}

IDENT_START = re.compile(r"[A-Za-z_]")
IDENT_BODY = re.compile(r"[A-Za-z0-9_]")

# Directives a toolchain reads out of a comment. Everything else is deleted.
RUST_DIRECTIVES = (re.compile(r"^rustfmt::"), re.compile(r"^clippy::"))


def _skip_string(src: str, i: int) -> int:
    """Index after the string literal whose opening quote sits at i."""
    n = len(src)
    i += 1
    while i < n:
        c = src[i]
        if c == "\\":
            i += 2
        elif c == '"':
            return i + 1
        else:
            i += 1
    return n


def _skip_raw_string(src: str, i: int, prefix: int) -> int:
    """Index after a raw literal; i points at the prefix start, prefix is 1 (r) or 2 (br, cr)."""
    n = len(src)
    if prefix not in (1, 2) or i + prefix > n:
        return -1
    if src[i + prefix - 1] != "r" or (prefix == 2 and src[i] not in "bc"):
        return -1
    j = i + prefix
    hashes = 0
    while j < n and src[j] == "#":
        hashes += 1
        j += 1
    if j >= n or src[j] != '"':
        return -1
    j += 1
    closing = '"' + "#" * hashes
    end = src.find(closing, j)
    return n if end < 0 else end + len(closing)


def _skip_char(src: str, i: int) -> int:
    """Index after a char literal, or after the lifetime/label ident when i is one."""
    n = len(src)
    j = i + 1
    if j < n and src[j] == "\\":
        if src.startswith("u{", j + 1):
            close = src.find("}", j + 3)
            if close >= 0 and src.startswith("'", close + 1):
                return close + 2
            return -1
        if j + 2 < n and src[j + 2] == "'":
            return j + 3
        return -1
    if j + 1 < n and src[j + 1] == "'" and src[j] != "'":
        return j + 2
    if j < n and IDENT_START.match(src[j]):
        k = j + 1
        while k < n and IDENT_BODY.match(src[k]):
            k += 1
        return k
    return -1


def lex(src: str) -> list[tuple[int, int]]:
    """Comment spans as (start, end) pairs, in source order."""
    n = len(src)
    spans: list[tuple[int, int]] = []
    i = 0
    while i < n:
        c = src[i]
        if c == "/" and i + 1 < n:
            if src[i + 1] == "/":
                end = src.find("\n", i)
                end = n if end < 0 else end
                spans.append((i, end))
                i = end
                continue
            if src[i + 1] == "*":
                depth = 1
                j = i + 2
                while j < n and depth:
                    if src.startswith("/*", j):
                        depth += 1
                        j += 2
                    elif src.startswith("*/", j):
                        depth -= 1
                        j += 2
                    else:
                        j += 1
                spans.append((i, j))
                i = j
                continue
            i += 1
            continue
        if c == '"':
            i = _skip_string(src, i)
            continue
        if c == "'":
            end = _skip_char(src, i)
            i = end if end >= 0 else i + 1
            continue
        if c in "rbc":
            # Only r/br/cr start a raw literal; b".." and c".." keep ordinary escapes.
            raw = 1 if c == "r" else (2 if src.startswith((c + "r",), i) else 0)
            end = _skip_raw_string(src, i, raw)
            if end >= 0:
                i = end
                continue
            if c in "bc" and src.startswith(c + '"', i):
                i = _skip_string(src, i + 1)
                continue
            if c in "bc" and src.startswith(c + "'", i):
                end = _skip_char(src, i + 1)
                i = end if end >= 0 else i + 2
                continue
            i += 1
            continue
        i += 1
    return spans


def _is_directive(text: str) -> bool:
    body = text
    if body.startswith("//"):
        body = body[2:]
    elif body.startswith("/*"):
        body = body[2:-2] if body.endswith("*/") else body[2:]
        body = body.strip().lstrip("*")
    body = body.strip()
    return any(p.match(body) for p in RUST_DIRECTIVES)


def _line_starts(src: str) -> list[int]:
    starts = [0]
    for idx, ch in enumerate(src):
        if ch == "\n":
            starts.append(idx + 1)
    return starts


def _line_of(starts: list[int], pos: int) -> int:
    lo, hi = 0, len(starts) - 1
    while lo < hi:
        mid = (lo + hi + 1) // 2
        if starts[mid] <= pos:
            lo = mid
        else:
            hi = mid - 1
    return lo + 1


def check_text(src: str) -> list[tuple[int, int, str]]:
    """(line, column, text) for every offending comment."""
    starts = _line_starts(src)
    hits = []
    for start, end in lex(src):
        text = src[start:end]
        if _is_directive(text):
            continue
        line = _line_of(starts, start)
        col = start - starts[line - 1] + 1
        first = text.splitlines()[0] if text.splitlines() else text
        hits.append((line, col, first))
    return hits


def collapse_blank_lines(lines: list[str]) -> list[str]:
    """Three or more blank lines in a row become one."""
    out: list[str] = []
    run = 0
    for line in lines:
        if line.strip() == "":
            run += 1
            continue
        if run:
            out.extend([""] * (1 if run >= 3 else run))
            run = 0
        out.append(line)
    if run:
        out.extend([""] * (1 if run >= 3 else run))
    return out


def fix_text(src: str) -> str:
    """Remove every non-directive comment, drop the lines it emptied, tidy the rest."""
    keep = [(s, e) for s, e in lex(src) if not _is_directive(src[s:e])]

    starts = _line_starts(src)
    ends = [s - 1 for s in starts[1:]] + [len(src)]
    lines: list[str] = []
    for line_start, line_end in zip(starts, ends):
        line = src[line_start:line_end]
        pieces: list[str] = []
        cursor = 0
        touched = False
        for s, e in keep:
            if e <= line_start or s >= line_end:
                continue
            touched = True
            cs, ce = max(s, line_start) - line_start, min(e, line_end) - line_start
            if cs > cursor:
                pieces.append(line[cursor:cs])
            left = line[cs - 1] if cs > 0 else ""
            right = line[ce] if ce < len(line) else ""
            if left and right and not left.isspace() and not right.isspace():
                pieces.append(" ")
            cursor = max(cursor, ce)
        if cursor < len(line):
            pieces.append(line[cursor:])
        text = "".join(pieces).rstrip()
        if touched and not text.strip():
            continue
        lines.append(text)
    text = "\n".join(collapse_blank_lines(lines)).strip("\n")
    return text + "\n" if text else ""


def _rust_files(paths: list[str] | None) -> list[str]:
    if paths is None:
        out = subprocess.run(
            ["git", "ls-files", "-co", "--exclude-standard", "--", "crates"],
            cwd=ROOT,
            capture_output=True,
            text=True,
            check=True,
        ).stdout
        return [
            os.path.join(ROOT, p)
            for p in dict.fromkeys(out.splitlines())
            if p.endswith(".rs") and os.path.exists(os.path.join(ROOT, p))
        ]
    files: list[str] = []
    for p in paths:
        full = p if os.path.isabs(p) else os.path.abspath(p)
        if os.path.isdir(full):
            for base, dirs, names in os.walk(full):
                dirs[:] = [d for d in dirs if d not in SKIP_DIRS]
                files.extend(os.path.join(base, n) for n in names if n.endswith(".rs"))
        else:
            files.append(full)
    return sorted(files)


def _ui(mode: str, paths: list[str]) -> int:
    script = os.path.join(ROOT, "ui", "scripts", "no-comments.mjs")
    resolved = [os.path.abspath(p) for p in paths]
    try:
        return subprocess.run(["node", script, mode, *resolved], cwd=ROOT).returncode
    except FileNotFoundError:
        print("no-comments: node is required for ui/src and ui/tests", file=sys.stderr)
        return 2


def _holds(full: str) -> tuple[bool, bool]:
    """(has .rs, has .ts/.tsx) under a directory, stopping as soon as both are known."""
    has_rs = has_ts = False
    for base, dirs, names in os.walk(full):
        dirs[:] = [d for d in dirs if d not in SKIP_DIRS]
        for name in names:
            has_rs = has_rs or name.endswith(".rs")
            has_ts = has_ts or name.endswith((".ts", ".tsx"))
        if has_rs and has_ts:
            break
    return has_rs, has_ts


def _split(paths: list[str]) -> tuple[list[str] | None, list[str] | None, int]:
    """Explicit paths split into (rust, ts, unmatched); None means "the whole tree"."""
    if not paths:
        return None, None, 0
    rust: list[str] = []
    ts: list[str] = []
    unmatched: list[str] = []
    for p in paths:
        full = p if os.path.isabs(p) else os.path.abspath(p)
        if os.path.isdir(full):
            has_rs, has_ts = _holds(full)
            if not (has_rs or has_ts):
                print(f"no-comments: {p} holds no Rust or dashboard TypeScript", file=sys.stderr)
                unmatched.append(p)
                continue
            if has_rs:
                rust.append(p)
            if has_ts:
                ts.append(p)
        elif p.endswith(".rs"):
            if os.path.exists(full):
                rust.append(p)
            else:
                print(f"no-comments: {p} does not exist", file=sys.stderr)
                unmatched.append(p)
        elif p.endswith((".ts", ".tsx")):
            if os.path.exists(full):
                ts.append(p)
            else:
                print(f"no-comments: {p} does not exist", file=sys.stderr)
                unmatched.append(p)
        else:
            print(f"no-comments: {p} is not Rust or dashboard TypeScript", file=sys.stderr)
            unmatched.append(p)
    return rust, ts, (2 if unmatched else 0)


def run_check(paths: list[str]) -> int:
    rust, ts, unmatched = _split(paths)
    bad = 0
    for path in _rust_files(rust):
        with open(path, encoding="utf-8") as fh:
            src = fh.read()
        rel = os.path.relpath(path, ROOT) if path.startswith(ROOT) else path
        for line, col, text in check_text(src):
            print(f"{rel}:{line}:{col}: {text.strip()}")
            bad += 1
    rc = _ui("--check", ts or []) if ts is None or ts else 0
    return 1 if bad else (rc or unmatched)


def run_fix(paths: list[str]) -> int:
    rust, ts, unmatched = _split(paths)
    for path in _rust_files(rust):
        with open(path, encoding="utf-8") as fh:
            src = fh.read()
        fixed = fix_text(src)
        if fixed != src:
            with open(path, "w", encoding="utf-8") as fh:
                fh.write(fixed)
            print(f"fixed {os.path.relpath(path, ROOT)}")
    return unmatched or (_ui("--fix", ts or []) if ts is None or ts else 0)


def self_test() -> None:
    def kinds(src: str) -> list[str]:
        return [src[s:e] for s, e in lex(src)]

    assert kinds('let s = "http://x/*y*/";') == []
    assert kinds('let s = r#"a // b /* c */"#;') == []
    assert kinds('let s = r###"x "# // y"###;') == []
    assert kinds('let s = br#"//"#;') == []
    assert kinds('let s = b"// not";') == []
    assert kinds('let b = b"a\\"b"; // real') == ["// real"]
    assert kinds('let c = c"a\\"b"; // real') == ["// real"]
    assert kinds('let c = b"a\\"*/x";') == []
    assert kinds('let c = c"a\\"// not";') == []
    assert kinds('let s = br#"//"#; // real') == ["// real"]
    assert fix_text('let b = b"a\\"// not";\n// real\n') == 'let b = b"a\\"// not";\n'
    assert kinds("let c = '\\''; // real") == ["// real"]
    assert kinds("let c = 'a'; /* real */") == ["/* real */"]
    assert kinds("fn f<'a>(x: &'a str) {} // real") == ["// real"]
    assert kinds("'outer: loop { break 'outer; } // real") == ["// real"]
    assert kinds("/* a /* b */ c */ code") == ["/* a /* b */ c */"]
    assert kinds("// one\nlet x = 1; // two\n") == ["// one", "// two"]
    assert len(kinds("/// doc\n//! inner\n")) == 2
    assert kinds("let c = '\\u{1F600}';") == []
    assert kinds('let s = "a\\\n// still string";') == []
    assert kinds("// rustfmt::skip\nfn x() {}") == ["// rustfmt::skip"]
    assert kinds('let ident = r#type; // real') == ["// real"]
    assert kinds('let c = 0xff_u8; let d = 1.0e5; // real') == ["// real"]
    assert check_text("fn x() {}\n") == []
    assert [h[0] for h in check_text("x; // a\ny; /* b */\n")] == [1, 2]

    assert fix_text("fn a() {} // gone\n// whole line\nfn b() {}\n") == (
        "fn a() {}\nfn b() {}\n"
    )
    assert fix_text("// lead\nfn a() {}\n") == "fn a() {}\n"
    assert fix_text("fn a() {\n    /* x\n       y */\n    let z = 1;\n}\n") == (
        "fn a() {\n    let z = 1;\n}\n"
    )
    assert fix_text('let s = "// keep"; // drop\n') == 'let s = "// keep";\n'
    assert fix_text("// rustfmt::skip\nfn a() {}\n") == "// rustfmt::skip\nfn a() {}\n"
    assert fix_text("fn a() {}\n") == "fn a() {}\n"
    assert fix_text("// only\n\nfn a() {}\n") == "fn a() {}\n"
    assert fix_text("fn a() {}\n\n// tail\n") == "fn a() {}\n"
    assert check_text('let s = b"x\\"*/y"; // real') == [(1, 20, "// real")]
    assert fix_text("let a = 1;\n\n\n\n\nlet b = 2;\n") == "let a = 1;\n\nlet b = 2;\n"
    assert fix_text("let a = 1;\n\n\nlet b = 2;\n") == "let a = 1;\n\n\nlet b = 2;\n"
    assert fix_text("let a = 1;\n\nlet b = 2;\n") == "let a = 1;\n\nlet b = 2;\n"
    assert fix_text("foo/* barrier */bar();\n") == "foo bar();\n"
    with tempfile.TemporaryDirectory() as scratch:
        missing = os.path.join(scratch, "gone.ts")
        assert _split([missing]) == ([], [], 2), _split([missing])
    assert _split([__file__]) == ([], [], 2), _split([__file__])
    assert _split([os.path.join(ROOT, "crates", "rrouter-ui", "src")])[0] is not None
    print("no-comments.py: self-test ok")


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description="Reject comments in Rust sources.")
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--check", action="store_true", help="report every comment")
    mode.add_argument("--fix", action="store_true", help="strip comments in place")
    mode.add_argument("--self-test", action="store_true", help="assert lexer edge cases")
    parser.add_argument("paths", nargs="*")
    args = parser.parse_args(argv)

    if args.self_test:
        self_test()
        return 0
    return run_check(args.paths) if args.check else run_fix(args.paths)


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))