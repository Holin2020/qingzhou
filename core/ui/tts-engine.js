/*!
 * lvdou-wasm-v1 — built-in Qingzhou offline TTS engine adapter.
 * Adapted from lvdou-tts web/js/engine.js:
 *   Copyright (c) 2026-2027 di404 — MIT License (see LICENSE / THIRD_PARTY_NOTICES.md in the TTS extension package).
 *   Source: https://github.com/di404/lvdou-tts (commit 385eb2d0e4ef8729466e5b89a149e0821aef1f89)
 * The Lvdou voice model and G2P model are NOT MIT:
 *   MODEL_LICENSE.md — trained on DataBaker BZNSYP (CSMSC), NON-COMMERCIAL USE ONLY, no DataBaker commercial grant.
 * This adapter contains no model weights; it fetches signed assets from the local core only.
 * v40 review: bounded text/reading chunking BEFORE WASM synthesis (no punctuation-long bypass),
 * pre-render sample budget from tts_plan, per-chunk alive/cancel checks, single-instance serialization,
 * hard output cap, explicit clear/dispose so updated/uninstalled voice packs never reuse stale WASM instances.
 */
(function (global) {
  'use strict';
  var SR = 24000, HOP = 256, FPS = SR / HOP;
  var GAP = Math.round(SR * 0.18);
  var MAX_SYNTH_SECONDS = 45;
  var MAX_SAMPLES = MAX_SYNTH_SECONDS * SR;
  var MAX_READING_TOKENS = 32;        // syllables per synthesized chunk (bounded WASM work / cancel latency)
  var MAX_READING_TOTAL_TOKENS = 320; // conservative precheck for direct pinyin input
  var MAX_TEXT_CHUNK = 40;            // characters per G2P chunk
  var MAX_TEXT_UNITS = 260;           // legacy conservative small-utterance hint (no longer rejects long replies)
  var MAX_TEXT_UNITS_HARD = 8000;     // extreme-input guard only; long text is streamed sentence/chunk by sentence/chunk
  var MAX_PLAN_UNITS = 4096;          // guard before slicing plan arrays
  var read = async function (url) {
    var res = await fetch(url);
    if (!res.ok) throw new Error('HTTP ' + res.status + ': ' + url);
    return new Uint8Array(await res.arrayBuffer());
  };
  function setReader(fn) { read = fn; }
  var engines = new Map(), enc = new TextEncoder(), dec = new TextDecoder();
  var busyChain = Promise.resolve();
  function withLock(fn) {
    var prev = busyChain;
    var release;
    busyChain = new Promise(function (r) { release = r; });
    return Promise.resolve(prev).then(function () { return fn(); }).finally(function () { release(); });
  }
  function tick() { return new Promise(function (r) { setTimeout(r, 0); }); }
  function cancelledError() { var e = new Error('TTS_CANCELLED'); e.code = 'TTS_CANCELLED'; return e; }
  function tooLongError() { var e = new Error('文本过长：单次离线合成上限 ' + MAX_SYNTH_SECONDS + ' 秒（' + MAX_SAMPLES + ' 采样），请缩短文本'); e.code = 'TTS_TOO_LONG'; return e; }
  function engineKey(prefix, wasmUrl, modelUrl) { return prefix + ':' + wasmUrl + '|' + modelUrl; }
  function getEngine(key, wasmUrl, modelUrl, loadName) {
    if (!engines.has(key)) {
      var job = Promise.all([read(wasmUrl), read(modelUrl)]).then(async function (pair) {
        var code = pair[0], bytes = pair[1];
        var ex = (await WebAssembly.instantiate(code, {})).instance.exports;
        ex.wasm_reset_all();
        var ptr = ex.wasm_alloc(bytes.length);
        new Uint8Array(ex.memory.buffer, ptr, bytes.length).set(bytes);
        if (!ex[loadName](ptr, bytes.length)) throw new Error('模型加载失败: ' + modelUrl);
        return ex;
      });
      job.catch(function () { engines.delete(key); });
      engines.set(key, job);
    }
    return engines.get(key);
  }
  function load(urls) {
    if (!urls || !urls.tts_wasm || !urls.g2p_wasm || !urls.tts_model || !urls.g2p_model) {
      return Promise.reject(new Error('TTS 资源地址不完整'));
    }
    var a = getEngine(engineKey('tts', urls.tts_wasm, urls.tts_model), urls.tts_wasm, urls.tts_model, 'tts_load');
    var b = getEngine(engineKey('g2p', urls.g2p_wasm, urls.g2p_model), urls.g2p_wasm, urls.g2p_model, 'g2p_load');
    return Promise.all([a, b]);
  }
  /** Drop all cached WASM instances (used when active pack changes / update / uninstall). */
  function clear() { engines.clear(); }
  /** Drop cached WASM instances matching the given asset URLs (revision-specific URLs). */
  function dispose(urls) {
    if (!urls) { clear(); return; }
    if (urls.tts_wasm && urls.tts_model) engines.delete(engineKey('tts', urls.tts_wasm, urls.tts_model));
    if (urls.g2p_wasm && urls.g2p_model) engines.delete(engineKey('g2p', urls.g2p_wasm, urls.g2p_model));
  }
  function passText(ex, text) {
    ex.wasm_reset();
    var u8 = enc.encode(text), ptr = ex.wasm_alloc(u8.length + 1), mem = new Uint8Array(ex.memory.buffer);
    mem.set(u8, ptr);
    mem[ptr + u8.length] = 0;
    return ptr;
  }
  function sentences(text) { return String(text || '').match(/[^\n。！？!?]+[。！？!?]*/g) || []; }
  /** Count spoken units in raw text (CJK char = 1, latin word = 1, number group = 2) for an early length guard. */
  function speechUnits(text) {
    var s = String(text || '');
    var cjk = (s.match(/[\u3400-\u9fff\uf900-\ufaff]/g) || []).length;
    var words = (s.match(/[A-Za-z]+/g) || []).length;
    var nums = (s.match(/[0-9]+/g) || []).length * 2;
    return cjk + words + nums;
  }
  /** Split raw text into bounded G2P chunks: prefer commas/whitespace, force-cut long unpunctuated runs. */
  function textChunks(text) {
    var sents = sentences(text), out = [];
    for (var si = 0; si < sents.length; si++) {
      var chars = Array.from(String(sents[si] || '').trim());
      if (!chars.length) continue;
      var start = 0;
      while (start < chars.length) {
        if (chars.length - start <= MAX_TEXT_CHUNK) {
          var tail = chars.slice(start).join('').trim();
          if (tail) out.push(tail);
          break;
        }
        var cut = start + MAX_TEXT_CHUNK, lastBreak = -1;
        for (var i = start; i < cut; i++) if (/[\s，,、；;：:]/.test(chars[i])) lastBreak = i;
        if (lastBreak >= start + 10) cut = lastBreak + 1;
        var piece = chars.slice(start, cut).join('').trim();
        if (piece) out.push(piece);
        start = cut;
        while (start < chars.length && /\s/.test(chars[start])) start++;
      }
    }
    return out;
  }
  function speechTokenCount(s) {
    var toks = String(s || '').trim().split(/\s+/), n = 0;
    for (var i = 0; i < toks.length; i++) if (/[a-z]/i.test(toks[i])) n++;
    return n;
  }
  /** Split a pinyin sentence into <= MAX_READING_TOKENS syllable/token chunks at whitespace only (never mid-syllable). */
  function chunkReading(s) {
    var toks = String(s || '').trim().split(/\s+/).filter(Boolean), out = [], cur = [], cnt = 0;
    for (var i = 0; i < toks.length; i++) {
      if (cur.length && cnt >= MAX_READING_TOKENS) { out.push(cur.join(' ')); cur = []; cnt = 0; }
      cur.push(toks[i]);
      if (/[a-z]/i.test(toks[i])) cnt++;
    }
    if (cur.length) out.push(cur.join(' '));
    return out;
  }
  /** Sentence-aware bounded reading chunks for synthesis; works for both toReading output and direct pinyin input. */
  function readingChunks(reading) {
    var sents = sentences(reading), out = [];
    for (var i = 0; i < sents.length; i++) {
      var parts = chunkReading(sents[i]);
      for (var j = 0; j < parts.length; j++) out.push(parts[j]);
    }
    return out;
  }
  async function toReading(text, urls, alive) {
    var check = alive || function () { return true; };
    return withLock(async function () {
      if (!check()) throw cancelledError();
      if (speechUnits(text) > MAX_TEXT_UNITS_HARD) throw tooLongError();
      await load(urls);
      if (!check()) throw cancelledError();
      var ex = await engines.get(engineKey('g2p', urls.g2p_wasm, urls.g2p_model));
      if (!ex) throw new Error('TTS 拼音引擎未加载');
      var list = textChunks(text), out = [];
      for (var i = 0; i < list.length; i++) {
        if (!check()) throw cancelledError();
        var len = ex.g2p_convert(passText(ex, list[i]));
        var py = len > 0 ? dec.decode(new Uint8Array(ex.memory.buffer, ex.g2p_out_ptr(), len)).trim() : '';
        if (py) out.push(py);
        if (i + 1 < list.length) { await tick(); if (!check()) throw cancelledError(); }
      }
      if (!check()) throw cancelledError();
      return out.filter(function (s) { return /[a-z]/i.test(s); }).join('\n');
    });
  }
  var INI = [8, 28], FIN = 29, ER = 35;
  function isIni(p) { return p >= INI[0] && p <= INI[1]; }
  function isTail(ids, tones, i) { return ids[i] === ER && tones[i] === 5 && i > 0 && ids[i - 1] >= FIN; }
  function syllables(ids, tones, dur) {
    var out = [], t = 0;
    for (var i = 0; i < ids.length; i++) {
      var p = ids[i], a = t, b = t += dur[i];
      if (p < INI[0]) continue;
      var ph = { i: i, a: a, b: b, ini: isIni(p) };
      if (isIni(p) || !(i && isIni(ids[i - 1])) && !isTail(ids, tones, i)) out.push({ a: a, b: b, ph: [ph] });
      else { var s = out[out.length - 1]; s.b = b; s.ph.push(ph); }
    }
    return out;
  }
  function run(ex, py, opts) {
    opts = opts || {};
    var speed = opts.speed || 1;
    var pyText = String(py || '');
    if (pyText.length > 4096) throw tooLongError();
    var L = ex.tts_plan(passText(ex, pyText), speed);
    if (!L) return null;
    if (L > MAX_PLAN_UNITS) throw tooLongError();
    var view = function (T, k, n) { return new T(ex.memory.buffer, ex.tts_ptr(k), n); };
    var ids = view(Int32Array, 0, L).slice(), tones = view(Int32Array, 1, L).slice();
    var T = ex.tts_pitch();
    if (!T) return null;
    var dur = view(Int32Array, 2, L).slice();
    var frames = 0;
    for (var di = 0; di < dur.length; di++) frames += dur[di];
    var estSamples = frames * HOP;
    var cap = (typeof opts.maxSamples === 'number' && opts.maxSamples > 0) ? Math.min(opts.maxSamples, MAX_SAMPLES) : MAX_SAMPLES;
    // Pre-render hard budget: reject BEFORE tts_render / h,n,lf0 slices when this chunk cannot fit.
    if (estSamples > cap) throw tooLongError();
    var syl = syllables(ids, tones, dur);
    var n = ex.tts_render(opts.seed || 1);
    if (!n) return null;
    return { T: T, dur: dur, syl: syl, lf0: view(Float32Array, 3, T).slice(), h: view(Float32Array, 7, n).slice(), n: view(Float32Array, 8, n).slice() };
  }
  function mixdown(h, n, cord, air) {
    cord = cord === undefined ? 1 : cord; air = air === undefined ? 1 : air;
    var y = new Float32Array(h.length), quiet = 0.6 + 0.4 * Math.min(1, cord);
    var max = 0, lv = [], i, j;
    for (i = 0; i < y.length; i++) y[i] = h[i] * cord + n[i] * air;
    for (i = 0; i + HOP <= y.length; i += HOP) {
      var s = 0;
      for (j = i; j < i + HOP; j++) s += y[j] * y[j];
      lv.push(s / HOP);
      if (s / HOP > max) max = s / HOP;
    }
    var on = lv.filter(function (v) { return v > max * 0.01; });
    var sum = 0; for (i = 0; i < on.length; i++) sum += on[i];
    var rms = Math.sqrt(sum / Math.max(1, on.length));
    var g = rms > 1e-5 ? 0.17 * quiet / rms : 0;
    for (i = 0; i < y.length; i++) y[i] = Math.tanh(y[i] * g);
    return y;
  }
  /** v41: synthesize exactly one bounded reading chunk (<=32 syllables) under the same global serialization lock.
   * Used by the UI streaming pipeline to prefetch the next sentence while the current AudioBuffer plays. */
  function synthChunk(reading, opts, alive) {
    opts = opts || {};
    var check = alive || function () { return true; };
    return withLock(async function () {
      if (!check()) throw cancelledError();
      var text = String(reading || '').trim();
      if (!text) return null;
      if (text.length > 4096) throw tooLongError();
      if (speechTokenCount(text) > MAX_READING_TOKENS + 8) throw tooLongError();
      await load(opts.urls || opts);
      if (!check()) throw cancelledError();
      var ex = await engines.get(engineKey('tts', (opts.urls || opts).tts_wasm, (opts.urls || opts).tts_model));
      if (!ex) throw new Error('TTS 引擎未加载');
      var maxSamples = Math.min(typeof opts.maxSamples === 'number' && opts.maxSamples > 0 ? opts.maxSamples : MAX_SAMPLES, MAX_SAMPLES);
      var r = run(ex, text, { speed: opts.speed || 1, maxSamples: maxSamples, seed: opts.seed, cord: opts.cord, air: opts.air });
      if (!r) return null;
      if (!check()) throw cancelledError();
      var pcm = mixdown(r.h, r.n, opts.cord, opts.air);
      if (pcm.length > maxSamples) throw tooLongError();
      if (!check()) throw cancelledError();
      var syl = [];
      for (var k = 0; k < r.syl.length; k++) syl.push([r.syl[k].a / FPS, r.syl[k].b / FPS]);
      return { pcm: pcm, syl: syl, sampleRate: SR };
    });
  }
  /** Whole multi-sentence synthesis is serialized against all other TTS/G2P calls. */
  function say(reading, opts, alive) {
    opts = opts || {};
    var check = alive || function () { return true; };
    return withLock(async function () {
      if (!check()) throw cancelledError();
      var list = readingChunks(reading);
      var totalTokens = 0;
      for (var ti = 0; ti < list.length; ti++) totalTokens += speechTokenCount(list[ti]);
      // Early precheck for overlong direct pinyin input (no synthesis, no huge arrays).
      if (totalTokens > MAX_READING_TOTAL_TOKENS || String(reading || '').length > 30000) throw tooLongError();
      await load(opts.urls || opts);
      if (!check()) throw cancelledError();
      var ex = await engines.get(engineKey('tts', (opts.urls || opts).tts_wasm, (opts.urls || opts).tts_model));
      if (!ex) throw new Error('TTS 引擎未加载');
      var maxSamples = Math.min(typeof opts.maxSamples === 'number' && opts.maxSamples > 0 ? opts.maxSamples : MAX_SAMPLES, MAX_SAMPLES);
      var parts = [], at = 0, syl = [];
      var speed = opts.speed || 1;
      for (var si = 0; si < list.length; si++) {
        if (!check()) throw cancelledError();
        var remain = maxSamples - at;
        if (remain <= 0) throw tooLongError();
        var r = run(ex, list[si], { speed: speed, maxSamples: remain, seed: opts.seed, cord: opts.cord, air: opts.air });
        if (!r) { await tick(); if (!check()) throw cancelledError(); continue; }
        if (!check()) throw cancelledError();
        var pcm = mixdown(r.h, r.n, opts.cord, opts.air);
        if (at + pcm.length > maxSamples) throw tooLongError();
        if (!check()) throw cancelledError();
        parts.push([at, pcm]);
        for (var k = 0; k < r.syl.length; k++) syl.push([r.syl[k].a / FPS + at / SR, r.syl[k].b / FPS + at / SR]);
        at += pcm.length + GAP;
        await tick();
        if (!check()) throw cancelledError();
      }
      if (!check()) throw cancelledError();
      if (!parts.length) return null;
      var outLen = at - GAP;
      var out = new Float32Array(outLen);
      for (var i = 0; i < parts.length; i++) out.set(parts[i][1], parts[i][0]);
      if (!check()) throw cancelledError();
      return { pcm: out, syl: syl, sampleRate: SR };
    });
  }
  global.LvdouTtsEngine = { SR: SR, MAX_SYNTH_SECONDS: MAX_SYNTH_SECONDS, MAX_SAMPLES: MAX_SAMPLES, MAX_READING_TOKENS: MAX_READING_TOKENS, MAX_TEXT_CHUNK: MAX_TEXT_CHUNK, MAX_TEXT_UNITS: MAX_TEXT_UNITS, load: load, setReader: setReader, sentences: sentences, textChunks: textChunks, readingChunks: readingChunks, toReading: toReading, synthChunk: synthChunk, run: run, say: say, mixdown: mixdown, clear: clear, dispose: dispose };
})(typeof window !== 'undefined' ? window : globalThis);
