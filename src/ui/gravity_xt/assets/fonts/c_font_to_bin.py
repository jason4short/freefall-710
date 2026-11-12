#!/usr/bin/env python3
"""Extract a u8g2 font from bdfconv's C output into the raw binary that u8g2-fonts loads.

Usage: c_font_to_bin.py <input.c> <font_name> <output.u8g2font>
"""

import re
import sys


def unescape_c(s: str) -> bytes:
    out = bytearray()
    i = 0
    while i < len(s):
        c = s[i]
        if c != "\\":
            out += c.encode("latin-1")
            i += 1
            continue
        i += 1
        c = s[i]
        if c in "01234567":
            m = re.match(r"[0-7]{1,3}", s[i:])
            out.append(int(m.group(0), 8))
            i += len(m.group(0))
        elif c == "x":
            m = re.match(r"[0-9a-fA-F]+", s[i + 1 :])
            out.append(int(m.group(0), 16))
            i += 1 + len(m.group(0))
        else:
            simple = {"n": 10, "t": 9, "r": 13, "a": 7, "b": 8, "f": 12, "v": 11}
            out.append(simple.get(c, ord(c)))
            i += 1
    return bytes(out)


def main() -> None:
    src_path, name, out_path = sys.argv[1:4]
    with open(src_path, encoding="latin-1") as f:
        src = f.read()

    decl = re.search(
        r"const\s+uint8_t\s+"
        + re.escape(name)
        + r'\[(\d+)\][^=]*=((?:\s*"(?:[^"\\]|\\.)*")+)\s*;',
        src,
        re.S,
    )
    if decl is None:
        sys.exit(f"font {name} not found in {src_path}")
    length = int(decl.group(1))
    literals = re.findall(r'"((?:[^"\\]|\\.)*)"', decl.group(2))
    # The declared array length includes the string literal's trailing NUL.
    data = b"".join(unescape_c(lit) for lit in literals) + b"\0"
    if len(data) != length:
        sys.exit(f"decoded {len(data)} bytes, declaration says {length}")
    with open(out_path, "wb") as f:
        f.write(data)
    print(f"wrote {length} bytes to {out_path}")


if __name__ == "__main__":
    main()
