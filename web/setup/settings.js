'use strict';
// Settings tab of the feeder's setup page. It talks only to this page's own server (the tray program), which
// checks the settings and has Windows ask for permission before they are written.
(function () {
  const el = id => document.getElementById('set-' + id);
  const FIRST = 'first', NO_DONGLE = 'none';
  const TEXTS = ['gain', 'ais_baud', 'host', 'port', 'antsdr', 'antsdr_port'];   // the settings that are typed
  let known = null;       // the server's last answer: settings, dongles, ports, antsdr
  let busy = false;

  function say(text, cls) { const s = el('status'); s.textContent = text || ''; s.className = cls || ''; }
  function notes(list) {
    el('notes').replaceChildren(...(list || []).map(t => { const li = document.createElement('li'); li.textContent = t; return li; }));
  }

  // Fills a list: its fixed choices, then the ones found; a value that isn't plugged in now stays a choice.
  function fill(box, fixed, found, value) {
    const all = fixed.concat(found);
    if (value && !all.some(([v]) => v === value)) all.push([value, value + ' (not plugged in)']);
    box.replaceChildren(...all.map(([v, text]) => new Option(text, v)));
    box.value = value;
  }

  function show(s) {
    const dongles = [...new Set((known.dongles || []).filter(Boolean))].map(d => [d, d]);
    const ports = known.ports.map(p => [p.name, p.name + (p.daisy ? ' (dAISy)' : '')]);
    fill(el('dongle'), [[FIRST, 'The first one'], [NO_DONGLE, 'None for aircraft']], dongles, s.receiver ? NO_DONGLE : s.dongle || FIRST);
    fill(el('ais_dongle'), [['', 'None']], dongles, s.ais_dongle);
    fill(el('aircraft_port'), [['', 'None']], ports, s.aircraft_port);
    fill(el('ais_port'), [['', 'None']], ports, s.ais_port);
    for (const k of TEXTS) el(k).value = s[k];
    // For the ANTSDR that is saved, not the one being typed.
    const a = known.antsdr;
    const here = a && a.here
      ? 'In the ANTSDR, set this PC as the one to send to: ' + a.here + ', port ' + a.port + '. '
      : 'This PC has no network connection towards that address. ';
    el('antsdr_says').textContent = a ? here + a.says : '';
    el('mlat').checked = s.mlat;
    if (s.host) el('own').open = true;
  }

  function read() {
    const d = el('dongle').value, serial = el('aircraft_port').value;
    const s = { mlat: el('mlat').checked, aircraft_port: serial, ais_port: el('ais_port').value, ais_dongle: el('ais_dongle').value };
    for (const k of TEXTS) s[k] = el(k).value.trim();
    s.dongle = d === FIRST || d === NO_DONGLE ? '' : d;
    s.receiver = d !== NO_DONGLE ? '' : serial ? 'serial' : 'none';
    return s;
  }

  async function ask(path, body) {
    const opt = { headers: { 'X-Feeder': '1' }, cache: 'no-store' };
    if (body) { opt.method = 'POST'; opt.headers['Content-Type'] = 'application/json'; opt.body = JSON.stringify(body); }
    let r;
    try { r = await fetch(path, opt); }
    catch (e) { throw new Error('The feeder\'s icon near the clock isn\'t running. Start "Oceania Feeder" from the Start menu.'); }
    const d = await r.json().catch(() => ({}));
    if (!r.ok) throw new Error(d.error || 'That did not work (' + r.status + ').');
    return d;
  }

  // One thing at a time, with the form off meanwhile, and until there are settings to show: an empty form that is
  // saved would clear them.
  async function during(words, what) {
    if (busy) return;
    busy = true; el('all').disabled = true; say(words); notes();
    try { await what(); } catch (e) { say(e.message, 'err'); }
    busy = false; el('all').disabled = !known;
  }

  async function load() {
    known = await ask('/api/settings');
    show(known.settings);
    el('uuid').textContent = known.uuid || '';
    const daisy = known.ports.find(p => p.daisy);
    if (daisy && !known.settings.ais_port) notes(['A dAISy is plugged in (' + daisy.name + '), not used yet. Choose it for ships, or press Find receivers.']);
    say('');
  }

  el('find').addEventListener('click', () => during('Listening to the COM ports...', async () => {
    const f = await ask('/api/receivers', read());
    Object.assign(known, { dongles: f.dongles, ports: (await ask('/api/settings')).ports });
    show(f.settings);
    notes(f.notes);
    say('Found: ' + (f.dongles || []).length + ' RTL-SDR, ' + f.daisy + ' dAISy, ' + f.serial + ' other serial. The choices are filled in: check them, then Save.', 'ok');
  }));

  el('test').addEventListener('click', () => during('Testing the dAISy: up to a minute...', async () => {
    const s = read();
    const t = await ask('/api/ais-test', { port: s.ais_port, baud: s.ais_baud });
    say(t.version + ' on ' + s.ais_port + ' works. It sent its test message (never passed on to oceania.watch) and is listening for ships again.', 'ok');
  }));

  el('antsdr_test').addEventListener('click', () => during('Looking for the ANTSDR...', async () => {
    const t = await ask('/api/antsdr-test', read());
    say(t.says, t.connected ? 'ok' : t.answers ? '' : 'err');
  }));

  el('form').addEventListener('submit', e => {
    e.preventDefault();
    during('Saving: Windows asks for permission...', async () => {
      const s = read();
      // A serial receiver and no dongle to go with it: readsb would wait for one and read neither.
      const now = await ask('/api/settings');
      if (s.aircraft_port && !s.receiver && now.dongles && !now.dongles.length
        && confirm('No RTL-SDR is plugged in. Receive aircraft with the serial receiver only?')) { s.receiver = 'serial'; s.dongle = ''; }
      await ask('/api/settings', s);
      await load();
      say('Saved. The feeder uses the new settings within a few seconds.', 'ok');
    });
  });

  // Read once: coming back to this tab keeps what was changed but not saved.
  window.feederSettings = { open: () => { if (!known) during('Looking...', load); } };
})();
