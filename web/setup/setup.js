'use strict';
// Click-on-map antenna position for the Oceania Feeder. Uses tar1090's bundled OpenLayers + EGM96.
const $ = id => document.getElementById(id);
const M_PER_DEG = 111320;
let pin = null;               // [lon, lat] or null

const sat = new ol.layer.Tile({ source: new ol.source.XYZ({
  url: 'https://server.arcgisonline.com/ArcGIS/rest/services/World_Imagery/MapServer/tile/{z}/{y}/{x}',
  maxZoom: 19, attributions: 'Imagery &copy; Esri, Maxar, Earthstar Geographics' }) });
const osm = new ol.layer.Tile({ source: new ol.source.OSM(), visible: false });
const dot = new ol.Feature();
dot.setStyle(new ol.style.Style({ image: new ol.style.Circle({ radius: 8,
  fill: new ol.style.Fill({ color: 'rgba(255,60,60,.9)' }), stroke: new ol.style.Stroke({ color: '#fff', width: 3 }) }) }));
const planes = new ol.source.Vector();
const planeLayer = new ol.layer.Vector({ source: planes, style: new ol.style.Style({ image: new ol.style.Circle({ radius: 4,
  fill: new ol.style.Fill({ color: 'rgba(30,120,255,.85)' }), stroke: new ol.style.Stroke({ color: '#fff', width: 1 }) }) }) });
const view = new ol.View({ center: ol.proj.fromLonLat([134, -27]), zoom: 4, maxZoom: 21 });
const accuracy = new ol.Feature();   // "this PC's location" uncertainty circle
accuracy.setStyle(new ol.style.Style({ stroke: new ol.style.Stroke({ color: 'rgba(255,140,0,.9)', width: 2, lineDash: [6, 4] }) }));
const map = new ol.Map({ target: 'map', view, layers: [sat, osm, planeLayer,
  new ol.layer.Vector({ source: new ol.source.Vector({ features: [accuracy, dot] }) })] });

document.querySelectorAll('input[name=layer]').forEach(r => r.addEventListener('change', () => {
  const v = document.querySelector('input[name=layer]:checked').value;
  sat.setVisible(v === 'sat'); osm.setVisible(v === 'osm');
}));

const num = s => { s = String(s).trim(); return /^-?\d+(\.\d+)?$/.test(s) ? parseFloat(s) : NaN; };
const fmt = (v, d) => Number.isFinite(v) ? v.toFixed(d) : '-';

function setPin(lon, lat, recentre) {
  pin = [lon, lat];
  dot.setGeometry(new ol.geom.Point(ol.proj.fromLonLat(pin)));
  $('lat').value = lat.toFixed(6); $('lon').value = lon.toFixed(6);
  if (recentre) { view.setCenter(ol.proj.fromLonLat(pin)); if (view.getZoom() < 18) view.setZoom(18); }
  recalc();
}

map.on('singleclick', e => { const [lon, lat] = ol.proj.toLonLat(e.coordinate); setPin(lon, lat, false); scheduleGround(); });

function readFields() {
  const lat = num($('lat').value), lon = num($('lon').value);
  if (Number.isFinite(lat) && Number.isFinite(lon) && Math.abs(lat) <= 90 && Math.abs(lon) <= 180) {
    pin = [lon, lat]; dot.setGeometry(new ol.geom.Point(ol.proj.fromLonLat(pin)));
  } else pin = null;
}

function recalc() {
  readFields();
  const ground = num($('ground').value), agl = num($('agl').value);
  let amsl = NaN, ell = NaN, n = NaN;
  if (pin && Number.isFinite(ground) && Number.isFinite(agl)) {
    amsl = ground + agl;
    ell = egm96.egm96ToEllipsoid(pin[1], pin[0], amsl);
    n = ell - amsl;
  } else if (pin) { n = egm96.egm96ToEllipsoid(pin[1], pin[0], 0); }
  $('amsl').textContent = Number.isFinite(amsl) ? fmt(amsl, 1) + ' m' : '-';
  $('geoid').textContent = Number.isFinite(n) ? (n >= 0 ? '+' : '') + fmt(n, 1) + ' m' : '-';
  $('ell').textContent = Number.isFinite(ell) ? fmt(ell, 1) + ' m' : '-';
  $('save').disabled = !(pin && Number.isFinite(amsl));
  return { lat: pin && pin[1], lon: pin && pin[0], amsl, ell, agl };
}
['lat', 'lon', 'ground', 'agl'].forEach(id => $(id).addEventListener('input', recalc));
['lat', 'lon'].forEach(id => $(id).addEventListener('change', () => { if (pin) { setPin(pin[0], pin[1], true); scheduleGround(); } }));

