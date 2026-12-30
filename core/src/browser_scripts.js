(function () {
  "use strict";
  var MAX_TEXT = 11980;
  var MAX_ELEMS = 120;
  var MAX_TEXT_PER_EL = 160;
  var MAX_VALUE = 200;
  function norm(s) { return String(s == null ? "" : s).replace(/\s+/g, " ").trim(); }
  function trunc(s, n) { s = String(s == null ? "" : s); return s.length > n ? s.slice(0, n) + "…" : s; }
  function isVisible(el) {
    try {
      if (!el || !el.isConnected) return false;
      if (el.hidden) return false;
      var st = window.getComputedStyle(el);
      if (st) {
        if (st.display === "none" || st.visibility === "hidden" || st.visibility === "collapse" || st.opacity === "0") return false;
      }
      var r = el.getBoundingClientRect();
      return r.width > 0 && r.height > 0;
    } catch (e) { return false; }
  }
  function roleOf(el) {
    var tag = el.tagName ? el.tagName.toLowerCase() : "";
    var role = (el.getAttribute("role") || "").toLowerCase();
    if (role) return role;
    if (tag === "a") return "link";
    if (tag === "button" || tag === "summary") return "button";
    if (tag === "textarea") return "textbox";
    if (tag === "select") return "combobox";
    if (tag === "input") {
      var t = (el.getAttribute("type") || "text").toLowerCase();
      if (t === "submit" || t === "button" || t === "reset" || t === "image") return "button";
      if (t === "checkbox") return "checkbox";
      if (t === "radio") return "radio";
      if (t === "search") return "searchbox";
      if (t === "hidden" || t === "file") return t;
      return "textbox";
    }
    if (el.isContentEditable) return "textbox";
    return tag || "element";
  }
  function isSensitive(el) {
    try {
      var tag = el.tagName ? el.tagName.toLowerCase() : "";
      if (tag !== "input" && tag !== "textarea" && !el.isContentEditable) return false;
      var t = (el.getAttribute("type") || "").toLowerCase();
      if (t === "password") return true;
      var ac = (el.getAttribute("autocomplete") || "").toLowerCase();
      if (ac.indexOf("password") >= 0 || ac.indexOf("one-time-code") >= 0 || ac.indexOf("cc-") >= 0) return true;
      var id = (el.getAttribute("id") || "") + " " + (el.getAttribute("name") || "") + " " + (el.getAttribute("aria-label") || "") + " " + (el.getAttribute("placeholder") || "") + " " + (el.getAttribute("title") || "") + " " + (el.getAttribute("autocomplete") || "");
      return /(password|passwd|passcode|secret|token|otp|captcha|cvv|pwd|pin|密码|口令|验证码|密钥|令牌|信用卡|安全码)([^a-z]|$)/i.test(id);
    } catch (e) { return false; }
  }
  function textOf(el, sensitive) {
    try {
      var label = el.getAttribute("aria-label") || el.getAttribute("title") || el.getAttribute("alt") || el.getAttribute("placeholder") || "";
      if (sensitive) {
        // Never read value/innerText/textContent for sensitive fields; only allow a static label.
        return label ? trunc(norm(label), MAX_TEXT_PER_EL) : "[敏感字段]";
      }
      var t = label || el.innerText || el.textContent || el.value || "";
      return trunc(norm(t), MAX_TEXT_PER_EL);
    } catch (e) { return sensitive ? "[敏感字段]" : ""; }
  }
  function valueOf(el, sensitive) {
    if (sensitive) return "[已隐藏]";
    try {
      var tag = el.tagName ? el.tagName.toLowerCase() : "";
      if (tag === "select") {
        var opts = el.selectedOptions;
        if (opts && opts.length) {
          var a = [];
          for (var i = 0; i < opts.length; i++) a.push(norm(opts[i].textContent));
          return trunc(a.join(", "), MAX_VALUE);
        }
        return "";
      }
      if (el.isContentEditable) return trunc(norm(el.innerText || el.textContent || ""), MAX_VALUE);
      if (tag === "input" || tag === "textarea") {
        var t = (el.getAttribute("type") || "").toLowerCase();
        if (t === "checkbox" || t === "radio") return el.checked ? "checked" : "unchecked";
        return trunc(String(el.value == null ? "" : el.value), MAX_VALUE);
      }
      return "";
    } catch (e) { return ""; }
  }
  function editableOf(el) {
    try {
      var tag = el.tagName ? el.tagName.toLowerCase() : "";
      if (el.isContentEditable) return true;
      if (tag === "textarea" || tag === "select") return true;
      if (tag === "input") {
        var t = (el.getAttribute("type") || "text").toLowerCase();
        return ["text", "search", "email", "url", "tel", "password", "number", "date", "datetime-local", "month", "time", "week", ""].indexOf(t) >= 0;
      }
      return false;
    } catch (e) { return false; }
  }
  function collectVisibleText(node, out) {
    if (!node) return;
    if (node.nodeType === 3) {
      var t = norm(node.nodeValue || "");
      if (t) out.push(t);
      return;
    }
    if (node.nodeType !== 1) return;
    var tag = node.tagName ? node.tagName.toLowerCase() : "";
    if (tag === "script" || tag === "style" || tag === "noscript" || tag === "template" || tag === "svg" || tag === "canvas") return;
    if (isSensitive(node)) return;
    try {
      if (node.hidden) return;
      var st = window.getComputedStyle(node);
      if (st && (st.display === "none" || st.visibility === "hidden" || st.visibility === "collapse" || st.opacity === "0")) return;
    } catch (e) {}
    if (tag === "input") return;
    for (var c = node.firstChild; c; c = c.nextSibling) collectVisibleText(c, out);
  }
  function pageText() {
    var out = [];
    try { if (document.body) collectVisibleText(document.body, out); } catch (e) {}
    return norm(out.join(" "));
  }
  function findRef(ref) {
    try {
      var all = document.querySelectorAll("[data-qz-ref]");
      for (var i = 0; i < all.length; i++) {
        if (all[i].getAttribute("data-qz-ref") === ref) return all[i];
      }
    } catch (e) {}
    return null;
  }
  var QZ = {};
  QZ.snapshot = function (nonce) {
    try {
      nonce = String(nonce || "x");
      var old = document.querySelectorAll("[data-qz-ref]");
      for (var j = 0; j < old.length; j++) { try { old[j].removeAttribute("data-qz-ref"); } catch (e0) {} }
      var selector = "a[href],button,input,select,textarea,summary,[role],[onclick],[tabindex],[contenteditable=''],[contenteditable='true'],[contenteditable='plaintext-only']";
      var nodes = document.querySelectorAll(selector);
      var els = [];
      var seen = [];
      for (var i = 0; i < nodes.length && els.length < MAX_ELEMS; i++) {
        var el = nodes[i];
        if (seen.indexOf(el) >= 0) continue;
        if (!isVisible(el)) continue;
        if (el.disabled === true || el.getAttribute("aria-disabled") === "true") continue;
        var tag = el.tagName ? el.tagName.toLowerCase() : "";
        var type = tag === "input" ? (el.getAttribute("type") || "text").toLowerCase() : "";
        if (tag === "input" && (type === "hidden" || type === "file")) continue;
        if (tag === "a" && !el.getAttribute("href")) continue;
        var ref = "r" + (els.length + 1) + "-" + nonce;
        el.setAttribute("data-qz-ref", ref);
        var sens = isSensitive(el);
        els.push({
          ref: ref,
          role: roleOf(el),
          tag: tag,
          text: textOf(el, sens),
          type: type,
          value: valueOf(el, sens),
          placeholder: trunc(norm(el.getAttribute("placeholder") || ""), 120),
          sensitive: !!sens,
          editable: editableOf(el)
        });
        seen.push(el);
      }
      var bodyText = pageText();
      var textTrunc = bodyText.length > MAX_TEXT;
      var text = textTrunc ? bodyText.slice(0, MAX_TEXT) + "…（文本已截断）" : bodyText;
      var truncatedEls = nodes.length > MAX_ELEMS || (els.length >= MAX_ELEMS && nodes.length > seen.length);
      return JSON.stringify({
        ok: true,
        url: String(location.href),
        title: trunc(document.title || "", 300),
        text: text,
        text_truncated: textTrunc,
        elements_truncated: truncatedEls,
        element_count: els.length,
        elements: els
      });
    } catch (e) { return JSON.stringify({ ok: false, error: String(e && e.message || e) }); }
  };
  QZ.click = function (ref) {
    try {
      var el = findRef(String(ref || ""));
      if (!el || !el.isConnected || !isVisible(el)) return JSON.stringify({ ok: false, stale: true, error: "陈旧 ref，请重新 browser_snapshot" });
      try { el.scrollIntoView({ block: "center", inline: "center" }); } catch (e) {}
      try { el.focus({ preventScroll: true }); } catch (e2) {}
      var info = { role: roleOf(el), tag: (el.tagName || "").toLowerCase(), text: textOf(el, isSensitive(el)) };
      try { el.click(); } catch (e3) { return JSON.stringify({ ok: false, error: "点击失败：" + String(e3 && e3.message || e3) }); }
      return JSON.stringify({ ok: true, clicked: info });
    } catch (e) { return JSON.stringify({ ok: false, error: String(e && e.message || e) }); }
  };
  QZ.type = function (ref, text, submit) {
    try {
      var el = findRef(String(ref || ""));
      if (!el || !el.isConnected || !isVisible(el)) return JSON.stringify({ ok: false, stale: true, error: "陈旧 ref，请重新 browser_snapshot" });
      var tag = (el.tagName || "").toLowerCase();
      if (!editableOf(el)) return JSON.stringify({ ok: false, error: "目标元素不可编辑：" + tag });
      text = String(text == null ? "" : text);
      try { el.scrollIntoView({ block: "center", inline: "center" }); el.focus({ preventScroll: true }); } catch (e) {}
      if (el.isContentEditable) {
        el.textContent = text;
        try { el.dispatchEvent(new InputEvent("input", { bubbles: true, inputType: "insertText", data: text })); }
        catch (e2) { el.dispatchEvent(new Event("input", { bubbles: true })); }
        el.dispatchEvent(new Event("change", { bubbles: true }));
      } else if (tag === "select") {
        var found = false;
        for (var i = 0; i < el.options.length; i++) {
          var o = el.options[i];
          if (o.value === text || norm(o.textContent) === norm(text) || norm(o.textContent).indexOf(norm(text)) >= 0) {
            el.selectedIndex = i;
            found = true;
            break;
          }
        }
        if (!found) return JSON.stringify({ ok: false, error: "select 中未找到匹配选项" });
        el.dispatchEvent(new Event("input", { bubbles: true }));
        el.dispatchEvent(new Event("change", { bubbles: true }));
      } else {
        var proto = tag === "textarea" ? window.HTMLTextAreaElement.prototype : window.HTMLInputElement.prototype;
        var desc = Object.getOwnPropertyDescriptor(proto, "value");
        try { if (desc && desc.set) desc.set.call(el, text); else el.value = text; }
        catch (e3) { el.value = text; }
        el.dispatchEvent(new Event("input", { bubbles: true }));
        el.dispatchEvent(new Event("change", { bubbles: true }));
      }
      var submitted = false;
      if (submit === true) {
        var form = el.form || (el.closest ? el.closest("form") : null);
        if (form) {
          try {
            if (typeof form.requestSubmit === "function") { form.requestSubmit(); submitted = true; }
            else { form.submit(); submitted = true; }
          } catch (e4) { try { form.submit(); submitted = true; } catch (e5) {} }
        }
        if (!submitted) {
          try {
            el.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", code: "Enter", keyCode: 13, which: 13, bubbles: true }));
            el.dispatchEvent(new KeyboardEvent("keyup", { key: "Enter", code: "Enter", keyCode: 13, which: 13, bubbles: true }));
            submitted = true;
          } catch (e6) {}
        }
      }
      return JSON.stringify({ ok: true, typed: true, submitted: submitted, role: roleOf(el), tag: tag });
    } catch (e) { return JSON.stringify({ ok: false, error: String(e && e.message || e) }); }
  };
  QZ.scroll = function (dir, amount) {
    try {
      dir = String(dir || "down").toLowerCase();
      amount = Number(amount);
      if (!isFinite(amount) || amount <= 0) amount = 600;
      var w = window;
      var dx = 0, dy = 0;
      if (dir === "up") dy = -amount;
      else if (dir === "down") dy = amount;
      else if (dir === "left") dx = -amount;
      else if (dir === "right") dx = amount;
      else if (dir === "top") { w.scrollTo(w.scrollX || 0, 0); }
      else if (dir === "bottom") { w.scrollTo(w.scrollX || 0, Math.max(document.documentElement ? document.documentElement.scrollHeight : 0, document.body ? document.body.scrollHeight : 0)); }
      else return JSON.stringify({ ok: false, error: "dir 只能是 up/down/left/right/top/bottom" });
      if (dir !== "top" && dir !== "bottom") w.scrollBy(dx, dy);
      var docH = Math.max(document.documentElement ? document.documentElement.scrollHeight : 0, document.body ? document.body.scrollHeight : 0);
      return JSON.stringify({ ok: true, x: Math.round(w.scrollX || 0), y: Math.round(w.scrollY || 0), innerHeight: Math.round(w.innerHeight || 0), scrollHeight: Math.round(docH) });
    } catch (e) { return JSON.stringify({ ok: false, error: String(e && e.message || e) }); }
  };
  window.__qzBrowser = QZ;
  return "ok";
})()
