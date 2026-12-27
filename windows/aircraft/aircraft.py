#!/usr/bin/env python3
"""The list of Australian aircraft for the feeder's local map.

  aircraft.py update        fetch the sources and rewrite aircraft-au.csv, types.json and airports-au.json here
  aircraft.py db DIR        write the files tar1090 reads (its "db2" folder) to DIR, from the three files above

An Australian civil aircraft's ICAO address follows from its registration, so CASA's register needs no addresses.
Owners' names and addresses are in that register; they are not copied.
"""
import csv, io, json, re, sys, urllib.request, zipfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
CASA = "https://services.casa.gov.au/CSV/acrftreg.csv"
MICTRONICS = "https://github.com/Mictronics/aircraft-database/raw/refs/heads/main/indexedDB_old.zip"
AIRPORTS = "https://davidmegginson.github.io/ourairports-data/airports.csv"
FIRST, LAST = 0x7C0000, 0x7FFFFF            # Australia's block of addresses
MILITARY = [["7cf800", "7cfaff"]]
FIELDS = ["icao", "reg", "type", "military", "name"]
BLOCK = 2500                                # entries in one file, as the map loads a file per prefix


def address(mark):
    """The ICAO address of VH-<mark>: three characters, A-Z then 0-9, counted in base 36."""
    n = 0
    for c in mark:
        n = n * 36 + (ord(c) - 65 if c.isalpha() else 26 + int(c))
    return f"{FIRST + n:06X}"


def is_mark(s):
    return re.fullmatch("[A-Z0-9]{3}", s) is not None


def clean(s):
    return " ".join((s or "").split())


def merge(register, mictronics, types):
    out = {}
    for icao, a in mictronics.items():
        icao = icao.upper()
        if not re.fullmatch("[0-9A-F]{6}", icao) or not FIRST <= int(icao, 16) <= LAST:
            continue
        reg, kind = clean(a.get("r")), clean(a.get("t"))
        if reg.startswith("VH-") and is_mark(reg[3:]) and address(reg[3:]) != icao:
            continue                        # a registration that cannot have this address
        out[icao] = [icao, reg, kind, "1" if a.get("f", "")[:1] == "1" else "", clean(a.get("d"))]
    for row in register:
        mark = row["Mark"].strip().upper()
        if not is_mark(mark):
            continue
        icao = address(mark)
        old = out.get(icao, ["", "", "", "", ""])
        kind = clean(row["ICAOtypedesig"]).upper()
        if kind not in types and old[2]:
            kind = old[2]
        out[icao] = [icao, f"VH-{mark}", kind, old[3], clean(f"{row['Manu']} {row['Model']}")]
    return [out[k] for k in sorted(out)]


def fetch(url):
    with urllib.request.urlopen(urllib.request.Request(url, headers={"User-Agent": "Mozilla/5.0"}), timeout=120) as r:
        return r.read()


def update():
    register = list(csv.DictReader(io.StringIO(fetch(CASA).decode("utf-8-sig", "replace"))))
    z = zipfile.ZipFile(io.BytesIO(fetch(MICTRONICS)))
    types = json.loads(z.read("types.json"))
    mictronics = json.loads(z.read("aircrafts.json"))
    rows = merge(register, mictronics, types)
    if len(register) < 15000 or len(rows) < 17000:
        sys.exit(f"too few aircraft ({len(register)} on the register, {len(rows)} in all): not updated")
    with open(HERE / "aircraft-au.csv", "w", newline="", encoding="utf-8") as f:
        w = csv.writer(f, lineterminator="\n")
        w.writerow(FIELDS)
        w.writerows(rows)
    table = {k: ["", t.get("desc") or "", t.get("wtc") or ""] for k, t in sorted(types.items())}
    write(HERE / "types.json", table)
    airports = {}
    for a in csv.DictReader(io.StringIO(fetch(AIRPORTS).decode("utf-8"))):
        if a["iso_country"] == "AU" and a["type"] != "closed":
            at = [round(float(a["latitude_deg"]), 4), round(float(a["longitude_deg"]), 4)]
            for code in {a["ident"], a["icao_code"], a["iata_code"]} - {""}:
                airports[code] = at
    write(HERE / "airports-au.json", dict(sorted(airports.items())))
    print(f"{len(rows)} aircraft ({len(register)} on the register), {len(table)} types, {len(airports)} airport codes")


def write(path, data):
    path.write_text(json.dumps(data, separators=(",", ":"), ensure_ascii=False) + "\n", encoding="utf-8")


def blocks(entries):
    """tar1090's files: X.js has the aircraft whose address starts with X, less those in the files it names as children."""
    out = {}

    def put(prefix, items):
        if len(items) <= BLOCK or len(prefix) == 5:
            out[prefix] = items
            return
        parts = {}
        for rest, v in items.items():
            parts.setdefault(rest[0], {})[rest[1:]] = v
        out[prefix] = {"children": [prefix + c for c in sorted(parts)]}
        for c, part in sorted(parts.items()):
            put(prefix + c, part)

    for d in "0123456789ABCDEF":
        put(d, {k[1:]: v for k, v in entries.items() if k[0] == d})
    return out


def db(to):
    to.mkdir(parents=True, exist_ok=True)
    entries, regs = {}, {}
    with open(HERE / "aircraft-au.csv", newline="", encoding="utf-8") as f:
        for a in csv.DictReader(f):
            entries[a["icao"]] = [a["reg"], a["type"], "10" if a["military"] else "00", a["name"]]
            if a["reg"]:
                regs[re.sub("[^A-Z0-9]", "", a["reg"].upper())] = a["icao"]
    files = blocks(entries)
    # Not compressed: the feeder's web server sends files as they are.
    for name, data in files.items():
        write(to / f"{name}.js", data)
    write(to / "files.js", sorted(files, key=lambda n: (len(n), n)))
    write(to / "regIcao.js", regs)
    write(to / "ranges.js", {"military": MILITARY})
    write(to / "operators.js", {})
    write(to / "icao_aircraft_types2.js", json.loads((HERE / "types.json").read_text(encoding="utf-8")))
    write(to / "airport-coords.js", json.loads((HERE / "airports-au.json").read_text(encoding="utf-8")))


if __name__ == "__main__":
    if sys.argv[1:] == ["update"]:
        update()
    elif len(sys.argv) == 3 and sys.argv[1] == "db":
        db(Path(sys.argv[2]))
    else:
        sys.exit(__doc__)
