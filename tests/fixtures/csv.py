"""Reusable deterministic test fixtures."""

from __future__ import annotations

from dataclasses import dataclass
from pathlib import Path

from chooong.datasift import CsvConfig


def csv_sample(tmp_path: Path) -> Path:
    path = tmp_path / "input.csv"
    path.write_text('ID,Amount,Country\n1,"1.234,56",DE\n,"bad",AT\n3,,\n', encoding="utf-8")
    return path


# Shared with the one-off comparison against the pre-PR csv 1.4 ReaderBuilder.
# Expected values remain explicit so CI does not need a second CSV dependency.


@dataclass(frozen=True, slots=True)
class CsvCase:
    name: str
    content: bytes
    rows: tuple[tuple[str, ...], ...] | None
    csv: CsvConfig = CsvConfig()


CSV_COMPATIBILITY_CASES: tuple[CsvCase, ...] = (
    CsvCase("empty", b"", ()),
    CsvCase("blank-lines-only", b"\r\n\n\r\r\n", ()),
    CsvCase("eof-bare-field", b"a", (("a",),)),
    CsvCase("eof-empty-quoted-field", b'""', (("",),)),
    CsvCase("eof-trailing-delimiter", b"a,", (("a", ""),)),
    CsvCase("empty-fields", b",,\n", (("", "", ""),)),
    CsvCase(
        "variable-width",
        b"a,b,c\none\nx,y,z,w\n",
        (
            ("a", "b", "c"),
            ("one",),
            ("x", "y", "z", "w"),
        ),
    ),
    *(
        CsvCase(f"records-{name}", ending.join((b"a,b", b"c,d", b"")), (("a", "b"), ("c", "d")))
        for name, ending in (
            ("lf", b"\n"),
            ("cr", b"\r"),
            ("crlf", b"\r\n"),
        )
    ),
    CsvCase(
        "mixed-terminators-and-blanks",
        b"\na,b\r\n\rc,d\re,f\n\n",
        (("a", "b"), ("c", "d"), ("e", "f")),
    ),
    CsvCase("whitespace-is-not-blank", b"\r\n \r\n,\r\n", ((" ",), ("", ""))),
    CsvCase("tabs-are-not-trimmed", b"\t,\t\n", (("\t", "\t"),)),
    CsvCase("escaped-quote-at-eof", b'""""', (('"',),)),
    CsvCase("quoted-delimiter", b'"a,b",c', (("a,b", "c"),)),
    CsvCase("doubled-quotes", b'"say ""hi""",x\n', (('say "hi"', "x"),)),
    CsvCase("quoted-crlf", b'"a\r\nb",c\r\n', (("a\r\nb", "c"),)),
    CsvCase("quoted-cr-and-lf", b'"a\rb\nc",d', (("a\rb\nc", "d"),)),
    CsvCase("backslash-is-literal", b'"a\\b",x', (("a\\b", "x"),)),
    CsvCase("quote-in-unquoted-field", b'a"b,c', (('a"b', "c"),)),
    CsvCase("space-before-quote", b' "a",b', ((' "a"', "b"),)),
    CsvCase("unterminated-quoted-eof", b'"a,b', (("a,b",),)),
    CsvCase("text-after-closing-quote", b'"a"tail,b', (("atail", "b"),)),
    CsvCase(
        "configured-quote-delimiter",
        b"'a;b';'it''s'\r\n",
        (("a;b", "it's"),),
        CsvConfig(delimiter=";", quote="'", header=False),
    ),
    CsvCase("utf8-bom", b"\xef\xbb\xbfa,b\n", (("a", "b"),)),
    CsvCase("two-leading-boms", b"\xef\xbb\xbf\xef\xbb\xbfa", (("a",),)),
    CsvCase("embedded-bom", "a,\ufeffb".encode(), (("a", "\ufeffb"),)),
    CsvCase(
        "utf16-le-bom",
        "A,Été\r\nB,北".encode("utf-16"),
        (("A", "Été"), ("B", "北")),
        CsvConfig(encoding="utf-16le"),
    ),
    CsvCase(
        "utf16-be-bom",
        b"\xfe\xff" + "A,Été\r\nB,北".encode("utf-16-be"),
        (("A", "Été"), ("B", "北")),
        CsvConfig(encoding="utf-16be"),
    ),
    CsvCase(
        "utf16-le-no-bom",
        "A,Été".encode("utf-16-le"),
        (("A", "Été"),),
        CsvConfig(encoding="utf-16le"),
    ),
    CsvCase("windows1252", b"Caf\xe9,\x80", (("Café", "€"),), CsvConfig(encoding="windows-1252")),
    CsvCase("field-output-boundary", b"x" * 8192 + b",z", (("x" * 8192, "z"),)),
    CsvCase("crlf-input-boundary", b"x" * 8191 + b"\r\na,b", (("x" * 8191,), ("a", "b"))),
    CsvCase("quote-input-boundary", b'"' + b"x" * 8190 + b'""y",z', (("x" * 8190 + '"y', "z"),)),
    CsvCase(
        "unicode-input-boundary", ("x" * 8191 + "😀,北").encode(), (("x" * 8191 + "😀", "北"),)
    ),
    CsvCase(
        "utf16-input-boundary",
        ("x" * 4094 + "😀,北").encode("utf-16"),
        (("x" * 4094 + "😀", "北"),),
        CsvConfig(encoding="utf-16le"),
    ),
    CsvCase("mismatched-bom", "a,b".encode("utf-16"), None),
    CsvCase("invalid-utf8", b"a,\xff\n", None),
    CsvCase("truncated-utf16", b"\xff\xfeA\x00,\x00x", None, CsvConfig(encoding="utf-16le")),
)
