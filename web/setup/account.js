'use strict';
// Account tab of the feeder's setup page: links this PC to an oceania.watch account with a short code.
// It talks only to this page's own server (the tray), which passes /api/link on to the feeder's service on this PC.
// Nothing secret is typed here, and the feeder's token never reaches this page.
(function () {
  const el = id => document.getElementById(id);
  const HEADERS = { 'X-Feeder': '1' };
  const VIEWS = ['loading', 'unavailable', 'unlinked', 'starting', 'waiting', 'cancelling', 'linked', 'error'];
  let tab = 'position';
  let linked = false;        // what the feeder last said (before it has: what the tray reads from link.ini)
  let answered = false;      // the feeder has said
  let seenFlow = null;       // the id of a link attempt this page has shown
  let lost = false;          // that attempt disappeared without a result
  let openUrl = null;        // the complete link for "Open the website"
  let expiresAt = 0;         // when the shown code runs out (ms)
  let busy = false;
  let timer = null;

  function show(view) {
    VIEWS.forEach(v => { el('acct-' + v).hidden = v !== view; });
  }
  function note(text) { const n = el('acct-note'); n.textContent = text || ''; n.hidden = !text; }

  // The website's domain for a server: the server's name without its first label (feed.oceania.watch ->
  // oceania.watch), as oceania-feeder works it out.
  function linkDomain(server) {
    const labels = String(server || '').toLowerCase().replace(/:\d+$/, '').split('.').filter(Boolean);
    return labels.length > 2 ? labels.slice(1).join('.') : labels.join('.');
  }
  // "Open the website" opens a link only if it is plainly an https link to /link on that domain or a name under
  // it, with nothing else in it but the code: oceania-feeder's own rule for the link it shows. Otherwise the button stays off
  // and the address is only shown, as text.
  function siteUrl(s, server) {
    const dom = linkDomain(server);
    if (typeof s !== 'string' || !dom || s.length > 200) return null;
    // Nothing but a host name, /link and the code fits: no user name, port, other path, query or fragment.
    const m = /^https:\/\/([a-z0-9.-]+)\/link(\?code=[A-Za-z0-9-]{1,20})?$/i.exec(s);
    if (!m) return null;
    const host = m[1].toLowerCase();
    if (host !== dom && !host.endsWith('.' + dom)) return null;
    return s;
  }

  function left() {
    const s = Math.max(0, Math.round((expiresAt - Date.now()) / 1000));
    el('acct-left').textContent = s > 0
      ? 'The code can be used for another ' + (s >= 60 ? Math.floor(s / 60) + ' min ' : '') + (s % 60) + ' s.'
      : 'The code has run out, or is about to.';
  }
  setInterval(() => { if (!el('acct-waiting').hidden) left(); }, 1000);

  function feedText(f) { return f && f.message ? String(f.message) : 'Starting...'; }

  // The position is set on the website for a linked feeder: its entry here gives way to a pointer there.
  function showTabs() {
    el('tab-account').hidden = tab !== 'account';
    el('tab-settings').hidden = tab !== 'settings';
    el('tab-position').hidden = tab !== 'position' || linked;
    el('tab-position-linked').hidden = tab !== 'position' || !linked;
    el('tabbtn-position').textContent = linked ? 'Location' : 'Antenna position';
  }

  function render(d) {
    if (d.state !== 'unavailable') answered = true;
    linked = d.linked === true;
    showTabs();

    // A code this page showed that the feeder no longer knows: its service was restarted meanwhile.
    const active = d.state === 'starting' || d.state === 'waiting' || d.state === 'cancelling';
    if (active && d.flow) { seenFlow = d.flow; lost = false; }
    else if (seenFlow && d.state !== 'unavailable') {
      lost = !d.last || d.last.id !== seenFlow;
      seenFlow = null;
    }
    if (d.state === 'error') lost = false;
    note(lost && (d.state === 'unlinked' || d.state === 'linked') ? 'The feeder service was restarted, so the code that was shown no longer works. Start again.' : '');

    switch (d.state) {
      case 'unlinked': case 'starting': case 'cancelling': show(d.state); break;
      case 'waiting':
        el('acct-code').textContent = d.user_code || '';
        el('acct-uri').textContent = d.verification_uri || '';
        openUrl = siteUrl(d.verification_uri_complete, d.server) || siteUrl(d.verification_uri, d.server);
        el('acct-open').disabled = !openUrl;
        expiresAt = Date.now() + (Number(d.expires_in) || 0) * 1000;
        left();
        show('waiting');
        break;
      case 'linked': {
        const who = [d.name, d.uuid ? String(d.uuid).slice(0, 8) : ''].filter(Boolean);
        el('acct-feeder').textContent = who.length === 2 ? who[0] + ' (' + who[1] + ')' : (who[0] || '');
        el('acct-feeder-row').hidden = who.length === 0;
        el('acct-beast').textContent = feedText(d.beast);
        el('acct-mlat').textContent = feedText(d.mlat);
        const rejected = (d.beast && d.beast.state === 'rejected') || (d.mlat && d.mlat.state === 'rejected');
        el('acct-rejected').hidden = !rejected;
        el('acct-again').className = rejected ? 'primary' : '';
        show('linked');
        break;
      }
      case 'error':
        el('acct-message').textContent = d.message || 'Linking did not work.';
        show('error');
        break;
      default: show('unavailable');
    }
  }

  async function ask(path, method, body) {
    const opt = { method: method || 'GET', headers: Object.assign({}, HEADERS), cache: 'no-store' };
    if (body) { opt.headers['Content-Type'] = 'application/json'; opt.body = JSON.stringify(body); }
    try {
      const r = await fetch(path, opt);
      const d = await r.json();
      if (d && typeof d.state === 'string') return d;
    } catch (e) { /* the tray or the feeder service is not answering */ }
    return { state: 'unavailable', linked: linked };
  }

  async function refresh() { if (!busy) render(await ask('/api/link')); }

  async function act(path, body) {
    if (busy) return;
    busy = true; lost = false;
    try { render(await ask(path, 'POST', body)); } finally { busy = false; }
  }
  const start = () => act('/api/link/start', { replace: linked });
  const cancel = () => act('/api/link/cancel');

  el('acct-link').addEventListener('click', start);
  el('acct-retry').addEventListener('click', start);
  el('acct-again').addEventListener('click', start);
  el('acct-dismiss').addEventListener('click', cancel);
  document.querySelectorAll('.acct-cancel').forEach(b => b.addEventListener('click', cancel));
  el('acct-open').addEventListener('click', () => { if (openUrl) window.open(openUrl, '_blank', 'noopener,noreferrer'); });

  // The feeder is asked every 2 s while the Account tab is open and the page is in view.
  function poll() {
    clearInterval(timer); timer = null;
    if (tab === 'account' && !document.hidden) { refresh(); timer = setInterval(refresh, 2000); }
  }
  document.addEventListener('visibilitychange', poll);

  function select(name) {
    tab = name === 'account' || name === 'settings' ? name : 'position';
    showTabs();
    if (tab === 'settings') window.feederSettings.open();
    document.querySelectorAll('#tabs button').forEach(b => b.classList.toggle('on', b.dataset.tab === tab));
    if (location.hash !== '#' + tab && (tab !== 'position' || location.hash)) history.replaceState(null, '', '#' + tab);
    poll();
  }
  document.querySelectorAll('#tabs button').forEach(b => b.addEventListener('click', () => select(b.dataset.tab)));
  window.addEventListener('hashchange', () => select(location.hash.slice(1)));

  select(location.hash.slice(1));
  // Until the feeder's service answers (it may be stopped), the tray says whether this PC is linked. It also says,
  // now and every 10 s, whether the receiver found its dongle: if not, its words on what to do go above the tabs.
  function tray() {
    fetch('/api/config', { cache: 'no-store' }).then(r => r.json()).then(c => {
      if (!answered && c && c.linked === true) { linked = true; showTabs(); }
      const missing = !!c && c.dongle === 'missing' && typeof c.dongle_help === 'string';
      el('nodongle').textContent = missing ? c.dongle_help : '';
      el('nodongle').hidden = !missing;
    }).catch(() => {});
  }
  tray();
  setInterval(() => { if (!document.hidden) tray(); }, 10000);
  // Also when the page opens on the other tab: whether the PC is linked decides what that tab shows.
  if (tab !== 'account') refresh();
})();
