/* VoxHex window.
   Every value on this screen comes from the running Rust app: the session
   publishes one state object, this file renders it. There is no demo text, no
   fake timer and no invented confidence score. */
(function () {
  'use strict';

  var host = window.chrome && window.chrome.webview;
  function post(m) { if (host) host.postMessage(m); }

  /* ---------- elements ---------- */
  var viz = document.getElementById('viz');
  var appWin = document.getElementById('appWin');
  var micBtn = document.getElementById('micBtn');
  var micIcon = document.getElementById('micIcon');
  var pill = document.getElementById('pill');
  var pillText = document.getElementById('pillText');
  var timerEl = document.getElementById('timer');
  var ttext = document.getElementById('ttext');
  var wordsEl = document.getElementById('wordCount');
  var micNameEl = document.getElementById('micName');
  var engineChip = document.getElementById('engineChip');
  var engineStatus = document.getElementById('engineStatus');
  var langStat = document.getElementById('langStat');
  var langChip = document.getElementById('langChip');
  var verStat = document.getElementById('verStat');
  var modelName = document.getElementById('modelName');
  var langVal = document.getElementById('langVal');
  var modelVal = document.getElementById('modelVal');
  var outSeg = document.getElementById('outSeg');
  var engineSeg = document.getElementById('engineSeg');
  var modelPill = document.getElementById('modelPill');
  var modelPillText = document.getElementById('modelPillText');
  var recentList = document.getElementById('recentList');
  var railRecent = document.getElementById('railRecent');
  var recentCount = document.getElementById('recentCount');
  var libRows = document.getElementById('libRows');
  var libCount = document.getElementById('libCount');
  var setMic = document.getElementById('setMic');
  var setLang = document.getElementById('setLang');
  var setModel = document.getElementById('setModel');
  var provCard = document.getElementById('provCard');
  var provCardDesc = document.getElementById('provCardDesc');
  var provCardRight = document.getElementById('provCardRight');
  var meter = document.getElementById('meter');
  var meterText = document.getElementById('meterText');

  var actions = ['btnCopy', 'btnInsert', 'btnSave'].map(function (id) {
    return document.getElementById(id);
  });

  /* ---------- one state ---------- */
  var S = {
    phase: 'idle', elapsed: 0, text: '', error: '', level: 0,
    count: 0, recent: [], cfg: {},
    providerStatus: { running: false, ok: false, message: 'Ready', models: [], latencyMs: 0, provider: '' }
  };

  var LANG_LABEL = { hinglish: 'Hinglish', hindi: 'Hindi', english: 'English' };
  var MODELS = ['whisper-large-v3-turbo', 'whisper-large-v3'];
  var MODEL_LABEL = {
    'whisper-large-v3-turbo': 'Whisper large v3 turbo',
    'whisper-large-v3': 'Whisper large v3'
  };

  function langLabel(v) { return LANG_LABEL[v] || v || 'Hinglish'; }
  function modelLabel(v) { return MODEL_LABEL[v] || v || '—'; }

  /* ---------- waveform: 44 bars, real RMS ---------- */
  var BARS = 44;
  var bars = [];
  var shape = [];
  var shown = [];
  for (var i = 0; i < BARS; i++) {
    var b = document.createElement('i');
    b.style.height = '100%';
    b.style.transform = 'scaleY(.12)';
    b.style.opacity = '0.45';
    viz.appendChild(b);
    bars.push(b);
    // A fixed, uneven envelope so a level of 1.0 looks like a voice, not a
    // solid block. The height itself is the measured level.
    shape.push(0.30 + 0.70 * Math.abs(Math.sin(i * 1.63 + 0.7)));
    shown.push(0.12);
  }

  // Driven by the state ticks (12.5/s) instead of requestAnimationFrame:
  // WebView2 stops rAF when the host window is not the active window, which
  // would freeze the bars in the middle of a recording. A short CSS transition
  // fills the gap between ticks.
  function renderBars(level) {
    var live = S.phase === 'recording';
    var lv = live ? Math.max(0, Math.min(1, level || 0)) : 0;
    for (var i = 0; i < BARS; i++) {
      var target = 0.12 + lv * shape[i] * 0.84;
      if (live) {
        var k = target > shown[i] ? 0.50 : 0.30;
        shown[i] += (target - shown[i]) * k;
      } else {
        shown[i] = 0.12; // idle = one flat baseline, never a frozen voice
      }
      var v = Math.max(0.07, shown[i]);
      bars[i].style.transform = 'scaleY(' + v.toFixed(3) + ')';
      bars[i].style.opacity = (0.42 + Math.min(0.58, v)).toFixed(2);
    }
  }

  /* ---------- render ---------- */
  function fmt(ms) {
    var total = Math.floor((ms || 0) / 1000);
    var m = Math.floor(total / 60);
    var s = total % 60;
    return String(m).padStart(2, '0') + ':' + String(s).padStart(2, '0');
  }

  function setPill(cls, text) {
    pill.className = 'status-pill' + (cls ? ' ' + cls : '');
    pillText.textContent = text;
  }

  function wordCount(text) {
    var t = text.trim();
    return t ? t.split(/\s+/).length : 0;
  }

  var lastTextKey = '';
  var lastRecentKey = '';
  var lastCfgKey = '';

  function renderText() {
    var key = S.phase + '|' + S.text + '|' + S.error;
    if (key === lastTextKey) return;
    lastTextKey = key;

    ttext.innerHTML = '';
    if (S.text) {
      ttext.appendChild(document.createTextNode(S.text));
      if (S.phase === 'recording' || S.phase === 'transcribing') caret();
      return;
    }
    if (S.phase === 'error') {
      var e = document.createElement('span');
      e.style.color = '#FF9AA8';
      e.textContent = S.error || 'Transcription failed';
      ttext.appendChild(e);
      return;
    }
    if (S.phase === 'recording') { caret(); return; }
    if (S.phase === 'transcribing') {
      var t = document.createElement('span');
      t.className = 'muted';
      t.textContent = 'Transcribing…';
      ttext.appendChild(t);
      caret();
      return;
    }
    var h = document.createElement('span');
    h.className = 'muted';
    h.textContent = 'Hold Alt and speak — your words will appear here.';
    ttext.appendChild(h);
  }

  function caret() {
    var c = document.createElement('span');
    c.className = 'caret';
    ttext.appendChild(c);
  }

  function renderRecent() {
    var items = S.recent || [];

    railRecent.innerHTML = '';
    if (!items.length) {
      var r0 = document.createElement('div');
      r0.className = 'recent-mini empty';
      r0.textContent = 'No transcripts yet';
      railRecent.appendChild(r0);
    } else {
      items.forEach(function (it) {
        var d = document.createElement('div');
        d.className = 'recent-mini';
        var dot = document.createElement('span');
        dot.className = 'd';
        d.appendChild(dot);
        var t = document.createElement('span');
        t.className = 't';
        t.textContent = it.text;
        d.appendChild(t);
        d.title = it.time + ' · ' + it.text;
        railRecent.appendChild(d);
      });
    }

    recentList.innerHTML = '';
    if (!items.length) {
      var e = document.createElement('div');
      e.className = 'recent-empty';
      e.textContent = 'No transcripts yet — your dictations will appear here.';
      recentList.appendChild(e);
    } else {
      items.forEach(function (it) {
        var row = document.createElement('div');
        row.className = 'recent';
        var b = document.createElement('b');
        b.textContent = it.text;
        var sp = document.createElement('span');
        sp.textContent = it.time + ' · saved';
        row.appendChild(b);
        row.appendChild(sp);
        recentList.appendChild(row);
      });
    }

    var n = S.count || 0;
    recentCount.textContent = n ? n + ' total' : '';
    libCount.textContent = n + (n === 1 ? ' transcript' : ' transcripts');

    libRows.innerHTML = '';
    if (!items.length) {
      var le = document.createElement('div');
      le.className = 'lib-empty';
      var lb = document.createElement('b');
      lb.textContent = 'No transcripts yet';
      var ls = document.createElement('span');
      ls.textContent = 'Dictate something and it will be saved here.';
      le.appendChild(lb);
      le.appendChild(ls);
      libRows.appendChild(le);
    } else {
      items.forEach(function (it) {
        var row = document.createElement('div');
        row.className = 'lib-row';
        var t = document.createElement('div');
        t.className = 't';
        var b = document.createElement('b');
        b.textContent = it.text;
        var sp = document.createElement('span');
        sp.textContent = it.time + ' · mic · saved';
        t.appendChild(b);
        t.appendChild(sp);
        row.appendChild(t);
        libRows.appendChild(row);
      });
      // The counter is the real number of saved transcripts; the list holds the
      // newest few. Say so instead of looking like rows went missing.
      if (S.count > items.length) {
        var note = document.createElement('div');
        note.className = 'lib-note';
        note.textContent = 'Showing the newest ' + items.length + ' of ' + S.count +
          '. The full library with search arrives in Phase 3.';
        libRows.appendChild(note);
      }
    }
  }

  function renderCfg() {
    var c = S.cfg || {};

    engineChip.style.display = c.engine === 'local' ? 'none' : '';

    engineStatus.innerHTML = '';
    var dot = document.createElement('span');
    dot.className = 'dotg';
    if (!c.ready) dot.style.background = '#FBBF24';
    engineStatus.appendChild(dot);
    engineStatus.appendChild(document.createTextNode(' ' + (c.engineLabel || 'Starting…')));

    langStat.textContent = langLabel(c.language);
    langChip.textContent = langLabel(c.language);
    langVal.childNodes[0].nodeValue = langLabel(c.language) + ' ';
    langVal.title = 'Click to switch language';
    setLang.textContent = langLabel(c.language);

    modelName.textContent = modelLabel(c.model);
    modelVal.title = 'Click to switch model';
    setModel.textContent = modelLabel(c.model);

    verStat.textContent = 'v' + (c.version || '0.0.0');

    micNameEl.textContent = c.mic || 'Default input';
    setMic.textContent = c.mic || 'Default input';

    var outs = outSeg.querySelectorAll('span');
    for (var i = 0; i < outs.length; i++) {
      var want = outs[i].getAttribute('data-out');
      outs[i].classList.toggle('on', want === (c.output || 'paste'));
    }

    var engs = engineSeg.querySelectorAll('span');
    for (var j = 0; j < engs.length; j++) {
      engs[j].classList.toggle('on', engs[j].getAttribute('data-eng') === (c.engine || 'cloud'));
    }

    var switches = document.querySelectorAll('[data-set]');
    for (var k = 0; k < switches.length; k++) {
      var field = switches[k].getAttribute('data-set');
      switches[k].classList.toggle('on', !!c[field]);
      switches[k].title = field === 'correct' ? 'Grammar and punctuation pass'
        : field === 'roman' ? 'Hinglish in Roman letters'
          : 'Append finished dictations to the daily history file';
    }

    if (modelPill) {
      modelPill.classList.toggle('done', !!c.ready);
      modelPill.classList.toggle('bad', !c.ready);
    }
    modelPillText.textContent = c.ready ? 'model ready' : 'no API key';

    provCard.textContent = (c.providerLabel || 'Cloud') + ' · ' + modelLabel(c.model);
    provCardDesc.textContent = c.ready ? 'Key loaded · transcription ready' : 'No API key found';
    provCardRight.textContent = c.ready ? 'active' : 'needs key';
  }

  function renderProviderStatus() {
    var ps = S.providerStatus || {};
    var c = S.cfg || {};

    // Update the provider label in the settings panel
    if (setProvider) {
      setProvider.textContent = c.providerLabel || c.provider || '—';
    }

    // Update the status message
    if (provStatus) {
      if (ps.running) {
        provStatus.textContent = ps.message || 'Testing…';
      } else if (ps.ok) {
        provStatus.textContent = ps.message || 'Connected';
      } else {
        provStatus.textContent = ps.message || 'Not connected';
      }
    }

    // Update the available models list
    if (availableModels) {
      if (ps.models && ps.models.length > 0) {
        availableModels.textContent = ps.models.join(', ');
      } else {
        availableModels.textContent = ps.running ? 'Loading…' : '—';
      }
    }
  }

  function applyState(s) {
    S.phase = s.phase || 'idle';
    S.elapsed = s.elapsed || 0;
    S.text = s.text || '';
    S.error = s.error || '';
    S.level = s.level || 0;
    S.count = s.count || 0;
    S.recent = s.recent || [];
    S.cfg = s.cfg || {};
    S.providerStatus = s.providerStatus || { running: false, ok: false, message: 'Ready', models: [], latencyMs: 0, provider: '' };

    var rec = S.phase === 'recording';
    appWin.classList.toggle('recording', rec);
    micIcon.innerHTML = '<use href="#' + (rec ? 'i-stop' : 'i-mic') + '"/>';

    renderBars(S.level);

    if (S.phase === 'recording') setPill('rec', 'Recording');
    else if (S.phase === 'transcribing') setPill('proc', 'Transcribing…');
    else if (S.phase === 'done') setPill('done', 'Done · ready to paste');
    else if (S.phase === 'error') setPill('bad', 'Error');
    else setPill('', 'Ready');

    timerEl.textContent = fmt(S.elapsed);

    var words = wordCount(S.text);
    wordsEl.textContent = words + (words === 1 ? ' word' : ' words');

    var hasText = S.text.trim().length > 0;
    actions.forEach(function (btn) { if (btn) btn.disabled = !hasText; });

    renderText();

    // The lists are rebuilt only when their data actually changed: the host
    // ticks 12.5 times a second and rebuilding them that often would fight the
    // user's scrolling and waste the window's time.
    var rkey = S.count + '|' + S.recent.map(function (it) {
      return it.time + '~' + it.text;
    }).join('|');
    if (rkey !== lastRecentKey) { lastRecentKey = rkey; renderRecent(); }

    var ckey = JSON.stringify(S.cfg);
    if (ckey !== lastCfgKey) { lastCfgKey = ckey; renderCfg(); }

    renderProviderStatus();

    /* live input meter in Settings → Audio */
    var on = Math.round(Math.min(1, S.level) * 28);
    if (meter.childElementCount === 0) {
      for (var m = 0; m < 28; m++) meter.appendChild(document.createElement('i'));
    }
    for (var q = 0; q < 28; q++) {
      var cell = meter.children[q];
      var cls = q < on ? (q >= 22 ? 'hot' : 'on') : '';
      if (cell.className !== cls) cell.className = cls;
    }
    meterText.textContent = S.phase === 'recording'
      ? 'Live input level'
      : 'Waiting for the microphone';
  }

  /* ---------- commands ---------- */
  micBtn.addEventListener('click', function () { post({ cmd: 'mic' }); });

  document.getElementById('btnCopy').addEventListener('click', function () {
    post({ cmd: 'copy' });
  });
  document.getElementById('btnInsert').addEventListener('click', function () {
    post({ cmd: 'insert' });
  });
  document.getElementById('btnSave').addEventListener('click', function () {
    post({ cmd: 'save' });
  });
  document.getElementById('btnClear').addEventListener('click', function () {
    post({ cmd: 'clear' });
  });

  /* ---------- settings that are real today ---------- */
  function setField(key, value) {
    post({ cmd: 'set', key: key, value: value });
  }

  outSeg.querySelectorAll('span').forEach(function (el) {
    el.addEventListener('click', function () {
      var out = el.getAttribute('data-out');
      if (out === 'file') {
        toast('File output arrives with the Library (Phase 3)');
        return;
      }
      setField('output', out);
      toast('Output: ' + el.textContent);
    });
  });

  engineSeg.querySelectorAll('span').forEach(function (el) {
    el.addEventListener('click', function () {
      if (el.getAttribute('data-eng') === 'local') {
        toast('Local engine arrives in Phase 2');
      } else {
        toast('Cloud engine is active');
      }
    });
  });

  langVal.addEventListener('click', function () {
    var order = ['hinglish', 'hindi', 'english'];
    var now = (S.cfg && S.cfg.language) || 'hinglish';
    var next = order[(order.indexOf(now) + 1) % order.length];
    setField('language', next);
    toast('Language: ' + langLabel(next));
  });

  modelVal.addEventListener('click', function () {
    var now = (S.cfg && S.cfg.model) || MODELS[0];
    var next = MODELS[(MODELS.indexOf(now) + 1) % MODELS.length];
    setField('model', next);
    toast('Model: ' + modelLabel(next));
  });

  /* ---------- provider management (Phase 2) ---------- */
  var provStatus = document.getElementById('provStatus');
  var testProvBtn = document.getElementById('testProvBtn');
  var connectProvBtn = document.getElementById('connectProvBtn');
  var disconnectProvBtn = document.getElementById('disconnectProvBtn');
  var setProvider = document.getElementById('setProvider');
  var availableModels = document.getElementById('availableModels');

  if (testProvBtn) {
    testProvBtn.addEventListener('click', function () {
      post({ cmd: 'test_provider', id: S.cfg.provider });
      toast('Testing connection...');
    });
  }

  if (connectProvBtn) {
    connectProvBtn.addEventListener('click', function () {
      post({ cmd: 'connect_provider', id: S.cfg.provider });
      toast('Connecting...');
    });
  }

  if (disconnectProvBtn) {
    disconnectProvBtn.addEventListener('click', function () {
      post({ cmd: 'disconnect_provider', id: S.cfg.provider });
      toast('Disconnected');
    });
  }

  document.querySelectorAll('[data-set]').forEach(function (el) {
    el.addEventListener('click', function () {
      var field = el.getAttribute('data-set');
      setField(field, !el.classList.contains('on'));
    });
  });

  /* The search strip is part of the frame in this phase; say so when clicked
     rather than letting it look like a field that silently ignores typing. */
  var searchEl = document.querySelector('.searchbox');
  if (searchEl) {
    searchEl.addEventListener('click', function () {
      toast('Search arrives with the Library (Phase 3)');
    });
  }

  /* The filter chips belong to the Library build (Phase 3). Until then they
     say so instead of silently doing nothing. */
  document.querySelectorAll('.filters .f').forEach(function (chip) {
    chip.addEventListener('click', function (e) {
      e.stopPropagation();
      if (chip.classList.contains('on')) return;
      toast('Library filters arrive in Phase 3');
    });
  });

  /* ---------- nav ---------- */
  var titles = { record: 'Record', library: 'Library', settings: 'Settings' };  document.querySelectorAll('[data-nav]').forEach(function (item) {
    item.addEventListener('click', function () {
      var key = item.dataset.nav;
      document.querySelectorAll('[data-nav]').forEach(function (n) {
        n.classList.toggle('active', n === item);
      });
      document.querySelectorAll('.view').forEach(function (v) {
        v.classList.toggle('active', v.dataset.view === key);
      });
      document.getElementById('pageTitle').textContent = titles[key];
      document.querySelector('.tb-name span').textContent = 'VoxHex — ' + titles[key];
    });
  });

  /* ---------- settings tabs ---------- */
  document.querySelectorAll('#setNav span').forEach(function (tab) {
    tab.addEventListener('click', function () {
      document.querySelectorAll('#setNav span').forEach(function (s) {
        s.classList.toggle('on', s === tab);
      });
      document.querySelectorAll('.set-panel').forEach(function (p) {
        p.classList.toggle('active', p.dataset.panel === tab.dataset.panel);
      });
    });
  });

  /* ---------- toast ---------- */
  var toastTimer = null;
  function toast(msg) {
    var el = document.getElementById('toast');
    document.getElementById('toastText').textContent = msg;
    el.classList.add('show');
    clearTimeout(toastTimer);
    toastTimer = setTimeout(function () { el.classList.remove('show'); }, 2400);
  }

  /* ---------- bridge ---------- */
  if (host) {
    host.addEventListener('message', function (e) {
      var m = e.data;
      if (!m) return;
      if (m.t === 'state') applyState(m);
      else if (m.t === 'toast') toast(m.text);
    });
  }

  // The host starts publishing before the page has finished loading, so the
  // first payload can be dropped by the browser. Ask for a fresh one.
  post({ cmd: 'hello' });
})();
