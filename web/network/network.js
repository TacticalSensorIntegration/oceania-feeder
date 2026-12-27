// The Network view: what oceania.watch's other feeders hear around this feeder's location.
// Data comes from /api/around/<kind> on this computer: oceania-feeder asks oceania.watch with this
// feeder's token, so the page never sees the token or the location.
// Everything the server sends goes into the page as text (textContent), never as HTML.
"use strict";
(function () {
  const KINDS = ["aircraft", "ships", "drones"];
  const EVERY = 5000;
  const TILE = 256;
  const cv = document.getElementById("cv");
  const ctx = cv.getContext("2d");
  const $ = (id) => document.getElementById(id);

  const data = { aircraft: [], ships: [], drones: [] };
  const credit = { aircraft: "", ships: "", drones: "" };
  let view = { lat: -27.0, lon: 134.0, z: 4 }; // Australia until the first answer
  let fitted = false;
  let selected = null; // {kind, key}
  const tiles = new Map();

  // ---- projection (Web Mercator, world pixels at zoom z)
  const toPx = (lat, lon, z) => {
    const s = TILE * Math.pow(2, z);
    const sin = Math.sin((Math.max(-85, Math.min(85, lat)) * Math.PI) / 180);
    return { x: ((lon + 180) / 360) * s, y: (0.5 - Math.log((1 + sin) / (1 - sin)) / (4 * Math.PI)) * s };
  };
  const toLL = (x, y, z) => {
    const s = TILE * Math.pow(2, z);
    const lon = (x / s) * 360 - 180;
    const n = Math.PI - (2 * Math.PI * y) / s;
    return { lat: (180 / Math.PI) * Math.atan(Math.sinh(n)), lon };
  };
  const screen = (lat, lon) => {
    const c = toPx(view.lat, view.lon, view.z), p = toPx(lat, lon, view.z);
    return { x: p.x - c.x + cv.clientWidth / 2, y: p.y - c.y + cv.clientHeight / 2 };
  };

  // ---- tiles from OpenStreetMap, as the local map uses
  function tile(z, x, y) {
    const n = Math.pow(2, z);
    const xx = ((x % n) + n) % n;
    if (y < 0 || y >= n) return null;
    const key = z + "/" + xx + "/" + y;
    let t = tiles.get(key);
    if (!t) {
      if (tiles.size > 400) tiles.clear();
      t = new Image();
      t.onload = draw;
      t.src = "https://tile.openstreetmap.org/" + key + ".png";
      tiles.set(key, t);
    }
    return t.complete && t.naturalWidth ? t : null;
  }

  // ---- symbols
  function arrow(x, y, deg, colour, size) {
    ctx.save(); ctx.translate(x, y); ctx.rotate(((deg || 0) * Math.PI) / 180);
    ctx.beginPath(); ctx.moveTo(0, -size); ctx.lineTo(size * 0.7, size); ctx.lineTo(0, size * 0.5); ctx.lineTo(-size * 0.7, size); ctx.closePath();
    ctx.fillStyle = colour; ctx.fill(); ctx.lineWidth = 1.2; ctx.strokeStyle = "#fff"; ctx.stroke(); ctx.restore();
  }
  function hull(x, y, deg, colour, moving) {
    ctx.save(); ctx.translate(x, y); ctx.rotate(((deg || 0) * Math.PI) / 180);
    ctx.beginPath();
    if (moving) { ctx.moveTo(0, -9); ctx.lineTo(5, -2); ctx.lineTo(5, 8); ctx.lineTo(-5, 8); ctx.lineTo(-5, -2); ctx.closePath(); }
    else ctx.arc(0, 0, 5, 0, 2 * Math.PI);
    ctx.fillStyle = colour; ctx.fill(); ctx.lineWidth = 1.2; ctx.strokeStyle = "#fff"; ctx.stroke(); ctx.restore();
  }
  function diamond(x, y, colour, s) {
    ctx.beginPath(); ctx.moveTo(x, y - s); ctx.lineTo(x + s, y); ctx.lineTo(x, y + s); ctx.lineTo(x - s, y); ctx.closePath();
    ctx.fillStyle = colour; ctx.fill(); ctx.lineWidth = 1.2; ctx.strokeStyle = "#fff"; ctx.stroke();
  }
  // ITU ship type groups: passenger, cargo, tanker, fishing, high speed, special, pleasure, other
  function shipColour(t) {
    if (t >= 60 && t < 70) return "#1f6feb";
    if (t >= 70 && t < 80) return "#0f7b6c";
    if (t >= 80 && t < 90) return "#b35900";
    if (t === 30) return "#8250df";
    if (t >= 40 && t < 50) return "#d4a72c";
    if (t >= 50 && t < 60) return "#2da44e";
    if (t === 36 || t === 37) return "#bf3989";
    return "#57606a";
  }

  // ---- what is on the map, for clicks
  const keyOf = (kind, o) => (kind === "aircraft" ? o.hex : kind === "ships" ? String(o.mmsi) : o.id);
  const has = (o) => typeof o.lat === "number" && typeof o.lon === "number";
  let hits = [];

  function draw() {
    const w = cv.clientWidth, h = cv.clientHeight, dpr = window.devicePixelRatio || 1;
    if (cv.width !== Math.round(w * dpr) || cv.height !== Math.round(h * dpr)) { cv.width = Math.round(w * dpr); cv.height = Math.round(h * dpr); }
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.fillStyle = "#dfe6ec"; ctx.fillRect(0, 0, w, h);
    const c = toPx(view.lat, view.lon, view.z);
    const x0 = c.x - w / 2, y0 = c.y - h / 2;
    for (let tx = Math.floor(x0 / TILE); tx <= Math.floor((x0 + w) / TILE); tx++)
      for (let ty = Math.floor(y0 / TILE); ty <= Math.floor((y0 + h) / TILE); ty++) {
        const t = tile(view.z, tx, ty);
        if (t) ctx.drawImage(t, Math.round(tx * TILE - x0), Math.round(ty * TILE - y0));
      }
    hits = [];
    const on = (k) => $("show-" + k).checked;
    if (on("ships")) for (const s of data.ships) {
      if (!has(s)) continue;
      const p = screen(s.lat, s.lon), moving = (s.speed || 0) >= 0.5;
      hull(p.x, p.y, moving ? (s.heading != null && s.heading < 360 ? s.heading : s.course) : 0, shipColour(s.shiptype), moving);
      hits.push({ kind: "ships", o: s, x: p.x, y: p.y });
    }
    if (on("aircraft")) for (const a of data.aircraft) {
      if (!has(a)) continue;
      const p = screen(a.lat, a.lon);
      arrow(p.x, p.y, a.track != null ? a.track : a.true_heading, a.alt_baro === "ground" ? "#6e7781" : "#1f6feb", 8);
      hits.push({ kind: "aircraft", o: a, x: p.x, y: p.y });
    }
    if (on("drones")) for (const d of data.drones) {
      if (!has(d)) continue;
      const p = screen(d.lat, d.lon);
      if (d.pilot && typeof d.pilot.lat === "number") {
        const q = screen(d.pilot.lat, d.pilot.lon);
        ctx.setLineDash([4, 3]); ctx.strokeStyle = "#c0392b"; ctx.lineWidth = 1.2;
        ctx.beginPath(); ctx.moveTo(p.x, p.y); ctx.lineTo(q.x, q.y); ctx.stroke(); ctx.setLineDash([]);
        ctx.fillStyle = "#7a1f14"; ctx.fillRect(q.x - 4, q.y - 4, 8, 8);
      }
      diamond(p.x, p.y, d.simulated ? "#a0a0a0" : "#c0392b", 7);
      hits.push({ kind: "drones", o: d, x: p.x, y: p.y });
    }
    if (selected) {
      const s = hits.find((x) => x.kind === selected.kind && keyOf(x.kind, x.o) === selected.key);
      if (s) { ctx.beginPath(); ctx.arc(s.x, s.y, 13, 0, 2 * Math.PI); ctx.lineWidth = 2; ctx.strokeStyle = "#1d2430"; ctx.stroke(); }
    }
  }

  // ---- details of the selected one
  const num = (v, d) => (typeof v === "number" ? v.toFixed(d) : null);
  function rows(kind, o) {
    if (kind === "aircraft") return [
      ["Callsign", (o.flight || "").trim()], ["Registration", o.r], ["Type", o.t], ["ICAO", o.hex],
      ["Altitude", o.alt_baro === "ground" ? "on the ground" : num(o.alt_baro, 0) && num(o.alt_baro, 0) + " ft"],
      ["Speed", num(o.gs, 0) && num(o.gs, 0) + " kt"], ["Track", num(o.track, 0) && num(o.track, 0) + "°"],
      ["Squawk", o.squawk], ["Operator", o.ownOp], ["Seen", num(o.seen_pos, 0) && num(o.seen_pos, 0) + " s ago"],
    ];
    if (kind === "ships") return [
      ["Name", o.shipname], ["MMSI", String(o.mmsi)], ["Callsign", o.callsign], ["IMO", o.imo != null ? String(o.imo) : null],
      ["Ship type", o.shiptype != null ? String(o.shiptype) : null], ["Class", o.class],
      ["Speed", num(o.speed, 1) && num(o.speed, 1) + " kt"], ["Course", num(o.course, 0) && num(o.course, 0) + "°"],
      ["Destination", o.destination], ["Seen", num(o.seen_pos, 0) && num(o.seen_pos, 0) + " s ago"],
    ];
    return [
      ["ID", o.id], ["Model", o.model], ["Operator ID", o.operator_id], ["Description", o.self_id],
      ["Height", num(o.height, 0) && num(o.height, 0) + " m AGL"],
      ["Altitude", num(o.alt_geom, 0) && num(o.alt_geom, 0) + " m"],
      ["Speed", num(o.speed, 1) && num(o.speed, 1) + " m/s"],
      ["Pilot", o.pilot && num(o.pilot.lat, 5) + ", " + num(o.pilot.lon, 5)],
      ["Heard by", o.transport], ["Simulated", o.simulated ? "yes" : null],
      ["Seen", num(o.seen, 0) && num(o.seen, 0) + " s ago"],
    ];
  }
  function details() {
    const t = $("details");
    t.textContent = "";
    const o = selected && data[selected.kind].find((x) => keyOf(selected.kind, x) === selected.key);
    $("none").hidden = !!o;
    if (!o) return;
    for (const [k, v] of rows(selected.kind, o)) {
      if (v == null || v === "") continue;
      const tr = t.insertRow();
      tr.insertCell().textContent = k;
      tr.insertCell().textContent = String(v);
    }
  }

  // ---- fetching
  async function poll(kind) {
    const nm = $("nm").value;
    let body = null, status = 0;
    try {
      const r = await fetch("/api/around/" + kind + "?nm=" + encodeURIComponent(nm), { headers: { "X-Feeder": "1" }, cache: "no-store" });
      status = r.status;
      body = await r.json();
    } catch (e) { body = null; }
    const msg = $("s-" + kind);
    if (status === 200 && body && typeof body === "object") {
      const list = kind === "aircraft" ? body.ac : body[kind];
      data[kind] = Array.isArray(list) ? list.filter((x) => x && typeof x === "object") : [];
      credit[kind] = typeof body.attribution === "string" ? body.attribution : typeof body.credit === "string" ? body.credit : "";
      msg.textContent = "";
    } else if (status === 503) {
      msg.textContent = (body && typeof body.error === "string") ? body.error : "Loading...";
    } else {
      data[kind] = [];
      msg.textContent = (body && typeof body.error === "string") ? body.error
        : status === 0 || status >= 500 ? "Feeder not running." : "Not available.";
    }
    $("n-" + kind).textContent = data[kind].filter(has).length || "";
    $("attrib").textContent = [...new Set(Object.values(credit).filter(Boolean))].join(" ");
    if (!fitted && data[kind].some(has)) fit(), (fitted = true);
    details();
    draw();
  }
  function pollAll() { for (const k of KINDS) if ($("show-" + k).checked) poll(k); }

  function fit() {
    const pts = [];
    for (const k of KINDS) if ($("show-" + k).checked) for (const o of data[k]) if (has(o)) pts.push(o);
    if (!pts.length) return;
    const la = pts.map((p) => p.lat), lo = pts.map((p) => p.lon);
    const s = Math.min(...la), n = Math.max(...la), wst = Math.min(...lo), e = Math.max(...lo);
    view.lat = (s + n) / 2; view.lon = (wst + e) / 2;
    for (let z = 12; z >= 3; z--) {
      const a = toPx(n, wst, z), b = toPx(s, e, z);
      if (b.x - a.x < cv.clientWidth - 60 && b.y - a.y < cv.clientHeight - 60) { view.z = z; break; }
      view.z = z;
    }
    draw();
  }

  // ---- moving the map
  function zoom(by, sx, sy) {
    const z = Math.max(2, Math.min(17, view.z + by));
    if (z === view.z) return;
    if (sx == null) { view.z = z; draw(); return; }
    const c = toPx(view.lat, view.lon, view.z);
    const px = c.x + sx - cv.clientWidth / 2, py = c.y + sy - cv.clientHeight / 2;
    const at = toLL(px, py, view.z), after = toPx(at.lat, at.lon, z);
    const nc = toLL(after.x - sx + cv.clientWidth / 2, after.y - sy + cv.clientHeight / 2, z);
    view = { lat: nc.lat, lon: nc.lon, z };
    draw();
  }
  let drag = null;
  cv.addEventListener("pointerdown", (e) => { drag = { x: e.clientX, y: e.clientY, moved: false }; cv.setPointerCapture(e.pointerId); });
  cv.addEventListener("pointermove", (e) => {
    if (!drag) return;
    const dx = e.clientX - drag.x, dy = e.clientY - drag.y;
    if (!drag.moved && Math.abs(dx) + Math.abs(dy) < 4) return;
    drag.moved = true; cv.classList.add("drag");
    const c = toPx(view.lat, view.lon, view.z), n = toLL(c.x - dx, c.y - dy, view.z);
    view.lat = n.lat; view.lon = n.lon; drag.x = e.clientX; drag.y = e.clientY;
    draw();
  });
  cv.addEventListener("pointerup", (e) => {
    cv.classList.remove("drag");
    const d = drag; drag = null;
    if (!d || d.moved) return;
    const r = cv.getBoundingClientRect(), x = e.clientX - r.left, y = e.clientY - r.top;
    let best = null, bd = 14 * 14;
    for (const h of hits) { const dd = (h.x - x) ** 2 + (h.y - y) ** 2; if (dd < bd) { bd = dd; best = h; } }
    selected = best ? { kind: best.kind, key: keyOf(best.kind, best.o) } : null;
    details(); draw();
  });
  cv.addEventListener("wheel", (e) => {
    e.preventDefault();
    const r = cv.getBoundingClientRect();
    zoom(e.deltaY < 0 ? 1 : -1, e.clientX - r.left, e.clientY - r.top);
  }, { passive: false });
  $("zin").onclick = () => zoom(1);
  $("zout").onclick = () => zoom(-1);
  $("fit").onclick = fit;
  $("nm").onchange = () => { fitted = false; pollAll(); };
  for (const k of KINDS) $("show-" + k).onchange = () => { if ($("show-" + k).checked) poll(k); draw(); };
  window.addEventListener("resize", draw);

  const cr = $("credit");
  cr.append("© ");
  const a = document.createElement("a");
  a.href = "https://www.openstreetmap.org/copyright"; a.target = "_blank"; a.rel = "noopener"; a.textContent = "OpenStreetMap contributors";
  cr.append(a);

  draw();
  pollAll();
  setInterval(() => { if (!document.hidden) pollAll(); }, EVERY);
})();
