"""check_aircraft.py DB2: looks every aircraft of aircraft-au.csv up in the map's files, the way tar1090 does."""
import csv, json, sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "aircraft"))
import aircraft

db2, seen = Path(sys.argv[1]), {}


def load(name):
    if name not in seen:
        seen[name] = json.loads((db2 / f"{name}.js").read_text(encoding="utf-8"))     # fails if it is compressed
    return seen[name]


def look_up(icao):
    for n in range(1, 6):
        data = load(icao[:n])
        if icao[n:] in data:
            return data[icao[n:]]
        if icao[: n + 1] not in data.get("children", []):
            return None


assert aircraft.address("FQK") == "7C1B9A" and aircraft.address("EBE") == "7C1468"
rows = list(csv.DictReader(open(aircraft.HERE / "aircraft-au.csv", encoding="utf-8")))
assert len(rows) > 17000 and list(rows[0]) == aircraft.FIELDS
for a in rows:
    assert look_up(a["icao"])[:2] == [a["reg"], a["type"]], a
for d in "0123456789ABCDEF":
    load(d)
assert look_up("A00001") is None
for name in ("icao_aircraft_types2", "operators", "ranges", "regIcao", "airport-coords"):
    load(name)
assert load("airport-coords")["YSSY"][0] < -33
print(f"{len(rows)} aircraft looked up")
