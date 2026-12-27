#!/usr/bin/env python3
"""轻量 Rust 静态自检：括号平衡、`mod X;` 对应文件存在、预编译红线禁用项扫描。"""
from __future__ import annotations

import pathlib
import sys


def strip_code(src: str) -> str:
    out: list[str] = []
    i, n = 0, len(src)
    while i < n:
        c = src[i]
        nxt = src[i + 1] if i + 1 < n else ""
        if c == "/" and nxt == "/":
            j = src.find("\n", i)
            j = n if j < 0 else j
            out.append(" " * (j - i))
            i = j
        elif c == "/" and nxt == "*":
            depth = 1
            j = i + 2
            while j < n and depth:
                if src[j] == "/" and j + 1 < n and src[j + 1] == "*":
                    depth += 1
                    j += 2
                elif src[j] == "*" and j + 1 < n and src[j + 1] == "/":
                    depth -= 1
                    j += 2
                else:
                    j += 1
            out.append(" " * (j - i))
            i = j
        elif c == '"':
            j = i + 1
            while j < n:
                if src[j] == "\\":
                    j += 2
                elif src[j] == '"':
                    j += 1
                    break
                else:
                    j += 1
            out.append(" " * (j - i))
            i = j
        elif c == "'" and i + 2 < n and (src[i + 2] == "'" or (src[i + 1] == "\\")):
            j = src.find("'", i + 1)
            j = n if j < 0 else j + 1
            out.append(" " * (j - i))
            i = j
        else:
            out.append(c)
            i += 1
    return "".join(out)


def main() -> int:
    root = pathlib.Path(sys.argv[1] if len(sys.argv) > 1 else "src")
    errors: list[str] = []
    tests = 0
    for p in sorted(root.rglob("*.rs")):
        text = p.read_text(encoding="utf-8")
        code = strip_code(text)
        for a, b in [("{", "}"), ("[", "]"), ("(", ")")]:
            if code.count(a) != code.count(b):
                errors.append(f"{p}: unbalanced {a}{b} ({code.count(a)} vs {code.count(b)})")
        if "include!" in code:
            errors.append(f"{p}: include! is forbidden by native precompile")
        if "extern \"C\"" in code or "unsafe {" in code:
            errors.append(f"{p}: unsafe / extern C not allowed (pure mod_api)")
        tests += text.count("#[test]")
        import re
        for m in re.finditer(r"^\s*mod\s+([a-zA-Z0-9_]+)\s*;", code, re.M):
            name = m.group(1)
            if not (p.parent / f"{name}.rs").exists() and not (p.parent / name / "mod.rs").exists():
                errors.append(f"{p}: mod {name}; has no matching file")
    if errors:
        for e in errors:
            print("ERROR:", e)
        return 1
    print(f"lint_rs OK: {sum(1 for _ in root.rglob('*.rs'))} files, {tests} unit tests")
    return 0


if __name__ == "__main__":
    sys.exit(main())
