#!/usr/bin/env node
// End-to-end test of the dbdoc browser UI. No npm packages: Node 22+ (global WebSocket and fetch)
// drives headless Edge or Chrome through the DevTools protocol.
//
//   node tests/ui_e2e/run.js --killer <path to killer(.exe)> [--root <dbdoc folder>] [--port 8819]
//                            [--browser <edge/chrome path>] [--headed] [--keep] [--only name,name]
//
// It makes a temp folder with a SQLite database (customers, orders -> customers FK), a dbdoc.json
// for it and its own DBDOC_HOME, starts `dbdoc ui` on 127.0.0.1:<port>, opens the page and checks:
// no page errors, every header view opens, query -> rows, Explain -> plan graph, chart, Ctrl+K
// palette -> theme, ER diagram draws the FK edge, every Tools entry, saved-query round trip.
// Views and tools are discovered from the page, so new ones are covered automatically.
// Exit code 0 = all passed, 1 = a check failed, 2 = setup problem (no browser, no killer, ...).
'use strict';
const fs = require('fs');
const os = require('os');
const path = require('path');
const http = require('http');
const { spawn, spawnSync } = require('child_process');

// ---- arguments ------------------------------------------------------------------------------
function parseArgs(argv) {
  const o = { killer: process.env.KILLER || null, root: path.resolve(__dirname, '..', '..'), port: 8819, browser: process.env.DBDOC_E2E_BROWSER || null, headed: false, keep: false, only: null, timeout: 20000 };
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    const val = () => { if (i + 1 >= argv.length) throw new Error(a + ' needs a value'); return argv[++i]; };
    if (a === '--killer') o.killer = val();
    else if (a === '--root') o.root = path.resolve(val());
    else if (a === '--port') o.port = parseInt(val(), 10);
    else if (a === '--browser') o.browser = val();
    else if (a === '--headed') o.headed = true;
    else if (a === '--keep') o.keep = true;
    else if (a === '--only') o.only = val().split(',').map(s => s.trim()).filter(Boolean);
    else if (a === '--timeout') o.timeout = parseInt(val(), 10);
    else if (a === '-h' || a === '--help') { console.log(fs.readFileSync(__filename, 'utf8').split('\n').slice(1, 14).map(l => l.replace(/^\/\/ ?/, '')).join('\n')); process.exit(0); }
    else throw new Error('unknown argument ' + a);
  }
  return o;
}

function which(name) {
  const exts = process.platform === 'win32' ? ['.exe', '.cmd', ''] : [''];
  for (const dir of (process.env.PATH || '').split(path.delimiter)) {
    for (const e of exts) {
      const p = path.join(dir, name + e);
      try { if (fs.statSync(p).isFile()) return p; } catch (_) { /* next */ }
    }
  }
  return null;
}

function findKiller(o) {
  const cands = [o.killer, path.join(o.root, process.platform === 'win32' ? 'killer.exe' : 'killer'), which('killer')];
  for (const c of cands) if (c && fs.existsSync(c)) return c;
  return null;
}

function findBrowser(o) {
  const env = process.env;
  const cands = [o.browser, env.CHROME_PATH, env.EDGE_PATH];
  if (process.platform === 'win32') {
    for (const base of [env['ProgramFiles(x86)'], env.ProgramFiles, env.LOCALAPPDATA]) {
      if (!base) continue;
      cands.push(path.join(base, 'Microsoft', 'Edge', 'Application', 'msedge.exe'));
      cands.push(path.join(base, 'Google', 'Chrome', 'Application', 'chrome.exe'));
      cands.push(path.join(base, 'Chromium', 'Application', 'chrome.exe'));
    }
  } else if (process.platform === 'darwin') {
    cands.push('/Applications/Google Chrome.app/Contents/MacOS/Google Chrome',
      '/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge',
      '/Applications/Chromium.app/Contents/MacOS/Chromium');
  } else {
    for (const n of ['google-chrome', 'google-chrome-stable', 'chromium', 'chromium-browser', 'microsoft-edge', 'microsoft-edge-stable']) cands.push(which(n));
  }
  for (const c of cands) if (c && fs.existsSync(c)) return c;
  return null;
}

