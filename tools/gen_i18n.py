#!/usr/bin/env python3
"""Gera src/i18n_pt.rs a partir de po/pt_BR.json e dos tr("...")/trf("...") do código.

Uso:
    python3 tools/gen_i18n.py                       # regenera e confere
    python3 tools/gen_i18n.py --import-po FILE.po   # puxa traduções que faltam de um .po (ex.: o do Nexus)

Falha (código 1) se algum msgid usado no código não existir em po/pt_BR.json,
para nenhuma mensagem cair em inglês por engano de digitação.
"""
import ast, json, re, sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
JSON = ROOT / "po" / "pt_BR.json"
OUT = ROOT / "src" / "i18n_pt.rs"
CALL = re.compile(r'\btrf?\(\s*"((?:[^"\\]|\\.)*)"', re.S)


def rust_unescape(raw: str) -> str:
    raw = re.sub(r"\\\n\s*", "", raw)  # continuação de linha
    out, i = [], 0
    while i < len(raw):
        c = raw[i]
        if c != "\\":
            out.append(c); i += 1; continue
        n = raw[i + 1]
        if n == "u":  # \u{XXXX}
            j = raw.index("}", i)
            out.append(chr(int(raw[i + 3:j], 16))); i = j + 1; continue
        out.append({"n": "\n", "t": "\t", '"': '"', "\\": "\\", "'": "'", "0": "\0"}[n]); i += 2
    return "".join(out)


def rust_escape(s: str) -> str:
    return s.replace("\\", "\\\\").replace('"', '\\"').replace("\n", "\\n").replace("\t", "\\t")


def used_msgids():
    ids = {}
    for f in sorted((ROOT / "src").glob("*.rs")):
        if f.name == "i18n_pt.rs":
            continue
        text = f.read_text(encoding="utf-8")
        # ignora o que está dentro de #[cfg(test)] mod tests? não: testes também usam tr via código.
        for m in CALL.finditer(text):
            ids.setdefault(rust_unescape(m.group(1)), f.name)
    return ids


def read_po(path: Path):
    po = {}
    for blk in path.read_text(encoding="utf-8").split("\n\n"):
        mi = re.search(r'^msgid (.*?)\nmsgstr (.*)$', blk, re.S | re.M)
        if not mi:
            continue
        def lit(block):
            parts = [l.strip() for l in block.splitlines() if l.strip().startswith('"')]
            return ast.literal_eval(" ".join(parts)) if parts else ""
        try:
            po[lit(mi.group(1))] = lit(mi.group(2))
        except Exception:
            pass
    return po


def main():
    data = json.loads(JSON.read_text(encoding="utf-8")) if JSON.exists() else {}
    ids = used_msgids()
    if "--import-po" in sys.argv:
        po = read_po(Path(sys.argv[sys.argv.index("--import-po") + 1]))
        added = 0
        for k in ids:
            if k not in data and k in po and po[k]:
                data[k] = po[k]; added += 1
        print(f"importadas {added} traduções")
    missing = sorted(k for k in ids if k not in data)
    for k in missing:
        print("SEM TRADUÇÃO:", repr(k), f"({ids[k]})")
    JSON.write_text(json.dumps(dict(sorted(data.items())), ensure_ascii=False, indent=1) + "\n", encoding="utf-8")
    rows = sorted((k, v) for k, v in data.items() if k in ids and v and v != k)
    with OUT.open("w", encoding="utf-8") as f:
        f.write("// GERADO por tools/gen_i18n.py a partir de po/pt_BR.json. Não edite à mão.\n")
        f.write("pub static TABLE: &[(&str, &str)] = &[\n")
        for k, v in rows:
            f.write(f'    ("{rust_escape(k)}", "{rust_escape(v)}"),\n')
        f.write("];\n")
    print(f"{len(rows)} entradas em {OUT.name}; {len(ids)} msgids no código; {len(missing)} sem tradução")
    sys.exit(1 if missing else 0)


main()