document.querySelectorAll('button[data-n]').forEach(b => b.addEventListener('click', () => {
  if (!pin) return;
  const m = num($('step').value); if (!Number.isFinite(m)) return;
  const dn = +b.dataset.n * m, de = +b.dataset.e * m;
  const lat = pin[1] + dn / M_PER_DEG;
  const lon = pin[0] + de / (M_PER_DEG * Math.cos(lat * Math.PI / 180));
  setPin(lon, lat, false); scheduleGround();
}));
document.querySelectorAll('button[data-agl]').forEach(b => b.addEventListener('click', () => { $('agl').value = b.dataset.agl; recalc(); }));

// Ground height under the pin, from open-meteo (about 90 m grid). Runs by itself whenever the pin moves;
// the button repeats it. Only the newest request may write the field, so fast clicking can't leave a stale height.
let groundSeq = 0, groundTimer = null;
async function lookupGround() {
  if (!pin) { $('lookupnote').textContent = 'Click the map first.'; return; }
  const seq = ++groundSeq, [lon, lat] = pin;
  $('lookupnote').textContent = 'Looking up ground height...';
  try {
    const r = await fetch('https://api.open-meteo.com/v1/elevation?latitude=' + lat.toFixed(5) + '&longitude=' + lon.toFixed(5));
    if (!r.ok) throw new Error(r.status);
    const h = (await r.json()).elevation[0];
    if (seq !== groundSeq) return;
    if (!Number.isFinite(h)) throw new Error('no data');
    $('ground').value = Math.round(h); recalc();
    $('lookupnote').textContent = 'Ground ' + Math.round(h) + ' m above sea level here (open-meteo.com, ~90 m grid). Correct it if you know better.';
  } catch (e) {
    if (seq === groundSeq) $('lookupnote').textContent = 'Ground height lookup failed (offline?). Type it in, or press the button to retry.';
  }
}
function scheduleGround() { clearTimeout(groundTimer); groundTimer = setTimeout(lookupGround, 400); }
$('lookup').addEventListener('click', () => { clearTimeout(groundTimer); lookupGround(); });

// "Use this PC's location": the browser asks Windows (Wi-Fi / IP based, typically 20 m to a few km).
// Good enough to find the house; the exact antenna spot still needs a click.
$('locate').addEventListener('click', () => {
  const note = $('locatenote');
  if (!navigator.geolocation) { note.textContent = 'This browser cannot give a location. Click the map instead.'; return; }
  note.textContent = 'Asking for this PC\'s location (allow it if the browser asks)...';
  $('locate').disabled = true;
  navigator.geolocation.getCurrentPosition(p => {
    $('locate').disabled = false;
    const { latitude: lat, longitude: lon, accuracy: acc } = p.coords;
    // tar1090's OpenLayers build has only Point/LineString/MultiPoint: draw the circle as a closed 48-point line.
    const ring = [];
    for (let i = 0; i <= 48; i++) {
      const t = i / 48 * 2 * Math.PI;
      ring.push(ol.proj.fromLonLat([lon + acc * Math.sin(t) / (M_PER_DEG * Math.cos(lat * Math.PI / 180)), lat + acc * Math.cos(t) / M_PER_DEG]));
    }
    accuracy.setGeometry(new ol.geom.LineString(ring));
    setPin(lon, lat, false); scheduleGround();
    const r = Math.max(acc, 40), kmLat = r / M_PER_DEG, kmLon = r / (M_PER_DEG * Math.cos(lat * Math.PI / 180));
    const a = ol.proj.fromLonLat([lon - kmLon, lat - kmLat]), b = ol.proj.fromLonLat([lon + kmLon, lat + kmLat]);
    view.fit([a[0], a[1], b[0], b[1]], { size: map.getSize(), maxZoom: 19, padding: [40, 40, 40, 40] });
    note.textContent = 'Found to within about ' + Math.round(acc) + ' m (orange circle). Now click the exact antenna spot.';
  }, err => {
    $('locate').disabled = false;
    note.textContent = err.code === 1
      ? 'Location was refused. Allow it for this page in the browser (padlock icon), and in Windows Settings > Privacy & security > Location turn on Location services and "Let apps access your location". Or just click the map.'
      : err.code === 3 ? 'Windows took too long to find a location. Try again, or click the map.'
      : 'Windows could not work out a location (no Wi-Fi nearby or location services off). Click the map instead.';
  }, { enableHighAccuracy: true, timeout: 20000, maximumAge: 0 });
});

