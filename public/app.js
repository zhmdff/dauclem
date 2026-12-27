'use strict';
const $ = s => document.querySelector(s);
const el = (tag, cls, html) => { const e = document.createElement(tag); if (cls) e.className = cls; if (html != null) e.innerHTML = html; return e; };
const esc = s => s.replace(/[&<>"]/g, c => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' }[c]));
const tinvoke = (cmd, args) => { const f = (window.__TAURI__ && window.__TAURI__.core && window.__TAURI__.core.invoke) || (window.__TAURI_INTERNALS__ && window.__TAURI_INTERNALS__.invoke); if (!f) throw new Error('no tauri invoke available'); return f(cmd, args); };
const hasTauri = () => !!((window.__TAURI__ && window.__TAURI__.core) || window.__TAURI_INTERNALS__);
let _lanTok = '';
if (!hasTauri()) {
  document.body.classList.add('web-mode');
  try {
    const sp = new URLSearchParams(location.search);
    const t = sp.get('t');
    if (t) {
      _lanTok = t;
      try { localStorage.setItem('dauclem_tok', t); } catch { /* ignore */ }
      history.replaceState(null, '', location.pathname);
    }
  } catch { /* ignore */ }
}
const lanToken = () => {
  if (_lanTok) return _lanTok;
  try { return localStorage.getItem('dauclem_tok') || ''; } catch { return ''; }
};
const api = async (path, params) => {
  if (hasTauri()) {
    const parts = path.split('/');
    const endpoint = parts[0];
    if (endpoint === 'status') {
      return await tinvoke('status');
    }
    if (endpoint === 'projects') {
      return await tinvoke('projects');
    }
    if (endpoint === 'sessions') {
      const project = params && params.project ? params.project : null;
      return await tinvoke('sessions', { project });
    }
    if (endpoint === 'search') {
      return await tinvoke('search', {
        q: params?.q || '',
        cats: params?.cats || null,
        project: params?.project || null,
        sort: params?.sort || null,
        limit: params?.limit ? Number(params.limit) : null,
        offset: params?.offset ? Number(params.offset) : null,
        from: params?.from ?? null,
        to: params?.to ?? null,
        tool: params?.tool || null,
        source: params?.source || null,
      });
    }
    if (endpoint === 'session') {
      const id = parts[1] || '';
      const agent = params && params.agent ? params.agent : null;
      return await tinvoke('session_detail', { id, agent });
    }
    if (endpoint === 'session_usage') {
      return await tinvoke('session_usage', { id: params.id });
    }
    if (endpoint === 'stats') {
      return await tinvoke('stats', {
        from: params?.from ?? null,
        to: params?.to ?? null,
        project: params?.project || null,
      });
    }
    throw new Error('Unknown command: ' + path);
  }
  const url = new URL('/api/' + path, location.origin);
  if (params) {
    for (const [k, v] of Object.entries(params)) {
      if (v != null && v !== '') url.searchParams.set(k, String(v));
    }
  }
  const tok = lanToken();
  const res = await fetch(url.toString(), {
    credentials: 'same-origin',
    headers: tok ? { 'X-Dauclem-Token': tok } : {},
  });
  if (!res.ok) {
    let msg = 'HTTP ' + res.status;
    try { const j = await res.json(); if (j && j.error) msg = j.error; } catch { /* ignore */ }
    throw new Error(msg);
  }
  return await res.json();
};

const ulog = msg => { try { console.log(msg); if (hasTauri()) tinvoke('log_frontend', { msg: String(msg) }).catch(() => {}); } catch { /* ignore */ } };
window.addEventListener('error', e => ulog('window error: ' + e.message + ' @ ' + e.filename + ':' + e.lineno));
window.addEventListener('unhandledrejection', e => ulog('unhandled rejection: ' + (e.reason && e.reason.stack || e.reason)));
ulog('app.js loaded, __TAURI__=' + (typeof window.__TAURI__) + ', INTERNALS=' + (typeof window.__TAURI_INTERNALS__) + ', hasTauri=' + hasTauri() + ', #proj=' + !!document.querySelector('#proj'));

const S = { projects: [], project: '', sessions: [], cats: { me: 1, agent: 1, act: 1, sub: 1 }, q: '', fq: '', items: [], agentItems: {}, fmatches: [], fi: -1, sort: 'rank', f: { dr: '', d1: '', d2: '', tool: '', src: '' }, current: null, offset: 0, version: -1 };
try { Object.assign(S.cats, JSON.parse(localStorage.getItem('cats') || '{}')); S.sort = localStorage.getItem('sort') || 'rank'; S.project = localStorage.getItem('project') || ''; } catch { /* ignore */ }

const pLabel = (cwd, dir) => cwd ? cwd.replace(/^[A-Za-z]:\\(Projects\\)?/, '').replace(/\\/g, '/') : dir;
const fmtDate = ts => ts ? new Date(ts).toLocaleString([], { year: '2-digit', month: 'short', day: 'numeric', hour: '2-digit', minute: '2-digit' }) : '';
const projName = new Map();
const num = n => (n || 0).toLocaleString();
const dur = ms => { const m = Math.round(ms / 60000); return m < 60 ? m + ' min' : Math.floor(m / 60) + ' h ' + (m % 60) + ' min'; };
// active date filter -> [fromMs, toMs) or nulls
function range() {
  const { dr, d1, d2 } = S.f; let from = null, to = null;
  if (dr === 'custom') { if (d1) from = new Date(d1 + 'T00:00').getTime(); if (d2) to = new Date(d2 + 'T00:00').getTime() + 864e5; }
  else if (dr) { const d = new Date(); d.setHours(0, 0, 0, 0); from = d.getTime() - (Number(dr) - 1) * 864e5; }
  return { from, to };
}
const filtersActive = () => range().from != null || range().to != null || !!S.f.tool || !!S.f.src || Object.values(S.cats).some(v => !v);

// ---------- markdown ----------
function inline(s) {
  s = esc(s);
  s = s.replace(/`([^`\n]+)`/g, '<code>$1</code>');
  s = s.replace(/\*\*([^*\n]+)\*\*/g, '<strong>$1</strong>');
  s = s.replace(/\[([^\]\n]+)\]\((https?:[^)\s]+)\)/g, '<a href="$2" target="_blank" rel="noopener">$1</a>');
  return s;
}
function splitRow(line) {
  let s = line.trim();
  if (s.startsWith('|')) s = s.slice(1);
  if (/(^|[^\\])(\\\\)*\|$/.test(s)) s = s.slice(0, -1);
  const cells = [];
  let cur = '', inCode = false;
  for (let i = 0; i < s.length; i++) {
    const c = s[i];
    if (c === '\\' && i + 1 < s.length && s[i + 1] === '|') { cur += '|'; i++; }
    else if (c === '`') {
      if (inCode) { inCode = false; cur += c; }
      else if (s.indexOf('`', i + 1) >= 0) { inCode = true; cur += c; }
      else cur += c;
    } else if (c === '|' && !inCode) { cells.push(cur.trim()); cur = ''; }
    else cur += c;
  }
  cells.push(cur.trim());
  return cells;
}
function parseTableSep(line) {
  if (!line || !line.includes('|')) return null;
  const cells = splitRow(line);
  if (!cells.length || !cells.every(c => /^:?-{1,}:?$/.test(c))) return null;
  return cells.map(c => c.startsWith(':') && c.endsWith(':') ? 'center' : c.endsWith(':') ? 'right' : c.startsWith(':') ? 'left' : '');
}
function isTableRow(line) {
  const t = line.trim();
  if (!t || !t.includes('|')) return false;
  if (/^(#{1,4}\s+|[-*]\s+|\d+[.)]\s+)/.test(t)) return false;
  return true;
}
function renderTable(header, aligns, rows) {
  const cell = (tag, text, align) => '<' + tag + (align ? ' style="text-align:' + align + '"' : '') + '>' + inline(text) + '</' + tag + '>';
  let h = '<div class="twrap"><table><thead><tr>';
  for (let i = 0; i < header.length; i++) h += cell('th', header[i], aligns[i]);
  h += '</tr></thead>';
  if (rows.length) {
    h += '<tbody>';
    for (const r of rows) {
      h += '<tr>';
      for (let i = 0; i < header.length; i++) h += cell('td', i < r.length ? r[i] : '', aligns[i]);
      h += '</tr>';
    }
    h += '</tbody>';
  }
  return h + '</table></div>';
}
function md(src) {
  const out = [];
  const parts = src.split(/```/);
  parts.forEach((part, i) => {
    if (i % 2) { out.push('<pre><code>' + esc(part.replace(/^[^\n]*\n/, '')) + '</code></pre>'); return; }
    let list = null;
    const flush = () => { if (list) { out.push('</' + list + '>'); list = null; } };
    let para = [];
    const fp = () => { if (para.length) { out.push('<p>' + para.join('<br>') + '</p>'); para = []; } };
    const lines = part.split('\n');
    for (let k = 0; k < lines.length; k++) {
      const line = lines[k];
      let m;
      if (!line.trim()) { fp(); flush(); }
      else {
        if (line.includes('|') && k + 1 < lines.length) {
          const aligns = parseTableSep(lines[k + 1]);
          const hdr = aligns ? splitRow(line) : null;
          if (aligns && hdr.length === aligns.length) {
            fp(); flush();
            const rows = [];
            k += 2;
            while (k < lines.length && isTableRow(lines[k])) { rows.push(splitRow(lines[k])); k++; }
            k--;
            out.push(renderTable(hdr, aligns, rows));
            continue;
          }
        }
        if ((m = line.match(/^(#{1,4})\s+(.*)/))) { fp(); flush(); out.push('<h3>' + inline(m[2]) + '</h3>'); }
        else if ((m = line.match(/^\s*[-*]\s+(.*)/))) { fp(); if (list !== 'ul') { flush(); out.push('<ul>'); list = 'ul'; } out.push('<li>' + inline(m[1]) + '</li>'); }
        else if ((m = line.match(/^\s*\d+[.)]\s+(.*)/))) { fp(); if (list !== 'ol') { flush(); out.push('<ol>'); list = 'ol'; } out.push('<li>' + inline(m[1]) + '</li>'); }
        else { flush(); para.push(inline(line)); }
      }
    }
    fp(); flush();
  });
  return out.join('');
}

// ---------- highlighting ----------
function terms(q) {
  const out = [], re = /"([^"]+)"|(\S+)/g; let m;
  while ((m = re.exec(q))) { const t = (m[1] || m[2]).trim(); if (t.length >= 2) out.push(t.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')); }
  return out;
}
// in-session query wins over the global one
const hlTerms = () => terms(S.fq || S.q);
function markDom(root) {
  const t = hlTerms(); if (!t.length) return;
  const re = new RegExp('(' + t.join('|') + ')', 'gi');
  const w = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
  const nodes = []; let n;
  while ((n = w.nextNode())) if (re.test(n.nodeValue) && !(n.parentElement && n.parentElement.closest('.who,.agentbtn'))) nodes.push(n), re.lastIndex = 0;
  for (const node of nodes) {
    const f = document.createDocumentFragment();
    node.nodeValue.split(re).forEach((p, i) => { if (i % 2) { const m = el('mark'); m.textContent = p; f.append(m); } else if (p) f.append(p); });
    node.replaceWith(f);
  }
}
function snippetHtml(s) { return esc(s).replace(/\u0001/g, '<mark>').replace(/\u0002/g, '</mark>'); }

// ---------- session view ----------
const WHO = { me: 'You', agent: 'Claude', sub: 'Subagent' };
const SRC = { claude: 'Claude Code', desktop: 'Desktop', antigravity: 'Antigravity', 'antigravity-cli': 'Antigravity CLI', 'antigravity-ide': 'Antigravity IDE' };
const isAg = s => s.source.startsWith('antigravity');
// values match the source filter in commands.rs
const SRC_FILTERS = [
  ['', 'All sources', () => true],
  ['claude', 'Claude (all)', s => !isAg(s)],
  ['code', 'Claude Code', s => s.source === 'claude'],
  ['desktop', 'Claude Desktop', s => s.source === 'desktop'],
  ['antigravity', 'Antigravity', isAg],
];
const srcBadge = s => s.source === 'claude' ? '' : '<span class="badge">' + SRC[s.source] + '</span>';
// keys match continue_in in commands.rs
const AGENTS = { claude: 'Claude Code', antigravity: 'Antigravity', gemini: 'Gemini CLI', opencode: 'OpenCode' };
function pre(text) { const p = el('pre'); p.textContent = text; return p; }
function lbl(t) { return el('div', 'lbl', t); }

// ---------- diff ----------
function diffLines(a, b) {
  const A = a === '' ? [] : a.split('\n'), B = b === '' ? [] : b.split('\n');
  let s = 0;
  while (s < A.length && s < B.length && A[s] === B[s]) s++;
  let ea = A.length, eb = B.length;
  while (ea > s && eb > s && A[ea - 1] === B[eb - 1]) { ea--; eb--; }
  const ops = [];
  for (let k = 0; k < s; k++) ops.push([' ', A[k]]);
  const n = ea - s, m = eb - s;
  if (n * m > 400000) {
    for (let k = s; k < ea; k++) ops.push(['-', A[k]]);
    for (let k = s; k < eb; k++) ops.push(['+', B[k]]);
  } else if (n || m) {
    const w = m + 1, L = new Uint32Array((n + 1) * w);
    for (let x = n - 1; x >= 0; x--) for (let y = m - 1; y >= 0; y--)
      L[x * w + y] = A[s + x] === B[s + y] ? L[(x + 1) * w + y + 1] + 1 : Math.max(L[(x + 1) * w + y], L[x * w + y + 1]);
    let x = 0, y = 0;
    while (x < n && y < m) {
      if (A[s + x] === B[s + y]) { ops.push([' ', A[s + x]]); x++; y++; }
      else if (L[(x + 1) * w + y] >= L[x * w + y + 1]) ops.push(['-', A[s + x++]]);
      else ops.push(['+', B[s + y++]]);
    }
    while (x < n) ops.push(['-', A[s + x++]]);
    while (y < m) ops.push(['+', B[s + y++]]);
  }
  for (let k = ea; k < A.length; k++) ops.push([' ', A[k]]);
  return ops;
}
function diffStats(a, b) {
  let add = 0, del = 0;
  for (const o of diffLines(a, b)) { if (o[0] === '+') add++; else if (o[0] === '-') del++; }
  return { add, del };
}
function editStats(it) {
  if (it._stats !== undefined) return it._stats;
  const i = it.input || {}; let st = null;
  try {
    if (typeof i.old_string === 'string') st = diffStats(i.old_string, i.new_string || '');
    else if (Array.isArray(i.edits)) { st = { add: 0, del: 0 }; for (const e of i.edits) { const d = diffStats(e.old_string || '', e.new_string || ''); st.add += d.add; st.del += d.del; } }
    else if (it.tool === 'Write' && typeof i.content === 'string') st = { add: i.content === '' ? 0 : i.content.split('\n').length, del: 0, isNew: true };
  } catch { st = null; }
  return (it._stats = st);
}
function diffEl(a, b) {
  const ops = diffLines(a, b), CTX = 3;
  const keep = new Array(ops.length).fill(false);
  ops.forEach((o, k) => { if (o[0] !== ' ') for (let j = Math.max(0, k - CTX); j <= Math.min(ops.length - 1, k + CTX); j++) keep[j] = true; });
  const box = el('div', 'diff');
  const row = (t, s) => { const r = el('div', 'dl ' + (t === '+' ? 'add' : t === '-' ? 'del' : 'ctx')); const g = el('span', 'sg'); g.textContent = t === ' ' ? '' : t; const x = el('span', 'tx'); x.textContent = s; r.append(g, x); return r; };
  let k = 0;
  while (k < ops.length) {
    if (keep[k]) { box.append(row(ops[k][0], ops[k][1])); k++; continue; }
    let j = k; while (j < ops.length && !keep[j]) j++;
    const sk = el('div', 'dl skip'); sk.textContent = '⋯ ' + (j - k) + ' unchanged line' + (j - k > 1 ? 's' : '');
    box.append(sk); k = j;
  }
  if (!ops.length) box.append(el('div', 'dl skip', '(empty)'));
  return box;
}

function toolBody(it) {
  const f = document.createDocumentFragment();
  const i = it.input || {};
  if (typeof i.command === 'string') { f.append(lbl('Command'), pre(i.command)); }
  else if (typeof i.old_string === 'string') {
    f.append(lbl(i.file_path || 'Edit'), diffEl(i.old_string, i.new_string || ''));
    if (i.replace_all) f.append(el('div', 'lbl', 'replace all occurrences'));
  } else if (Array.isArray(i.edits) && i.file_path) {
    f.append(lbl(i.file_path));
    i.edits.forEach((e, n) => { f.append(lbl('Edit ' + (n + 1) + ' of ' + i.edits.length), diffEl(e.old_string || '', e.new_string || '')); });
  } else if (typeof i.content === 'string' && i.file_path) { f.append(lbl(i.file_path + ' (new content)'), diffEl('', i.content)); }
  else if (typeof i.prompt === 'string') {
    const rest = Object.assign({}, i); delete rest.prompt;
    f.append(lbl('Prompt'), pre(i.prompt));
    if (Object.keys(rest).length) f.append(lbl('Input'), pre(JSON.stringify(rest, null, 2)));
  } else f.append(lbl('Input'), pre(JSON.stringify(i, null, 2)));
  if (it.result != null) {
    f.append(lbl(it.isError ? 'Error' : 'Result'), pre(it.result || '(empty)'));
    if (it.resultTruncated) f.append(el('div', 'lbl', '… truncated'));
  }
  return f;
}
function toolSummaryText(it) {
  const i = it.input || {};
  const v = i.command || i.file_path || i.path || i.pattern || i.description || i.url || i.query || i.skill || (typeof i.prompt === 'string' ? i.prompt : '') || '';
  return String(v).split('\n')[0].slice(0, 200);
}

function renderItem(it, sessionId, agent) {
  const d = el('div', 'it cat-' + it.cat);
  d.dataset.seq = it.seq; d.dataset.agent = agent || '';
  if (it.resultSeq != null) d.dataset.seq2 = it.resultSeq;
  const when = it.ts ? new Date(it.ts).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' }) : '';
  if (it.kind === 'tool' || (it.kind === 'result')) {
    const det = el('details', 'tool' + (it.isError ? ' err' : ''));
    const sm = el('summary');
    const name = el('span', 'name'); name.textContent = it.tool || 'result';
    const sum = el('span', 'sum'); sum.textContent = it.kind === 'tool' ? toolSummaryText(it) : (it.text || '').slice(0, 160);
    sm.append(name, sum);
    const st = it.kind === 'tool' ? editStats(it) : null;
    if (st) {
      const b = el('span', 'dstat');
      if (st.add) b.append(el('span', 'a', '+' + st.add));
      if (st.del) b.append(el('span', 'd', '−' + st.del));
      if (!st.add && !st.del) b.append(el('span', 'n', 'no change'));
      if (st.isNew) b.append(el('span', 'n', 'write'));
      sm.append(b);
    }
    det.append(sm);
    let built = false;
    const build = () => {
      if (built) return; built = true;
      const b = el('div', 'tb');
      if (it.kind === 'tool') b.append(toolBody(it)); else b.append(pre(it.text));
      det.append(b); markDom(b);
    };
    det.addEventListener('toggle', () => det.open && build());
    d._open = () => { det.open = true; build(); };
    markDom(sm);
    d.append(det);
    if (it.agentId) {
      const btn = el('button', 'agentbtn cat-sub', '▸ Subagent log');
      let box = null;
      const toggle = async () => {
        if (box) { box.hidden = !box.hidden; btn.textContent = (box.hidden ? '▸' : '▾') + ' Subagent log'; return; }
        btn.textContent = '… loading';
        box = el('div', 'agentbox');
        d.append(box);
        const r = await api('session/' + sessionId, { agent: it.agentId });
        S.agentItems[it.agentId] = r.items;
        for (const x of r.items) box.append(renderItem(x, sessionId, it.agentId));
        btn.textContent = '▾ Subagent log';
        if (S.fq) findRun(true);
      };
      btn.onclick = toggle;
      d._agent = toggle; d.dataset.agentId = it.agentId;
      d.append(btn);
    }
    return d;
  }
  const who = el('div', 'who', '<span>' + (WHO[it.cat] || '') + (it.kind === 'thinking' ? ' · thinking' : '') + '</span><time>' + when + '</time>');
  const body = el('div', 'body');
  if (it.kind === 'thinking') {
    const det = el('details', 'tool think'); det.append(el('summary', null, 'thinking…'));
    const b = el('div', 'tb'); b.textContent = it.text; det.append(b);
    d.append(det); return d;
  }
  if (it.cat === 'me') body.textContent = it.text; else body.innerHTML = md(it.text);
  if (it.cat === 'me') body.style.whiteSpace = 'pre-wrap';
  markDom(body);
  d.append(who, body);
  return d;
}

async function openSession(id, target) {
  const main = $('#main');
  $('#stbtn').classList.remove('on');
  if (!target || S.current !== id) {
    main.innerHTML = '<div class="empty">Loading…</div>';
    const r = await api('session/' + id);
    if (r.error) { main.innerHTML = '<div class="empty">' + esc(r.error) + '</div>'; return; }
    S.current = id;
    document.querySelectorAll('.row.active').forEach(e => e.classList.remove('active'));
    const act = document.querySelector('.row[data-id="' + id + '"]'); if (act) act.classList.add('active');
    main.innerHTML = '';
    const s = r.session;
    WHO.agent = isAg(s) ? 'Antigravity' : 'Claude';
    S.items = r.items; S.agentItems = {}; S.fq = ''; S.fmatches = []; S.fi = -1;
    const head = el('div', 'sesshead');
    head.innerHTML = '<div class="hrow1"><div class="htext"><h1></h1><div class="m"></div></div>' +
      '<button id="fopen" class="ib" title="Find in chat (Ctrl+F)"><svg viewBox="0 0 24 24"><circle cx="11" cy="11" r="7"/><path d="m20 20-4-4"/></svg></button>' +
      '<button id="info" class="ib" title="Session info &amp; token usage"><svg viewBox="0 0 24 24"><circle cx="12" cy="12" r="9"/><path d="M12 11v6M12 7.5v.01"/></svg></button>' +
      '<button id="otoggle" class="ib outline-only-narrow" title="Your messages"><svg viewBox="0 0 24 24"><path d="M4 6h16M4 12h10M4 18h14"/></svg></button>' +
      '<div class="split"><button id="resume" class="resume"></button><button id="cbtn" class="resume" title="Continue in another agent" aria-label="Continue in another agent" aria-haspopup="true" aria-expanded="false">▾</button>' +
      '<div id="cpop" class="pop cpop" hidden></div></div></div>' +
      '<div class="hrow2" hidden><div class="find"><input id="fq" type="search" placeholder="Find in chat…" autocomplete="off" spellcheck="false">' +
      '<span id="fcount"></span><button id="fprev" title="Previous (Shift+Enter)">↑</button><button id="fnext" title="Next (Enter)">↓</button></div></div>' +
      '<div id="ipop" class="pop ipop" hidden></div>';
    wireFind(head);
    wireResume(head, s);
    head.querySelector('h1').textContent = s.title;
    head.querySelector('.m').textContent = (s.source === 'claude' ? '' : SRC[s.source] + ' · ') + pLabel(s.cwd, s.project) + ' · ' + fmtDate(s.last_ts);
    head.querySelector('#fopen').onclick = () => toggleFind();
    head.querySelector('#otoggle').onclick = () => $('#outline').classList.toggle('open');
    wireInfo(head, s);
    const th = el('div', 'thread');
    const linked = new Set();
    for (const it of r.items) if (it.agentId) linked.add(it.agentId);
    // newest first: render only the last chunk, older ones load on scroll-up
    S.older = el('div', 'older');
    S.older.onclick = () => loadOlder();
    S.start = Math.max(0, r.items.length - CHUNK);
    th.append(S.older, renderRange(S.start, r.items.length));
    updateOlder();
    const orphans = r.agents.filter(a => !linked.has(a));
    if (orphans.length) {
      const o = el('div', 'orphans cat-sub');
      o.append(el('div', 'who', 'Other subagents'));
      for (const a of orphans) {
        const d = el('div', 'it'); const btn = el('button', 'agentbtn', '▸ ' + a); let box = null; d.dataset.agentId = a;
        const t = async () => { if (box) { box.hidden = !box.hidden; return; } box = el('div', 'agentbox'); d.append(box); const x = await api('session/' + id, { agent: a }); S.agentItems[a] = x.items; for (const y of x.items) box.append(renderItem(y, id, a)); if (S.fq) findRun(true); };
        btn.onclick = t; d._agent = t; d.append(btn); o.append(d);
      }
      th.append(o);
    }
    main.append(head, th);
    applyCats();
    buildOutline();
  }
  if (target && target.seq != null) await jumpTo(target);
  else { main.scrollTop = main.scrollHeight; requestAnimationFrame(() => { main.scrollTop = main.scrollHeight; updateOutlineActive(); }); }
  updateOutlineActive();
}

// ---------- right panel: your messages ----------
function buildOutline() {
  const box = $('#outline'); box.innerHTML = '';
  const me = S.items.filter(i => i.cat === 'me');
  box.hidden = !me.length;
  if (!me.length) return;
  box.append(el('div', 'ohead', 'Your messages · ' + me.length));
  const list = el('div', 'olist');
  me.forEach((it, n) => {
    const r = el('div', 'orow');
    r.dataset.seq = it.seq;
    const num = el('span', 'on'); num.textContent = n + 1;
    const txt = el('span', 'ot'); txt.textContent = it.text.replace(/\s+/g, ' ').slice(0, 160);
    const tm = el('span', 'otime'); tm.textContent = it.ts ? new Date(it.ts).toLocaleString([], { month: 'short', day: 'numeric', hour: '2-digit', minute: '2-digit' }) : '';
    const col = el('div', 'oc'); col.append(txt, tm);
    r.append(num, col);
    r.onclick = () => { closeDrawers(); jumpTo({ seq: it.seq, agent: '' }); };
    list.append(r);
  });
  box.append(list);
}
let outlineRaf = 0, outlineCur = null;
function updateOutlineActive() {
  const main = $('#main');
  const line = main.getBoundingClientRect().top + 90;
  let cur = null;
  for (const d of document.querySelectorAll('.thread > .it.cat-me')) {
    if (d.getBoundingClientRect().top <= line) cur = d; else break;
  }
  if (!cur) cur = document.querySelector('.thread > .it.cat-me');
  const seq = cur ? cur.dataset.seq : null;
  if (seq === outlineCur) return;
  outlineCur = seq;
  document.querySelectorAll('.orow.active').forEach(e => e.classList.remove('active'));
  const row = seq != null && document.querySelector('.orow[data-seq="' + seq + '"]');
  if (row) { row.classList.add('active'); row.scrollIntoView({ block: 'nearest' }); }
}
$('#main').addEventListener('scroll', () => {
  if (outlineRaf) return;
  outlineRaf = requestAnimationFrame(() => { outlineRaf = 0; updateOutlineActive(); });
}, { passive: true });

// ---------- chunked, bottom-up rendering ----------
const CHUNK = 40;
function renderRange(from, to) {
  const f = document.createDocumentFragment();
  for (let i = from; i < to; i++) f.append(renderItem(S.items[i], S.current, ''));
  return f;
}
function updateOlder() {
  S.older.hidden = S.start <= 0;
  S.older.textContent = '↑ ' + S.start + ' earlier messages · scroll up to load';
}
function loadOlder(n = CHUNK) {
  if (S.start <= 0) return false;
  const main = $('#main');
  const from = Math.max(0, S.start - n);
  const h0 = main.scrollHeight, t0 = main.scrollTop;
  S.older.after(renderRange(from, S.start));
  S.start = from;
  updateOlder();
  main.scrollTop = t0 + (main.scrollHeight - h0); // keep viewport anchored
  return true;
}
function ensureRendered(idx) { if (idx >= 0 && S.start > idx) loadOlder(S.start - idx); }
(() => {
  const main = $('#main'); let busy = false;
  main.addEventListener('scroll', () => {
    if (busy || S.start <= 0 || main.scrollTop > 700) return;
    busy = true;
    let guard = 0;
    do { loadOlder(); } while (main.scrollTop < 700 && S.start > 0 && ++guard < 6);
    busy = false;
  }, { passive: true });
})();

// ---------- in-session find ----------
function rehighlight() {
  const th = document.querySelector('.thread'); if (!th) return;
  th.querySelectorAll('mark').forEach(m => m.replaceWith(document.createTextNode(m.textContent)));
  th.normalize();
  markDom(th);
}
function itemMatcher() {
  const t = terms(S.fq); if (!t.length) return null;
  const re = new RegExp(t.join('|'), 'i');
  return it => {
    if (!S.cats[it.cat]) return false;
    let s = it.text || '';
    if (it.kind === 'tool' && it.input) for (const v of Object.values(it.input)) if (typeof v === 'string') s += '\n' + v;
    if (it.result) s += '\n' + it.result;
    return re.test(s);
  };
}
function findRun(keep) {
  const cur = keep && S.fmatches[S.fi];
  S.fmatches = []; S.fi = -1;
  rehighlight();
  const test = itemMatcher();
  const cnt = $('#fcount');
  if (!test) { if (cnt) cnt.textContent = ''; return; }
  for (const it of S.items) if (test(it)) S.fmatches.push({ seq: it.seq, agent: '' });
  for (const [a, items] of Object.entries(S.agentItems)) for (const it of items) if (test(it)) S.fmatches.push({ seq: it.seq, agent: a });
  if (!S.fmatches.length) { cnt.textContent = '0 results'; return; }
  let start = 0;
  if (cur) { const k = S.fmatches.findIndex(m => m.seq === cur.seq && m.agent === cur.agent); if (k >= 0) { S.fi = k; cnt.textContent = (k + 1) + ' / ' + S.fmatches.length; return; } }
  findGo(start);
}
async function findGo(i) {
  const n = S.fmatches.length; if (!n) return;
  S.fi = ((i % n) + n) % n;
  $('#fcount').textContent = (S.fi + 1) + ' / ' + n;
  document.querySelectorAll('.it.cur').forEach(e => e.classList.remove('cur'));
  const node = await jumpTo(S.fmatches[S.fi], true);
  if (node) node.classList.add('cur');
}
function toggleFind(on) {
  const row = document.querySelector('.hrow2'), fq = $('#fq'); if (!row) return;
  on = on ?? row.hidden;
  row.hidden = !on;
  document.querySelector('#fopen').classList.toggle('on', on);
  if (on) { fq.focus(); fq.select(); } else if (S.fq) { fq.value = ''; S.fq = ''; findRun(false); }
}
function wireResume(head, s) {
  const b = head.querySelector('#resume'), arrow = head.querySelector('#cbtn'), pop = head.querySelector('#cpop');
  // Antigravity app and IDE chats have no resume command, so their main button hands off to Claude.
  const canResume = !isAg(s) || s.source === 'antigravity-cli';
  const label = '▶ <span class="rtxt">' + (canResume ? 'Resume' : 'Continue in Claude') + '</span>';
  b.innerHTML = label;
  b.title = canResume ? 'Open terminal in project and resume this session' : 'Open Claude Code in project with this transcript';
  const run = async (cmd, args) => {
    try { await tinvoke(cmd, args); b.textContent = '✓ Opened'; }
    catch (err) { b.textContent = '✗ ' + err; }
    setTimeout(() => { b.innerHTML = label; }, 2500);
  };
  const cont = agent => run('continue_in', { id: s.id, agent });
  b.onclick = () => canResume ? run('resume_session', { id: s.id }) : cont('claude');
  arrow.onclick = () => { pop.hidden = !pop.hidden; arrow.setAttribute('aria-expanded', String(!pop.hidden)); };
  pop.append(el('div', 'fl', 'Continue in'));
  for (const [key, name] of Object.entries(AGENTS)) {
    if (key === (isAg(s) ? 'antigravity' : 'claude')) continue;
    const o = el('button', 'copt', name);
    o.onclick = () => { closeContinue(); cont(key); };
    pop.append(o);
  }
}
function closeContinue() {
  const p = $('#cpop'); if (!p) return;
  p.hidden = true; $('#cbtn').setAttribute('aria-expanded', 'false');
}
function wireInfo(head, s) {
  const btn = head.querySelector('#info'), pop = head.querySelector('#ipop'); let loaded = false;
  const kv = rows => '<dl class="kv">' + rows.map(r => '<dt>' + r[0] + '</dt><dd>' + esc(String(r[1])) + '</dd>').join('') + '</dl>';
  btn.onclick = async e => {
    e.stopPropagation();
    pop.hidden = !pop.hidden; btn.classList.toggle('on', !pop.hidden);
    if (pop.hidden || loaded) return;
    loaded = true;
    const span = s.first_ts && s.last_ts ? dur(s.last_ts - s.first_ts) : '–';
    pop.innerHTML = '<h4>Session</h4>' + kv([['Project', pLabel(s.cwd, s.project)], ['Started', fmtDate(s.first_ts)], ['Last activity', fmtDate(s.last_ts)], ['Span', span],
      ['Source', SRC[s.source]], ['You', num(s.n_me)], [WHO.agent, num(s.n_agent)], ['Actions', num(s.n_act)], ['Subagents', num(s.n_agents)]]) + (isAg(s) ? '' : '<h4>Tokens</h4><div class="m">Loading…</div>');
    if (isAg(s)) return;
    try {
      const u = await api('session_usage', { id: s.id });
      const total = u.input + u.output + u.cache_read + u.cache_create;
      pop.querySelector('.m').outerHTML = kv([['Input', num(u.input)], ['Output', num(u.output)], ['Cache read', num(u.cache_read)], ['Cache write', num(u.cache_create)],
        ['Total', num(total)], ['Assistant turns', num(u.turns)], ['Models', Object.keys(u.models).join(', ') || '–']]);
    } catch (err) { pop.querySelector('.m').textContent = 'Usage unavailable: ' + err; loaded = false; }
  };
}
function wireFind(head) {
  const fq = head.querySelector('#fq');
  let t;
  fq.addEventListener('input', () => { S.fq = fq.value; clearTimeout(t); t = setTimeout(() => findRun(false), 150); });
  fq.addEventListener('keydown', e => {
    if (e.key === 'Enter') { e.preventDefault(); findGo(S.fi + (e.shiftKey ? -1 : 1)); }
    if (e.key === 'Escape') toggleFind(false);
  });
  head.querySelector('#fnext').onclick = () => findGo(S.fi + 1);
  head.querySelector('#fprev').onclick = () => findGo(S.fi - 1);
}

async function jumpTo({ seq, agent }, quiet) {
  let node;
  // make sure the target's chunk is in the DOM
  ensureRendered(agent ? S.items.findIndex(x => x.agentId === agent) : S.items.findIndex(x => x.seq === seq || x.resultSeq === seq));
  if (agent) {
    const host = document.querySelector('.it[data-agent-id="' + agent + '"]');
    if (host && host._agent) {
      if (!host.querySelector('.agentbox')) await host._agent();
      else { const b = host.querySelector('.agentbox'); b.hidden = false; }
    }
    node = document.querySelector('.it[data-agent="' + agent + '"][data-seq="' + seq + '"]');
  } else {
    node = document.querySelector('.it[data-agent=""][data-seq="' + seq + '"],.it[data-agent=""][data-seq2="' + seq + '"]');
  }
  if (!node) return null;
  if (node._open) node._open();
  node.scrollIntoView({ block: 'center' });
  if (!quiet) {
    node.classList.add('flash');
    setTimeout(() => node.classList.remove('flash'), 2500);
  }
  return node;
}

function applyCats() {
  const th = document.querySelector('.thread');
  for (const c of ['me', 'agent', 'act', 'sub']) {
    if (th) th.classList.toggle('hide-' + c, !S.cats[c]);
    document.querySelector('.chip[data-cat="' + c + '"]').classList.toggle('on', !!S.cats[c]);
  }
}

// ---------- sidebar ----------
function syncSources() {
  $('#src').innerHTML = SRC_FILTERS.map(([v, name, fits]) => '<option value="' + v + '">' + name + ' (' + S.sessions.filter(fits).length + ')</option>').join('');
  $('#src').value = S.f.src;
}
function renderSessions() {
  const list = $('#list'); list.innerHTML = '';
  const f = $('#filter').value.trim().toLowerCase(), rg = range();
  const fits = SRC_FILTERS.find(x => x[0] === S.f.src)[2];
  const frag = document.createDocumentFragment();
  for (const s of S.sessions) {
    if (f && !(s.title + ' ' + s.first_prompt).toLowerCase().includes(f)) continue;
    if ((rg.from != null && s.last_ts < rg.from) || (rg.to != null && s.first_ts >= rg.to)) continue;
    if (!fits(s)) continue;
    const r = el('div', 'row' + (s.id === S.current ? ' active' : ''));
    r.dataset.id = s.id;
    const t = el('div', 't'); t.textContent = s.title;
    const m = el('div', 'm');
    m.innerHTML = srcBadge(s) + '<span>' + fmtDate(s.last_ts) + '</span><span>' + s.n_me + ' msgs</span>' + (s.n_agents ? '<span>' + s.n_agents + ' agents</span>' : '') + (!S.project ? '<span>' + esc(pLabel(s.cwd, s.project)) + '</span>' : '');
    r.append(t, m);
    r.onclick = () => { closeDrawers(); openSession(s.id); };
    frag.append(r);
  }
  if (!frag.childNodes.length && S.sessions.length) frag.append(el('div', 'empty', 'No sessions match these filters' + (S.project ? ' in this project' : '') + '.'));
  list.append(frag);
}

async function loadSessions() {
  S.sessions = await api('sessions', { project: S.project });
  syncSources();
  if (!S.q) renderSessions();
}
async function loadProjects() {
  S.projects = await api('projects');
  ulog('loadProjects: got ' + (Array.isArray(S.projects) ? S.projects.length : typeof S.projects) + ' projects, saved project=' + JSON.stringify(S.project));
  const sel = $('#proj'); const keep = S.project;
  if (!sel) { ulog('loadProjects: #proj element missing'); return; }
  sel.innerHTML = '<option value="">All projects</option>';
  for (const p of S.projects) {
    const o = el('option'); o.value = p.project; o.textContent = pLabel(p.cwd, p.project) + ' (' + p.n + ')'; sel.append(o);
    projName.set(p.project, pLabel(p.cwd, p.project));
  }
  sel.value = keep;
  if (sel.value !== keep) { S.project = ''; sel.value = ''; }
  syncNew();
}
function syncNew() {
  const b = $('#newsess'); b.disabled = !S.project;
  b.title = S.project ? 'New Claude Code session in ' + (projName.get(S.project) || S.project) : 'Pick a project to start a new session';
}

// ---------- search ----------
let searchSeq = 0;
async function runSearch(more) {
  const my = ++searchSeq;
  if (!S.q.trim()) { $('#qinfo').textContent = ''; renderSessions(); return; }
  if (!more) S.offset = 0;
  const cats = Object.keys(S.cats).filter(c => S.cats[c]).join(',');
  const r = await api('search', { q: S.q, cats, project: S.project, sort: S.sort, offset: S.offset, ...range(), tool: S.f.tool, source: S.f.src });
  if (my !== searchSeq) return;
  const list = $('#list');
  if (!more) { list.innerHTML = ''; list.scrollTop = 0; }
  list.querySelector('.more')?.remove();
  $('#qinfo').textContent = r.error ? r.error : (r.hits.length || S.offset ? '' : 'no results') + (r.ms != null && !more ? ' ' + r.ms + 'ms' : '');
  const frag = document.createDocumentFragment();
  for (const h of r.hits) {
    const row = el('div', 'row');
    const t = el('div', 't'); t.textContent = h.title;
    const sn = el('div', 'snip', snippetHtml(h.snip));
    const m = el('div', 'm');
    m.innerHTML = '<span class="badge ' + h.cat + '">' + ({ me: 'you', agent: isAg(h) ? 'antigravity' : 'claude', act: h.tool || 'action', sub: 'subagent' }[h.cat]) + '</span><span>' + fmtDate(h.ts) + '</span>' + (!S.project ? '<span>' + esc(pLabel(h.cwd, h.project)) + '</span>' : '');
    row.append(t, m, sn);
    row.onclick = () => { closeDrawers(); openSession(h.session, { seq: h.seq, agent: h.agent }); };
    frag.append(row);
  }
  list.append(frag);
  if (r.more) {
    const b = el('button', 'more', 'Load more'); b.onclick = () => { S.offset += 60; runSearch(true); }; list.append(b);
  }
}

// ---------- wiring ----------
let deb;
$('#q').addEventListener('input', e => { S.q = e.target.value; clearTimeout(deb); deb = setTimeout(() => runSearch(), 160); });
$('#filter').addEventListener('input', () => { if (!S.q) renderSessions(); });
$('#proj').addEventListener('change', async e => {
  S.project = e.target.value; try { localStorage.setItem('project', S.project); } catch { /* ignore */ }
  syncNew();
  await loadSessions(); if (S.q) runSearch();
  if ($('.stats')) openStats();
});
$('#newsess').addEventListener('click', async () => {
  try { await tinvoke('new_session', { project: S.project }); } catch (err) { alert('Could not start session: ' + err); }
});
$('#sort').value = S.sort;
$('#sort').addEventListener('change', e => { S.sort = e.target.value; try { localStorage.setItem('sort', S.sort); } catch { /* ignore */ } if (S.q) runSearch(); });
$('#chips').addEventListener('click', e => {
  const c = e.target.dataset.cat; if (!c) return;
  S.cats[c] = S.cats[c] ? 0 : 1;
  try { localStorage.setItem('cats', JSON.stringify(S.cats)); } catch { /* ignore */ }
  applyCats(); refilter(); if (S.fq) findRun(true);
});

// ---------- header: collapsible search, filter popover, drawers ----------
const refilter = () => { $('#fbtn .dot').hidden = !filtersActive(); if (S.q) runSearch(); else renderSessions(); };
const closeDrawers = () => { $('#side').classList.remove('open'); $('#outline').classList.remove('open'); };
function openSearch(on) {
  $('#sbox').classList.toggle('open', on);
  if (on) { $('#q').focus(); $('#q').select(); $('#fpop').hidden = true; }
}
$('#sbtn').onclick = () => openSearch(true);
$('#q').addEventListener('blur', () => { if (!$('#q').value) openSearch(false); });
$('#menu').onclick = e => { e.stopPropagation(); $('#side').classList.toggle('open'); };
$('#fbtn').onclick = e => { e.stopPropagation(); $('#fpop').hidden = !$('#fpop').hidden; $('#fbtn').classList.toggle('on', !$('#fpop').hidden); };
document.addEventListener('click', e => {
  if (!e.target.closest('#fpop,#fbtn')) { $('#fpop').hidden = true; $('#fbtn').classList.remove('on'); }
  const ip = $('#ipop'); if (ip && !e.target.closest('#ipop,#info')) { ip.hidden = true; $('#info').classList.remove('on'); }
  if (!e.target.closest('.split')) closeContinue();
  if (e.target.closest('#main')) closeDrawers();
});
$('#dr').onchange = e => { S.f.dr = e.target.value; $('#dcustom').hidden = S.f.dr !== 'custom'; refilter(); };
$('#d1').onchange = e => { S.f.d1 = e.target.value; refilter(); };
$('#d2').onchange = e => { S.f.d2 = e.target.value; refilter(); };
$('#tool').onchange = e => { S.f.tool = e.target.value; refilter(); };
$('#src').onchange = e => { S.f.src = e.target.value; refilter(); };
$('#freset').onclick = () => {
  S.cats = { me: 1, agent: 1, act: 1, sub: 1 }; S.f = { dr: '', d1: '', d2: '', tool: '', src: '' };
  try { localStorage.setItem('cats', JSON.stringify(S.cats)); } catch { /* ignore */ }
  $('#dr').value = ''; $('#tool').value = ''; $('#src').value = ''; $('#d1').value = $('#d2').value = ''; $('#dcustom').hidden = true;
  applyCats(); refilter(); if (S.fq) findRun(true);
};
$('#fbtn .dot').hidden = !filtersActive();
document.addEventListener('keydown', e => {
  if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'f' && $('#fq')) { e.preventDefault(); toggleFind(true); return; }
  if (e.key === '/' && document.activeElement.tagName !== 'INPUT') { e.preventDefault(); openSearch(true); }
  if (e.key === 'Escape') {
    if (document.activeElement.id === 'q') { $('#q').value = ''; S.q = ''; runSearch(); $('#q').blur(); }
    closeDrawers(); closeContinue(); closeLanModal(); $('#fpop').hidden = true;
  }
});

let wasIndexing = false;
async function poll() {
  try {
    const st = await api('status');
    const p = $('#progress');
    const isIndexing = Boolean(st.indexing && st.total);
    p.hidden = !isIndexing;
    if (isIndexing) {
      p.querySelector('.bar').style.width = (100 * st.done / st.total) + '%';
      p.querySelector('span').textContent = 'Indexing ' + st.done + ' / ' + st.total;
    }

    const indexingJustFinished = wasIndexing && !st.indexing;
    const versionChanged = st.version !== S.version;

    if (indexingJustFinished || versionChanged) {
      S.version = st.version;
      if (!st.indexing || st.done % 10 === 0 || indexingJustFinished) {
        await loadProjects();
        await loadSessions();
      }
    }
    wasIndexing = Boolean(st.indexing);
  } catch (err) {
    console.error('Polling error:', err);
    ulog('Polling error: ' + (err && err.stack || err));
  }
  setTimeout(poll, wasIndexing ? 1000 : 4000);
}

(async () => {
  applyCats();
  if (hasTauri()) {
    tinvoke('lan_status').then(renderLan).catch(() => {});
  }
  try {
    await loadProjects();
    await loadSessions();
  } catch (err) {
    console.error('Initial load failed:', err);
    ulog('Initial load failed: ' + (err && err.stack || err));
  }
  poll();
})();

// Draggable panel dividers; widths persist in localStorage.
document.querySelectorAll('.rz').forEach(h => {
  const v = h.dataset.var, min = +h.dataset.min, max = +h.dataset.max, rev = !!h.dataset.rev;
  const root = document.documentElement.style;
  try { const w = localStorage.getItem(v); if (w) root.setProperty(v, w); } catch { /* ignore */ }
  h.addEventListener('pointerdown', e => {
    const panel = rev ? h.nextElementSibling : h.previousElementSibling;
    const x0 = e.clientX, w0 = panel.getBoundingClientRect().width;
    h.setPointerCapture(e.pointerId); h.classList.add('drag'); document.body.classList.add('resizing');
    const move = ev => root.setProperty(v, Math.min(max, Math.max(min, w0 + (rev ? x0 - ev.clientX : ev.clientX - x0))) + 'px');
    const up = () => {
      h.removeEventListener('pointermove', move); h.removeEventListener('pointerup', up);
      h.classList.remove('drag'); document.body.classList.remove('resizing');
      try { localStorage.setItem(v, root.getPropertyValue(v)); } catch { /* ignore */ }
    };
    h.addEventListener('pointermove', move); h.addEventListener('pointerup', up);
  });
});

// ---------- stats & wrapped ----------
const ST = { tab: 'usage', period: 'year' };
const PERIODS = { month: 'This month', d30: 'Last 30 days', year: 'This year', all: 'All time' };
function periodFrom(p) {
  const d = new Date(); d.setHours(0, 0, 0, 0);
  if (p === 'month') d.setDate(1);
  else if (p === 'd30') d.setDate(d.getDate() - 29);
  else if (p === 'year') d.setMonth(0, 1);
  else return null;
  return d.getTime();
}
const compact = n => new Intl.NumberFormat('en', { notation: 'compact', maximumFractionDigits: 1 }).format(n || 0);
const dayLabel = k => new Date(k + 'T00:00').toLocaleDateString([], { month: 'short', day: 'numeric', year: 'numeric' });
const tokenTip = t => `Input ${num(t.input)} · Output ${num(t.output)} · Cache read ${num(t.cache_read)} · Cache write ${num(t.cache_create)}`;

// horizontal bar list: [{label, value, note, tip, open}]
function bars(title, rows, hint) {
  const sec = el('section', 'card'); sec.append(el('h3', null, title));
  if (hint) sec.append(el('p', 'hint', hint));
  const max = Math.max(1, ...rows.map(r => r.value));
  for (const r of rows) {
    const row = el(r.open ? 'button' : 'div', 'bar-row'); row.title = r.tip || '';
    const name = el('span', 'bl'); name.textContent = r.label;
    const track = el('span', 'bt'), fill = el('i'); fill.style.width = (100 * r.value / max) + '%'; track.append(fill);
    const val = el('span', 'bv'); val.textContent = r.note;
    row.append(name, track, val);
    if (r.open) row.onclick = r.open;
    sec.append(row);
  }
  if (!rows.length) sec.append(el('p', 'hint', 'Nothing in this period.'));
  return sec;
}
function tiles(list) {
  const g = el('div', 'tiles');
  for (const [label, value, sub] of list) {
    const t = el('div', 'tile');
    const l = el('div', 'tl'), v = el('div', 'tv'), s = el('div', 'ts');
    l.textContent = label; v.textContent = value; s.textContent = sub || '';
    t.append(l, v, s); g.append(t);
  }
  return g;
}

function usageView(d) {
  const t = d.totals, f = document.createDocumentFragment();
  const pct = n => t.total ? Math.round(100 * n / t.total) + '%' : '0%';
  const tokenRows = list => list.map(x => ({ label: x.key, value: x.total, note: compact(x.total) + ' · ' + pct(x.total), tip: tokenTip(x) }));
  f.append(tiles([['Total tokens', compact(t.total), num(t.total)], ['Sessions', num(t.sessions)], ['Your prompts', num(t.prompts)], ['Replies', num(t.turns)], ['Active days', num(d.active_days)]]));
  f.append(bars('What the tokens are', [['Cache read (re-reading context)', t.cache_read], ['Cache write (new context)', t.cache_create], ['Output (Claude writing)', t.output], ['Input (uncached)', t.input]]
    .map(([label, value]) => ({ label, value, note: compact(value) + ' · ' + pct(value) }))));
  f.append(bars('By project', d.projects.map(p => ({ label: pLabel(p.cwd, p.key), value: p.total, note: compact(p.total) + ' · ' + pct(p.total), tip: p.sessions + ' sessions · ' + tokenTip(p) }))));
  f.append(bars('Heaviest sessions', d.sessions.map(s => ({ label: s.title || pLabel(s.cwd, s.project) + ' (transcript deleted)', value: s.total, note: compact(s.total) + ' · ' + num(s.turns) + ' replies', tip: tokenTip(s), open: s.title ? () => openSession(s.id) : null })),
    'Long sessions cost most: every reply re-reads the whole conversation.'));
  f.append(bars('Tools filling your context', d.tools.slice(0, 10).map(x => ({ label: x.key, value: x.chars, note: '~' + compact(x.chars / 4) + ' · ' + num(x.calls) + ' calls' })),
    'Estimate from the size of tool input and output (about 4 characters per token). Claude Code does not record tokens per tool.'));
  f.append(bars('Main chat vs subagents', tokenRows(d.agents)));
  f.append(bars('By model', tokenRows(d.models)));
  f.append(bars('By day', d.days.filter(x => x.key).slice(-30).reverse().map(x => ({ label: dayLabel(x.key), value: x.total, note: compact(x.total), tip: tokenTip(x) })), 'Most recent 30 active days.'));
  return f;
}

function wrappedView(d, period) {
  const t = d.totals, f = el('div', 'wrapped');
  const top = (list, by) => list.reduce((a, b) => (!a || b[by] > a[by] ? b : a), null);
  const proj = d.projects[0], day = top(d.days.filter(x => x.key), 'total'), hour = top(d.hours, 'prompts'), tool = top(d.tools, 'calls'), model = top(d.models, 'turns');
  const card = (kicker, big, line) => { const c = el('div', 'wcard'); const k = el('div', 'wk'), b = el('div', 'wb'), l = el('div', 'wl'); k.textContent = kicker; b.textContent = big; l.textContent = line; c.append(k, b, l); f.append(c); };
  // one token is about 3/4 of a word; a novel is about 90k words
  card(PERIODS[period] + ', Claude wrote', compact(t.output * 0.75) + ' words', 'About ' + num(Math.round(t.output * 0.75 / 90000)) + ' novels, from ' + num(t.prompts) + ' of your prompts.');
  card('Tokens burned', compact(t.total), num(t.sessions) + ' sessions over ' + num(d.active_days) + ' active days.');
  if (proj) card('Your top project', pLabel(proj.cwd, proj.key), Math.round(100 * proj.total / t.total) + '% of all tokens, ' + num(proj.sessions) + ' sessions.');
  if (day) card('Your biggest day', dayLabel(day.key), compact(day.total) + ' tokens in one day.');
  card('Longest streak', num(d.streak) + (d.streak === 1 ? ' day' : ' days'), 'In a row with Claude.');
  if (hour) card('Your peak hour', new Date(2000, 0, 1, hour.hour).toLocaleTimeString([], { hour: 'numeric' }), num(hour.prompts) + ' prompts sent in that hour of the day.');
  if (tool) card('Favourite tool', tool.key, num(tool.calls) + ' calls.');
  if (model) card('Go-to model', model.key.replace(/^claude-/, ''), num(model.turns) + ' replies.');
  return f;
}

async function openStats() {
  const main = $('#main');
  S.current = null; S.start = 0; // leave the session view so reopening a chat re-renders it
  document.querySelectorAll('.row.active').forEach(e => e.classList.remove('active'));
  $('#outline').hidden = true; $('#stbtn').classList.add('on'); closeDrawers();
  const root = el('div', 'stats');
  const head = el('div', 'shead');
  for (const [key, label] of [['usage', 'Usage'], ['wrapped', 'Wrapped']]) {
    const b = el('button', 'chip' + (ST.tab === key ? ' on' : ''), label);
    b.onclick = () => { ST.tab = key; openStats(); };
    head.append(b);
  }
  const sel = el('select'); sel.setAttribute('aria-label', 'Period');
  for (const [v, label] of Object.entries(PERIODS)) { const o = el('option'); o.value = v; o.textContent = label; sel.append(o); }
  sel.value = ST.period; sel.onchange = () => { ST.period = sel.value; openStats(); };
  const scope = el('span', 'scope'); scope.textContent = S.project ? projName.get(S.project) || S.project : 'All projects';
  head.append(sel, scope);
  const body = el('div', null, '<div class="empty">Loading…</div>');
  root.append(head, body); main.replaceChildren(root); main.scrollTop = 0;
  try {
    const d = await api('stats', { from: periodFrom(ST.period), to: null, project: S.project || null });
    if (!root.isConnected) return;
    if (!d.totals.turns) body.innerHTML = '<div class="empty">No usage recorded in this period. If indexing is still running, reopen this view when it finishes.</div>';
    else body.replaceChildren(ST.tab === 'usage' ? usageView(d) : wrappedView(d, ST.period));
  } catch (err) { body.innerHTML = '<div class="empty">' + esc(String(err)) + '</div>'; }
}
$('#stbtn').onclick = openStats;

// ---------- LAN QR modal ----------
function closeLanModal() {
  const m = $('#lanmodal');
  if (m) m.hidden = true;
}
function renderLan(st) {
  const serve = $('#lan-serve'), always = $('#lan-always'), dot = $('#lanbtn .dot');
  const errEl = $('#lan-err'), area = $('#lan-qr-area'), qr = $('#lan-qr'), urlEl = $('#lan-url'), off = $('#lan-off');
  if (!st || !serve) return;
  serve.checked = !!st.running;
  always.checked = !!st.always_serve;
  if (dot) dot.hidden = !st.running;
  const btn = $('#lanbtn');
  if (btn) btn.classList.toggle('on', !!st.running);
  if (st.error) { errEl.textContent = st.error; errEl.hidden = false; }
  else { errEl.textContent = ''; errEl.hidden = true; }
  if (st.running && st.qr_svg) {
    qr.innerHTML = st.qr_svg;
    urlEl.textContent = st.url || '';
    area.hidden = false;
    off.hidden = true;
  } else {
    qr.innerHTML = '';
    urlEl.textContent = '';
    area.hidden = true;
    off.hidden = false;
  }
}
if (hasTauri()) {
  const modal = $('#lanmodal'), serve = $('#lan-serve'), always = $('#lan-always'), copyBtn = $('#lan-copy'), errEl = $('#lan-err');
  const setBusy = busy => { serve.disabled = busy; always.disabled = busy; };
  $('#lanbtn').onclick = async () => {
    modal.hidden = false;
    setBusy(true);
    try { renderLan(await tinvoke('lan_status')); }
    catch (err) { errEl.textContent = String(err); errEl.hidden = false; }
    finally { setBusy(false); }
  };
  $('#lan-close').onclick = closeLanModal;
  modal.addEventListener('click', e => { if (e.target === modal) closeLanModal(); });
  serve.addEventListener('change', async e => {
    const prev = !e.target.checked;
    setBusy(true);
    try { renderLan(await tinvoke('lan_set', { serve: e.target.checked, alwaysServe: null })); }
    catch (err) {
      e.target.checked = prev;
      errEl.textContent = String(err);
      errEl.hidden = false;
    } finally { setBusy(false); }
  });
  always.addEventListener('change', async e => {
    const prev = !e.target.checked;
    setBusy(true);
    try { renderLan(await tinvoke('lan_set', { serve: null, alwaysServe: e.target.checked })); }
    catch (err) {
      e.target.checked = prev;
      errEl.textContent = String(err);
      errEl.hidden = false;
    } finally { setBusy(false); }
  });
  copyBtn.onclick = async () => {
    const u = $('#lan-url').textContent;
    if (!u) return;
    try {
      await navigator.clipboard.writeText(u);
      copyBtn.textContent = 'Copied';
      setTimeout(() => { copyBtn.textContent = 'Copy'; }, 1500);
    } catch { /* ignore */ }
  };
}