// ---- small helpers --------------------------------------------------------------------------
const sleep = ms => new Promise(r => setTimeout(r, ms));

function httpGetJson(url) {
  return new Promise((resolve, reject) => {
    http.get(url, res => {
      let d = '';
      res.on('data', c => { d += c; });
      res.on('end', () => { try { resolve(JSON.parse(d)); } catch (e) { reject(e); } });
    }).on('error', reject);
  });
}

function rmrf(p) {
  for (let i = 0; i < 10; i++) {
    try { fs.rmSync(p, { recursive: true, force: true }); return true; } catch (_) { spawnSync(process.execPath, ['-e', 'setTimeout(()=>{},300)']); }
  }
  return false;
}

// ---- CDP client -----------------------------------------------------------------------------
class Cdp {
  constructor(url) {
    this.url = url;
    this.id = 0;
    this.pending = new Map();
    this.handlers = [];
  }
  open() {
    return new Promise((resolve, reject) => {
      const ws = new WebSocket(this.url);
      this.ws = ws;
      ws.onopen = () => resolve();
      ws.onerror = e => reject(new Error('DevTools websocket error: ' + (e.message || e.type)));
      ws.onmessage = ev => {
        const m = JSON.parse(typeof ev.data === 'string' ? ev.data : Buffer.from(ev.data).toString());
        if (m.id && this.pending.has(m.id)) {
          const p = this.pending.get(m.id);
          this.pending.delete(m.id);
          if (m.error) p.reject(new Error(p.method + ': ' + m.error.message)); else p.resolve(m.result);
        } else if (m.method) {
          for (const h of this.handlers) { try { h(m.method, m.params); } catch (_) { /* ignore */ } }
        }
      };
    });
  }
  send(method, params) {
    const id = ++this.id;
    this.ws.send(JSON.stringify({ id, method, params: params || {} }));
    return new Promise((resolve, reject) => {
      this.pending.set(id, { resolve, reject, method });
      setTimeout(() => { if (this.pending.has(id)) { this.pending.delete(id); reject(new Error(method + ': no answer in 60 s')); } }, 60000);
    });
  }
  on(h) { this.handlers.push(h); }
  close() { try { this.ws.close(); } catch (_) { /* ignore */ } }
}