function say(text, cls) { const s = $('status'); s.textContent = text; s.className = cls || ''; }

$('save').addEventListener('click', async () => {
  const v = recalc();
  if (!v.lat && v.lat !== 0) return;
  const body = { lat: +v.lat.toFixed(6), lon: +v.lon.toFixed(6), alt: +v.ell.toFixed(1), alt_amsl: +v.amsl.toFixed(1), agl: +v.agl.toFixed(1) };
  $('save').disabled = true; say('Saving...');
  try {
    const r = await fetch('/api/position', { method: 'POST', headers: { 'Content-Type': 'application/json', 'X-Feeder': '1' }, body: JSON.stringify(body) });
    if (!r.ok) throw new Error((await r.text()) || ('HTTP ' + r.status));
  } catch (e) { say('Not saved: ' + e.message, 'err'); $('save').disabled = false; return; }
  say('Saved. The feeder uses the new position within a few seconds.', 'ok');
  // The tray takes one save every 8 seconds.
  await new Promise(r => setTimeout(r, 8000));
  $('save').disabled = false;
});

// Aircraft the feeder has decoded: draw them, and frame the view on them (at least 100 km wide).
let fitted = false;
const MIN_SPAN_KM = 100, MAX_SPAN_KM = 600;
function fitToTraffic(pts) {
  const med = a => { const b = a.slice().sort((x, y) => x - y); return b[Math.floor(b.length / 2)]; };
  const cLat = med(pts.map(p => p[1])), cLon = med(pts.map(p => p[0]));
  const kmLat = 111.32, kmLon = 111.32 * Math.cos(cLat * Math.PI / 180);
  const dist = pts.map(p => Math.max(Math.abs(p[1] - cLat) * kmLat, Math.abs(p[0] - cLon) * kmLon)).sort((a, b) => a - b);
  const half = Math.min(MAX_SPAN_KM / 2, Math.max(MIN_SPAN_KM / 2, dist[Math.floor(dist.length * 0.95)] * 1.1));
  const a = ol.proj.fromLonLat([cLon - half / kmLon, cLat - half / kmLat]);
  const b = ol.proj.fromLonLat([cLon + half / kmLon, cLat + half / kmLat]);
  view.fit([a[0], a[1], b[0], b[1]], { size: map.getSize(), maxZoom: 12 });
}
async function loadTraffic(force) {
  try {
    const d = await (await fetch('/data/aircraft.json', { cache: 'no-store' })).json();
    const pts = (d.aircraft || []).filter(a => typeof a.lat === 'number' && typeof a.lon === 'number').map(a => [a.lon, a.lat]);
    planes.clear();
    planes.addFeatures(pts.map(p => new ol.Feature(new ol.geom.Point(ol.proj.fromLonLat(p)))));
    $('traffic').textContent = pts.length ? pts.length + ' aircraft with a position (blue dots)' : 'No aircraft positions yet. Position them yourself, or wait for traffic.';
    if (pts.length && (force || !fitted)) { fitToTraffic(pts); fitted = true; }
    return pts.length;
  } catch (e) { $('traffic').textContent = 'No local aircraft data yet (is the feeder running?).'; return 0; }
}
$('zoomtraffic').addEventListener('click', () => loadTraffic(true));
setInterval(() => loadTraffic(false), 5000);

(async function init() {
  try {
    const saved = await (await fetch('/api/config', { cache: 'no-store' })).json();
    if (saved.agl != null) $('agl').value = saved.agl;
    if (saved.alt_amsl != null && saved.agl != null) $('ground').value = +(saved.alt_amsl - saved.agl).toFixed(1);
    const n = await loadTraffic(true);
    if (saved.lat != null && saved.lon != null) setPin(saved.lon, saved.lat, n === 0);   // only recentre on the saved pin when there is no traffic to frame
  } catch (e) { say('Could not read the current settings.', 'err'); }
  recalc();
})();