// ---- the run --------------------------------------------------------------------------------
async function main() {
  let o;
  try { o = parseArgs(process.argv.slice(2)); } catch (e) { console.error('run.js: ' + e.message); return 2; }
  if (typeof WebSocket === 'undefined') { console.error('run.js needs Node 22 or newer (global WebSocket); this is ' + process.version); return 2; }
  const killer = findKiller(o);
  if (!killer) { console.error('run.js: no Killer runtime; pass --killer <path> or set KILLER'); return 2; }
  const browserExe = findBrowser(o);
  if (!browserExe) { console.error('run.js: no Edge/Chrome/Chromium found; pass --browser <path>'); return 2; }
  if (!fs.existsSync(path.join(o.root, 'dbdoc.killer'))) { console.error('run.js: no dbdoc.killer in ' + o.root); return 2; }

  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'dbdoc-e2e-'));
  const procs = [];
  const results = [];
  const pageErrors = [];
  const consoleErrors = [];
  let cdp = null;
  const log = s => console.log(s);
  log(`dbdoc UI e2e  root ${o.root}\n  killer  ${killer}\n  browser ${browserExe}\n  temp    ${tmp}`);

  let devPortForClose = null;
  const exited = p => p.exitCode !== null || p.signalCode !== null;
  const cleanup = async () => {
    if (cdp) cdp.close();
    // A graceful Browser.close lets Edge/Chrome release its profile; a hard kill can leave
    // helper processes holding files in the temp profile for a while.
    const br = procs.find(p => p.isBrowser);
    if (br && devPortForClose && !exited(br)) {
      try {
        const v = await httpGetJson(`http://127.0.0.1:${devPortForClose}/json/version`);
        const bc = new Cdp(v.webSocketDebuggerUrl);
        await bc.open();
        bc.send('Browser.close').catch(() => {});
        for (let i = 0; i < 50 && !exited(br); i++) await sleep(100);
        bc.close();
      } catch (_) { /* fall back to killing */ }
    }
    for (const p of procs.reverse()) {
      if (exited(p)) continue;
      try {
        if (process.platform === 'win32') spawnSync('taskkill', ['/PID', String(p.pid), '/T', '/F'], { stdio: 'ignore' });
        else p.kill('SIGKILL');
      } catch (_) { /* gone */ }
    }
    if (o.keep) { log('kept ' + tmp); return; }
    for (let i = 0; i < 20 && fs.existsSync(tmp); i++) { if (!rmrf(tmp)) await sleep(500); }
    if (fs.existsSync(tmp)) log('note: could not remove ' + tmp + ' (files still locked)');
  };

  try {
    // 1. database + config
    const db = path.join(tmp, 'shop.db').replace(/\\/g, '/');
    const mk = path.join(tmp, 'mkdb.killer');
    fs.writeFileSync(mk, [
      'c = conn_open("sqlite:" + args()[0])',
      'conn_exec(c, "create table customers (id integer primary key, name text not null, email text, city text)")',
      'conn_exec(c, "create table orders (id integer primary key, customer_id integer not null references customers(id), total real, status text, created_at text)")',
      'conn_exec(c, "create index orders_customer on orders(customer_id)")',
      'conn_exec(c, "insert into customers values (1, \'Ada Example\', \'ada@example.com\', \'Springfield\'), (2, \'Bob Sample\', \'bob@example.com\', \'Shelbyville\'), (3, \'Cy Demo\', \'cy@example.com\', \'Springfield\')")',
      'conn_exec(c, "insert into orders values (1, 1, 10.5, \'open\', \'2024-01-02\'), (2, 1, 20, \'paid\', \'2024-01-03\'), (3, 2, 7.25, \'open\', \'2024-01-05\'), (4, 3, 99, \'paid\', \'2024-02-01\'), (5, 3, 12, \'open\', \'2024-02-03\')")',
      'conn_close(c)',
      'println("ok")', ''].join('\n'));
    const r = spawnSync(killer, ['run', mk, db], { encoding: 'utf8', timeout: 120000 });
    if (r.status !== 0 || !/ok/.test(r.stdout)) throw new Error('could not create the test database: ' + (r.stderr || r.stdout));
    const cfg = path.join(tmp, 'dbdoc.json');
    fs.writeFileSync(cfg, JSON.stringify({ targets: { shop: { type: 'sqlite', path: db, label: 'Shop (e2e)' } } }, null, 2));
    const home = path.join(tmp, 'home');
    fs.mkdirSync(home);

    // 2. dbdoc ui
    const env = Object.assign({}, process.env, { DBDOC_CONFIG: cfg, DBDOC_HOME: home, DBDOC_ROOT: o.root });
    const t0 = Date.now();
    const ui = spawn(killer, ['run', path.join(o.root, 'dbdoc.killer'), 'ui', '--port', String(o.port), '--no-open'], { env, cwd: tmp, stdio: ['ignore', 'pipe', 'pipe'] });
    procs.push(ui);
    let uiOut = '';
    const url = await new Promise((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error('dbdoc ui did not print its URL in 120 s:\n' + uiOut)), 120000);
      const onData = d => {
        uiOut += d.toString();
        const m = uiOut.match(/open:\s*(http:\/\/127\.0\.0\.1:\d+\/\?t=[^\s]+)/);
        if (m) { clearTimeout(timer); resolve(m[1]); }
      };
      ui.stdout.on('data', onData);
      ui.stderr.on('data', onData);
      ui.on('exit', code => { clearTimeout(timer); reject(new Error('dbdoc ui exited with ' + code + ':\n' + uiOut)); });
    });
    const token = new URL(url).searchParams.get('t');
    log(`  ui      ${url.replace(/t=.*/, 't=...')} (up in ${((Date.now() - t0) / 1000).toFixed(1)} s)`);

    // 3. browser
    const profile = path.join(tmp, 'profile');
    const bargs = ['--remote-debugging-port=0', '--user-data-dir=' + profile, '--no-first-run', '--no-default-browser-check',
      '--disable-extensions', '--disable-sync', '--disable-features=Translate,msEdgeSidebarV2', '--window-size=1400,900', 'about:blank'];
    if (!o.headed) bargs.unshift('--headless=new', '--disable-gpu');
    const br = spawn(browserExe, bargs, { stdio: 'ignore' });
    br.isBrowser = true;
    procs.push(br);
    const portFile = path.join(profile, 'DevToolsActivePort');
    let devPort = null;
    for (let i = 0; i < 200 && !devPort; i++) {
      await sleep(100);
      try { devPort = fs.readFileSync(portFile, 'utf8').split(/\r?\n/)[0].trim() || null; } catch (_) { /* not yet */ }
    }
    if (!devPort) throw new Error('the browser did not open its DevTools port');
    devPortForClose = devPort;
    let pageTarget = null;
    for (let i = 0; i < 50 && !pageTarget; i++) {
      const list = await httpGetJson(`http://127.0.0.1:${devPort}/json/list`).catch(() => []);
      pageTarget = list.find(t => t.type === 'page');
      if (!pageTarget) await sleep(100);
    }
    if (!pageTarget) throw new Error('no page target in the browser');
    cdp = new Cdp(pageTarget.webSocketDebuggerUrl);
    await cdp.open();
    let nextPrompt = '';
    const dialogs = [];
    cdp.on((method, p) => {
      if (method === 'Runtime.exceptionThrown') {
        const d = p.exceptionDetails;
        pageErrors.push(((d.exception && d.exception.description) || d.text || 'error').split('\n')[0] + (d.url ? ` (${d.url.replace(/\?t=.*/, '')}:${d.lineNumber})` : ''));
      } else if (method === 'Runtime.consoleAPICalled' && p.type === 'error') {
        consoleErrors.push(p.args.map(a => a.value !== undefined ? String(a.value) : (a.description || '')).join(' '));
      } else if (method === 'Page.javascriptDialogOpening') {
        dialogs.push(p.type + ': ' + p.message);
        cdp.send('Page.handleJavaScriptDialog', { accept: true, promptText: p.type === 'prompt' ? nextPrompt : undefined }).catch(() => {});
      }
    });
    await cdp.send('Runtime.enable');
    await cdp.send('Page.enable');

    const ev = async (expr) => {
      const res = await cdp.send('Runtime.evaluate', { expression: expr, awaitPromise: true, returnByValue: true, userGesture: true });
      if (res.exceptionDetails) throw new Error('page script failed: ' + ((res.exceptionDetails.exception && res.exceptionDetails.exception.description) || res.exceptionDetails.text).split('\n')[0]);
      return res.result.value;
    };
    const waitFor = async (expr, what, ms) => {
      const end = Date.now() + (ms || o.timeout);
      let last = null;
      while (Date.now() < end) {
        try { last = await ev(expr); if (last) return last; } catch (e) { last = e.message; }
        await sleep(150);
      }
      throw new Error('timed out waiting for ' + what + (typeof last === 'string' ? ' (' + last + ')' : ''));
    };
    const click = sel => ev(`(() => { const e = document.querySelector(${JSON.stringify(sel)}); if (!e) throw new Error('no element ${sel.replace(/'/g, '')}'); e.click(); return true; })()`);
    const key = async (k, code, vk, modifiers) => {
      await cdp.send('Input.dispatchKeyEvent', { type: 'keyDown', key: k, code, windowsVirtualKeyCode: vk, modifiers: modifiers || 0 });
      await cdp.send('Input.dispatchKeyEvent', { type: 'keyUp', key: k, code, windowsVirtualKeyCode: vk, modifiers: modifiers || 0 });
    };
    const setSql = text => ev(`(() => { const t = document.getElementById('sql'); t.value = ${JSON.stringify(text)}; t.dispatchEvent(new Event('input', { bubbles: true })); return true; })()`);
    const api = (method, p, body) => ev(`fetch(${JSON.stringify(p)}, { method: ${JSON.stringify(method)}, headers: { 'X-Dbdoc-Token': ${JSON.stringify(token)}, 'Content-Type': 'application/json' }, body: ${body ? JSON.stringify(JSON.stringify(body)) : 'undefined'} }).then(async r => ({ status: r.status, body: await r.json().catch(() => null) }))`);
    const closeDrawer = () => ev(`(() => { const d = document.getElementById('drawer'); if (d) d.classList.remove('open'); const m = document.getElementById('toolsMenu'); if (m) m.classList.remove('open'); const p = document.getElementById('wowPal'); if (p) p.remove(); return true; })()`);
    const showView = id => ev(`(() => { const b = document.getElementById('tab_' + ${JSON.stringify(id)}); if (!b) return false; b.click(); return true; })()`);

    const check = async (name, f) => {
      if (o.only && !o.only.includes(name)) return;
      const errs0 = pageErrors.length;
      const s = Date.now();
      let ok = true;
      let detail = '';
      try {
        detail = (await f()) || '';
        if (pageErrors.length > errs0) { ok = false; detail = 'page error: ' + pageErrors.slice(errs0).join(' | '); }
      } catch (e) {
        ok = false;
        detail = e.message + (pageErrors.length > errs0 ? ' | page error: ' + pageErrors.slice(errs0).join(' | ') : '');
      }
      results.push({ name, ok, detail, ms: Date.now() - s });
      log(`  ${ok ? 'ok  ' : 'FAIL'}  ${name}${detail ? '  - ' + detail : ''}  (${Date.now() - s} ms)`);
      await closeDrawer().catch(() => {});
    };

    // ---- checks ---------------------------------------------------------------------------
    await check('page loads', async () => {
      await cdp.send('Page.navigate', { url });
      await waitFor(`document.querySelectorAll('#hdrViews button').length > 0 && document.querySelectorAll('#targets .target').length > 0`, 'header views and the target list');
      await sleep(500);
      return `${await ev(`document.querySelectorAll('#hdrViews button').length`)} views, ${await ev(`document.getElementById('toolsList').children.length`)} tools`;
    });

    await check('every header view opens', async () => {
      const ids = await ev(`[...document.querySelectorAll('#hdrViews button')].map(b => b.id.replace(/^tab_/, ''))`);
      const bad = [];
      for (const id of ids) {
        await showView(id);
        const ok = await waitFor(`(() => { const v = document.getElementById('view_' + ${JSON.stringify(id)}); return v && v.classList.contains('on') && v.childElementCount > 0 && v.getBoundingClientRect().height > 0; })()`, 'view ' + id, 8000).catch(() => false);
        if (!ok) bad.push(id);
      }
      if (bad.length) throw new Error('did not open: ' + bad.join(', '));
      return ids.join(', ');
    });

    await check('query returns rows', async () => {
      await showView('query');
      await ev(`(() => { const t = [...document.querySelectorAll('#targets .target')].find(x => x.querySelector('.name').textContent === 'shop'); t.click(); return true; })()`);
      await waitFor(`document.getElementById('work') && document.getElementById('work').style.display !== 'none' && !!document.getElementById('sql')`, 'the editor');
      await setSql('select c.name, o.total, o.status from orders o join customers c on c.id = o.customer_id order by o.id');
      await click('#btnRun');
      await waitFor(`document.querySelectorAll('#results tbody tr').length >= 5`, '5 result rows');
      const txt = await ev(`document.getElementById('results').innerText`);
      if (!/Ada Example/.test(txt)) throw new Error('rows do not show the data');
      return `${await ev(`document.querySelectorAll('#results tbody tr').length`)} rows`;
    });

    await check('explain draws a plan graph', async () => {
      await click('#btnExplain');
      await waitFor(`document.querySelector('.wow-plan-svg rect, .wow-plan-svg g') || document.querySelector('.wow-plan-none')`, 'a plan');
      if (await ev(`!document.querySelector('.wow-plan-svg')`)) throw new Error('only the text plan was shown (no graph)');
      return `${await ev(`document.querySelectorAll('.wow-plan-svg rect').length`)} blocks`;
    });

    await check('chart opens', async () => {
      await click('#btnRun');
      await waitFor(`document.querySelectorAll('#results tbody tr').length >= 5 && document.getElementById('wowChartBtn')`, 'the chart button');
      if (await ev(`!document.getElementById('wowChartSvg')`)) await click('#wowChartBtn');
      await waitFor(`document.getElementById('wowChartSvg') && document.getElementById('wowChartSvg').childElementCount > 0`, 'the chart');
      return `${await ev(`document.getElementById('wowChartSvg').querySelectorAll('*').length`)} svg nodes`;
    });

    await check('palette Ctrl+K changes the theme', async () => {
      const before = await ev(`document.documentElement.getAttribute('data-theme')`);
      const want = before === 'midnight' ? 'light' : 'midnight';
      await ev(`document.activeElement && document.activeElement.blur && document.activeElement.blur(), true`);
      await key('k', 'KeyK', 75, 2);
      await waitFor(`document.getElementById('wowPalIn')`, 'the palette');
      await ev(`(() => { const i = document.getElementById('wowPalIn'); i.value = 'Theme: ${want}'; i.dispatchEvent(new Event('input', { bubbles: true })); return true; })()`);
      await sleep(200);
      await ev(`document.getElementById('wowPalIn').focus(), true`);
      await key('Enter', 'Enter', 13, 0);
      await waitFor(`document.documentElement.getAttribute('data-theme') === '${want}'`, 'theme ' + want);
      return `${before || 'system'} -> ${want}`;
    });

    await check('ER diagram draws the FK edge', async () => {
      if (!(await showView('er'))) return 'no ER view in this build (skipped)';
      await waitFor(`document.getElementById('wowErTarget')`, 'the ER target picker');
      await ev(`(() => { const s = document.getElementById('wowErTarget'); if (s.value !== 'shop') { s.value = 'shop'; s.dispatchEvent(new Event('change', { bubbles: true })); } return true; })()`);
      const edge = await waitFor(`(() => { const e = [...document.querySelectorAll('#wowErEdges .wow-er-edge')].find(g => /orders/.test(g.getAttribute('data-from') + ' ' + g.getAttribute('data-to')) && /customers/.test(g.getAttribute('data-from') + ' ' + g.getAttribute('data-to'))); return e ? e.getAttribute('data-from') + ' -> ' + e.getAttribute('data-to') : null; })()`, 'the orders -> customers edge');
      return edge;
    });

    await check('every Tools entry runs', async () => {
      await showView('query');
      const labels = await ev(`[...document.querySelectorAll('#toolsList button')].map(b => b.textContent)`);
      const drawers = [];
      const other = [];
      for (let i = 0; i < labels.length; i++) {
        await closeDrawer();
        await ev(`(() => { const d = document.getElementById('dTitle'); if (d) d.textContent = ''; return true; })()`);
        const view0 = await ev(`(document.querySelector('#hdrViews button.on') || {}).id || ''`);
        nextPrompt = '';
        await click('#btnTools');
        await ev(`(() => { document.querySelectorAll('#toolsList button')[${i}].click(); return true; })()`);
        const opened = await waitFor(`document.getElementById('drawer').classList.contains('open') && document.getElementById('dTitle').textContent`, 'drawer', 2500).catch(() => null);
        if (opened) drawers.push(labels[i]);
        else {
          const view1 = await ev(`(document.querySelector('#hdrViews button.on') || {}).id || ''`);
          other.push(labels[i] + (view1 !== view0 ? ' (switched view)' : ' (no drawer)'));
        }
        await showView('query');
      }
      if (!drawers.some(l => /saved/i.test(l))) throw new Error('the Saved queries tool did not open its drawer');
      return `${drawers.length}/${labels.length} opened a drawer` + (other.length ? '; other: ' + other.join(', ') : '');
    });

    await check('saved query round trip (team file, UI, palette)', async () => {
      const name = 'e2e open orders by status';
      const sql = 'select id, total from orders where status = {{status}} order by id';
      const post = await api('POST', '/api/queries', { scope: 'team', query: { name, folder: 'e2e/sales', tags: 'e2e, orders', description: 'made by the e2e test', target_type: 'sqlite', sql } });
      if (post.status !== 200) throw new Error('POST /api/queries answered ' + post.status + ' ' + JSON.stringify(post.body));
      const id = post.body.saved.id;
      if (!fs.existsSync(path.join(tmp, 'dbdoc.queries.kore'))) throw new Error('no dbdoc.queries.kore next to the config');
      // UI: Team tab lists it, Open asks for {{status}}, fills it in and runs
      await click('#btnTools');
      await ev(`(() => { [...document.querySelectorAll('#toolsList button')].find(b => /saved/i.test(b.textContent)).click(); return true; })()`);
      await waitFor(`document.querySelector('#pfSaved .pf-q[data-name="${name}"]')`, 'the team query in the drawer');
      await ev(`(() => { const i = document.getElementById('pfFilter'); i.value = '#e2e'; i.dispatchEvent(new Event('input', { bubbles: true })); return true; })()`);
      const shown = await ev(`document.querySelectorAll('#pfSaved .pf-q').length`);
      if (shown !== 1) throw new Error('search #e2e shows ' + shown + ' rows');
      nextPrompt = 'open';
      await ev(`(() => { [...document.querySelectorAll('#pfSaved .pf-q[data-name="${name}"] button')].find(b => b.textContent === 'Open').click(); return true; })()`);
      await waitFor(`document.getElementById('sql').value.includes("status = 'open'")`, 'the filled-in query in the editor');
      await click('#btnRun');
      await waitFor(`document.querySelectorAll('#results tbody tr').length === 3`, '3 open orders');
      // palette entry
      await closeDrawer();
      await ev(`document.activeElement && document.activeElement.blur && document.activeElement.blur(), true`);
      await key('k', 'KeyK', 75, 2);
      await waitFor(`document.getElementById('wowPalIn')`, 'the palette');
      await ev(`(() => { const i = document.getElementById('wowPalIn'); i.value = 'Team query: e2e'; i.dispatchEvent(new Event('input', { bubbles: true })); return true; })()`);
      await waitFor(`document.getElementById('wowPalList').innerText.includes('Team query: ${name}')`, 'the palette entry');
      await closeDrawer();
      // copy to Mine, then delete from Team through the UI
      await click('#btnTools');
      await ev(`(() => { [...document.querySelectorAll('#toolsList button')].find(b => /saved/i.test(b.textContent)).click(); return true; })()`);
      await waitFor(`document.querySelector('#pfSaved .pf-q[data-name="${name}"]')`, 'the team query');
      await ev(`(() => { [...document.querySelectorAll('#pfSaved .pf-q[data-name="${name}"] button')].find(b => b.textContent === 'Copy to Mine').click(); return true; })()`);
      await waitFor(`(JSON.parse(localStorage.getItem('dbdoc.snippets') || '[]')).some(x => x.name === ${JSON.stringify(name)})`, 'the copy in Mine');
      await ev(`(() => { [...document.querySelectorAll('#pfSaved .pf-q[data-name="${name}"] button')].find(b => b.textContent === 'Delete').click(); return true; })()`);
      await waitFor(`!document.querySelector('#pfSaved .pf-q[data-src="team"][data-name="${name}"]')`, 'the team row to go away');
      const after = await api('GET', '/api/queries', null);
      if (after.body.team.some(q => q.id === id)) throw new Error('the team query is still in the file');
      if (!fs.existsSync(path.join(tmp, 'dbdoc.queries.kore.bak'))) throw new Error('no .bak copy was written');
      await ev(`(() => { document.getElementById('pfTab_mine').click(); return true; })()`);
      await waitFor(`document.querySelector('#pfSaved .pf-q[data-src="browser"][data-name="${name}"]')`, 'the query under Mine');
      return `saved, listed, searched, opened with {{status}}=open -> 3 rows, palette, copied to Mine, deleted (dialogs: ${dialogs.length})`;
    });

    await check('no page errors overall', async () => {
      if (pageErrors.length) throw new Error(pageErrors.join(' | '));
      return consoleErrors.length ? `${consoleErrors.length} console error(s): ` + consoleErrors.slice(0, 3).join(' | ') : '';
    });
  } catch (e) {
    results.push({ name: 'setup', ok: false, detail: e.message });
    log('  FAIL  setup  - ' + e.message);
  } finally {
    await cleanup();
  }
  const failed = results.filter(r => !r.ok);
  log(`\n${results.length - failed.length} passed, ${failed.length} failed`);
  if (failed.length) for (const f of failed) log(`  - ${f.name}: ${f.detail}`);
  return failed.length ? (results.some(r => r.name === 'setup') ? 2 : 1) : 0;
}

main().then(code => process.exit(code), e => { console.error(e); process.exit(2); });
