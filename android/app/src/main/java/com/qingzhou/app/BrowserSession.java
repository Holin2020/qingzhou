package com.qingzhou.app;

import android.app.Activity;
import android.content.Context;
import android.graphics.Bitmap;
import android.graphics.Canvas;
import android.net.Uri;
import android.os.Handler;
import android.os.Looper;
import android.os.SystemClock;
import android.util.Base64;
import android.view.ViewGroup;
import android.webkit.CookieManager;
import android.webkit.DownloadListener;
import android.webkit.GeolocationPermissions;
import android.webkit.JsPromptResult;
import android.webkit.JsResult;
import android.webkit.PermissionRequest;
import android.webkit.ValueCallback;
import android.webkit.WebChromeClient;
import android.webkit.WebResourceError;
import android.webkit.WebResourceRequest;
import android.webkit.WebResourceResponse;
import android.webkit.WebSettings;
import android.webkit.WebStorage;
import android.webkit.WebView;
import android.webkit.WebViewClient;
import android.webkit.WebViewDatabase;
import android.widget.Toast;

import org.json.JSONArray;
import org.json.JSONObject;
import org.json.JSONTokener;

import java.io.ByteArrayOutputStream;
import java.net.URLEncoder;
import java.util.Locale;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;

/**
 * v36: process-wide browser session decoupled from BrowserActivity. A foreground
 * keep-alive service + notification keeps the WebView and state alive when the
 * user leaves the activity / switches apps; DOM snapshot/click/type/scroll/history
 * keep working in background, while screenshot requires the panel to be visible.
 * Security settings from v33 remain: https-only public top-level navigation, no JS
 * interface, no QzFiles/token/config exposure to external pages, file/content off,
 * mixed content never, popups/downloads handled via controlled DownloadManager only.
 */
public final class BrowserSession {
    private static final Object OP_LOCK = new Object();
    private static volatile BrowserSession instance = null;
    private static final int MAX_SCREENSHOT_WIDTH = 1280;
    private static final int MAX_SCREENSHOT_BYTES = 4 * 1024 * 1024;
    private static final int MAX_ADDRESS_CHARS = 2000;

    final Context app;
    final Handler main;
    volatile WebView web;
    volatile BrowserActivity ui = null;
    volatile boolean uiResumed = false;
    volatile boolean loading = false;
    volatile int navGeneration = 0;
    volatile String lastLoadError = "";
    volatile int progress = 0;
    volatile String currentUrl = "about:blank";
    volatile String currentTitle = "";

    private CountDownLatch pendingLoadLatch = null;
    private String pendingLoadError = "";

    private BrowserSession(Context app) {
        this.app = app.getApplicationContext();
        this.main = new Handler(Looper.getMainLooper());
    }

    static BrowserSession get() { return instance; }
    static String currentUrlForNotification() { BrowserSession s = instance; return s == null ? "" : s.currentUrl; }
    static String currentTitleForNotification() { BrowserSession s = instance; return s == null ? "" : s.currentTitle; }
    boolean isUiResumed() { return ui != null && uiResumed; }
    boolean isLoading() { return loading; }
    boolean canGoBackUi() { return web != null && web.canGoBack(); }
    boolean canGoForwardUi() { return web != null && web.canGoForward(); }

    static BrowserSession ensure(Context ctx) throws Exception {
        if (Looper.myLooper() == Looper.getMainLooper()) return createOnUi(ctx);
        final Context app = ctx.getApplicationContext();
        final CountDownLatch latch = new CountDownLatch(1);
        final BrowserSession[] holder = new BrowserSession[1];
        final Exception[] err = new Exception[1];
        new Handler(Looper.getMainLooper()).post(new Runnable() { @Override public void run() {
            try { holder[0] = createOnUi(app); } catch (Throwable t) { err[0] = new Exception(QzAccessibilityService.safeMsg(t)); }
            latch.countDown();
        } });
        if (!latch.await(3000, TimeUnit.MILLISECONDS)) throw new Exception("创建浏览器会话超时");
        if (err[0] != null) throw err[0];
        if (holder[0] == null) throw new Exception("无法创建浏览器会话");
        return holder[0];
    }

    private static BrowserSession createOnUi(Context ctx) throws Exception {
        BrowserSession s = instance;
        if (s != null && s.web != null) return s;
        s = new BrowserSession(ctx);
        s.configure();
        instance = s;
        BrowserForegroundService.start(s.app);
        return s;
    }

    private void configure() throws Exception {
        WebView w = new WebView(app);
        web = w;
        WebSettings s = w.getSettings();
        s.setJavaScriptEnabled(true);
        s.setDomStorageEnabled(true);
        s.setDatabaseEnabled(false);
        s.setAllowFileAccess(false);
        s.setAllowContentAccess(false);
        s.setAllowFileAccessFromFileURLs(false);
        s.setAllowUniversalAccessFromFileURLs(false);
        s.setBlockNetworkLoads(false);
        s.setMixedContentMode(WebSettings.MIXED_CONTENT_NEVER_ALLOW);
        s.setSaveFormData(false);
        s.setGeolocationEnabled(false);
        s.setJavaScriptCanOpenWindowsAutomatically(false);
        s.setSupportMultipleWindows(false);
        s.setMediaPlaybackRequiresUserGesture(true);
        s.setSafeBrowsingEnabled(true);
        if (!MainActivity.BuildConfigCompat.isDebuggable(app)) WebView.setWebContentsDebuggingEnabled(false);
        // Deliberately NO JavaScript interface on the external browser WebView.
        w.setDownloadListener(new DownloadListener() {
            @Override public void onDownloadStart(String url, String userAgent, String contentDisposition, String mimetype, long contentLength) {
                JSONObject r = QzDownload.start(app, url, userAgent, contentDisposition, mimetype, contentLength);
                boolean ok = r.optBoolean("ok", false);
                String msg = r.optString(ok ? "message" : "error", ok ? "已开始下载" : "下载失败");
                try { Toast.makeText(app, msg, Toast.LENGTH_LONG).show(); } catch (Throwable ignored) {}
                if (!ok) {
                    lastLoadError = msg;
                    notifyUi();
                }
            }
        });
        w.setWebViewClient(new WebViewClient() {
            @Override public boolean shouldOverrideUrlLoading(WebView view, WebResourceRequest request) {
                if (request == null || request.getUrl() == null) return true;
                Uri u = request.getUrl();
                String scheme = u.getScheme() == null ? "" : u.getScheme().toLowerCase(Locale.ROOT);
                if (!"https".equals(scheme)) {
                    blocked("仅允许公网 https 链接（已阻止非 https 导航）");
                    return true;
                }
                if (request.isForMainFrame() && !BrowserActivity.isAllowedTopLevel(u)) {
                    blocked("网址不允许（仅允许公网 https，禁止回环/私网/本地域名/凭据）");
                    return true;
                }
                return false;
            }
            @Override public void onPageStarted(WebView view, String url, Bitmap favicon) {
                loading = true;
                navGeneration++;
                lastLoadError = "";
                if (url != null) currentUrl = url;
                progress = Math.max(progress, 5);
                notifyUi();
                BrowserForegroundService.update(app, currentTitle, currentUrl);
            }
            @Override public void onPageFinished(WebView view, String url) {
                loading = false;
                progress = 100;
                if (url != null) currentUrl = url;
                String t = web == null ? "" : web.getTitle();
                currentTitle = t == null ? "" : t;
                if (BrowserActivity.isAllowedTopLevel(Uri.parse(currentUrl))) {
                    BrowserHistory.record(app, currentUrl, currentTitle);
                }
                notifyUi();
                BrowserForegroundService.update(app, currentTitle, currentUrl);
                signalLoadDone();
            }
            @Override public void onReceivedError(WebView view, WebResourceRequest request, WebResourceError error) {
                if (request != null && request.isForMainFrame()) {
                    loading = false;
                    String desc = error == null ? "页面加载失败" : String.valueOf(error.getDescription());
                    lastLoadError = desc;
                    notifyUi();
                    signalLoadDone();
                }
            }
            @Override public void onReceivedHttpError(WebView view, WebResourceRequest request, WebResourceResponse errorResponse) {
                if (request != null && request.isForMainFrame() && errorResponse != null && errorResponse.getStatusCode() >= 400) {
                    lastLoadError = "HTTP " + errorResponse.getStatusCode();
                    notifyUi();
                }
            }
        });
        w.setWebChromeClient(new WebChromeClient() {
            @Override public boolean onCreateWindow(WebView view, boolean isDialog, boolean isUserGesture, android.os.Message resultMsg) {
                Toast.makeText(app, "已阻止网页弹窗", Toast.LENGTH_SHORT).show();
                return false;
            }
            @Override public void onPermissionRequest(PermissionRequest request) { try { request.deny(); } catch (Throwable ignored) {} }
            @Override public void onGeolocationPermissionsShowPrompt(String origin, GeolocationPermissions.Callback callback) { if (callback != null) callback.invoke(origin, false, false); }
            @Override public boolean onShowFileChooser(WebView view, ValueCallback<Uri[]> callback, FileChooserParams params) { if (callback != null) callback.onReceiveValue(null); return false; }
            @Override public void onProgressChanged(WebView view, int newProgress) { progress = Math.max(0, Math.min(100, newProgress)); notifyUi(); }
            @Override public boolean onJsAlert(WebView view, String url, String message, JsResult result) { Toast.makeText(app, "网页提示：" + clip(message, 120), Toast.LENGTH_LONG).show(); result.confirm(); return true; }
            @Override public boolean onJsConfirm(WebView view, String url, String message, JsResult result) { Toast.makeText(app, "网页确认框已取消：" + clip(message, 100), Toast.LENGTH_LONG).show(); result.cancel(); return true; }
            @Override public boolean onJsPrompt(WebView view, String url, String message, String defaultValue, JsPromptResult result) { Toast.makeText(app, "网页输入框已取消：" + clip(message, 100), Toast.LENGTH_LONG).show(); result.cancel(); return true; }
        });
    }

    private void blocked(String msg) {
        lastLoadError = msg;
        try { Toast.makeText(app, msg, Toast.LENGTH_LONG).show(); } catch (Throwable ignored) {}
        notifyUi();
    }

    private static String clip(String s, int n) {
        if (s == null) return "";
        return s.length() > n ? s.substring(0, n) + "…" : s;
    }

    private void notifyUi() {
        final BrowserActivity a = ui;
        if (a == null) return;
        try {
            if (Looper.myLooper() == Looper.getMainLooper()) {
                a.updateFromSession(currentTitle, currentUrl, loading, progress, lastLoadError, web != null && web.canGoBack(), web != null && web.canGoForward());
            } else {
                main.post(new Runnable() { @Override public void run() { a.updateFromSession(currentTitle, currentUrl, loading, progress, lastLoadError, web != null && web.canGoBack(), web != null && web.canGoForward()); } });
            }
        } catch (Throwable ignored) {}
    }

    private void signalLoadDone() {
        CountDownLatch l = pendingLoadLatch;
        pendingLoadLatch = null;
        if (l != null) l.countDown();
    }

    // ---------------- Activity attach/detach ----------------

    void attach(BrowserActivity activity, ViewGroup container) {
        if (Looper.myLooper() != Looper.getMainLooper()) {
            main.post(new Runnable() { @Override public void run() { attach(activity, container); } });
            return;
        }
        try {
            ui = activity;
            uiResumed = true;
            WebView w = web;
            if (w != null) {
                if (w.getParent() instanceof ViewGroup) { try { ((ViewGroup) w.getParent()).removeView(w); } catch (Throwable ignored) {} }
                if (container != null) { container.removeAllViews(); container.addView(w, new ViewGroup.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT)); }
            }
            updateNotification();
            notifyUi();
        } catch (Throwable ignored) {}
    }

    void detach(BrowserActivity activity, ViewGroup container) {
        if (Looper.myLooper() != Looper.getMainLooper()) {
            final BrowserActivity a = activity; final ViewGroup c = container;
            main.post(new Runnable() { @Override public void run() { detach(a, c); } });
            return;
        }
        if (ui == activity) { ui = null; uiResumed = false; }
        try {
            WebView w = web;
            if (w != null && w.getParent() instanceof ViewGroup) { ((ViewGroup) w.getParent()).removeView(w); }
            if (container != null) container.removeAllViews();
        } catch (Throwable ignored) {}
    }

    void onUiResume(BrowserActivity activity) {
        ui = activity;
        uiResumed = true;
        if (web != null && (currentUrl == null || currentUrl.isEmpty() || "about:blank".equals(currentUrl)) && !loading) {
            restoreLastIfAny(activity);
        }
        notifyUi();
    }

    void onUiPause(BrowserActivity activity) {
        if (ui == activity) uiResumed = false;
    }

    private void restoreLastIfAny(BrowserActivity activity) {
        try {
            JSONObject last = BrowserHistory.last(app);
            if (last == null) return;
            String url = last.optString("url", "");
            String title = last.optString("title", "");
            if (url.isEmpty() || !BrowserActivity.isAllowedTopLevel(Uri.parse(url))) return;
            lastLoadError = "";
            currentUrl = url;
            loading = true;
            navGeneration++;
            web.loadUrl(url);
            Toast.makeText(activity, "已恢复上次浏览：" + (title.isEmpty() ? Uri.parse(url).getHost() : title), Toast.LENGTH_LONG).show();
            notifyUi();
            updateNotification();
        } catch (Throwable ignored) {}
    }

    private void updateNotification() {
        BrowserForegroundService.update(app, currentTitle, currentUrl);
    }

    boolean loadFromUi(String url) {
        if (Looper.myLooper() != Looper.getMainLooper()) {
            main.post(new Runnable() { @Override public void run() { loadFromUi(url); } });
            return true;
        }
        if (web == null) return false;
        if (!BrowserActivity.isAllowedTopLevel(Uri.parse(url))) {
            blocked("网址不允许（仅允许公网 https，禁止回环/私网/本地域名/凭据）");
            return false;
        }
        lastLoadError = "";
        loading = true;
        navGeneration++;
        currentUrl = url;
        progress = 5;
        web.loadUrl(url);
        notifyUi();
        updateNotification();
        return true;
    }

    void reloadFromUi() {
        if (web == null) return;
        lastLoadError = "";
        loading = true;
        web.reload();
        notifyUi();
    }

    void stopLoadingFromUi() {
        if (web == null) return;
        try { web.stopLoading(); } catch (Throwable ignored) {}
        loading = false;
        notifyUi();
    }

    boolean goBackFromUi() {
        if (web == null || !web.canGoBack()) return false;
        web.goBack();
        return true;
    }

    boolean goForwardFromUi() {
        if (web == null || !web.canGoForward()) return false;
        web.goForward();
        return true;
    }

    static String normalizeAddressInput(String raw) {
        String s = raw == null ? "" : raw.trim();
        if (s.isEmpty()) throw new IllegalArgumentException("请输入网址或搜索词");
        if (s.length() > MAX_ADDRESS_CHARS) throw new IllegalArgumentException("网址过长（上限 2000 字符）");
        String url;
        String low = s.toLowerCase(Locale.ROOT);
        if (low.startsWith("http://")) throw new IllegalArgumentException("仅允许公网 https（已拒绝明文 http）");
        if (s.contains("://")) {
            if (!low.startsWith("https://")) throw new IllegalArgumentException("仅允许公网 https 网址");
            url = s;
        } else if (s.contains(" ") || !looksLikeHost(s)) {
            try { url = "https://www.bing.com/search?q=" + URLEncoder.encode(s, "UTF-8"); }
            catch (Throwable t) { throw new IllegalArgumentException("无法生成搜索网址"); }
        } else {
            url = "https://" + s;
        }
        if (url.length() > MAX_ADDRESS_CHARS) throw new IllegalArgumentException("网址过长（上限 2000 字符）");
        if (!BrowserActivity.isAllowedTopLevel(Uri.parse(url))) throw new IllegalArgumentException("网址不允许：仅允许公网 https（禁止回环/私网/本地域名/凭据）");
        return url;
    }

    private static boolean looksLikeHost(String s) {
        if (s == null || s.isEmpty()) return false;
        if (s.contains("/") || s.contains(":")) return true;
        return s.indexOf('.') > 0 && !s.contains(" ");
    }

    // ---------------- bridge operations ----------------

    static JSONObject bridgeRoute(Context ctx, String path, JSONObject body) {
        synchronized (OP_LOCK) {
            try {
                if ("/browser/status".equals(path)) {
                    BrowserSession s = instance;
                    if (s == null || s.web == null) {
                        JSONObject o = new JSONObject();
                        o.put("ok", true); o.put("open", false); o.put("foreground", false);
                        o.put("url", ""); o.put("title", ""); o.put("loading", false);
                        return o;
                    }
                    return s.statusOnUi();
                }
                if ("/browser/open".equals(path)) {
                    String url = body == null ? "" : body.optString("url", "");
                    long timeout = body == null ? 12000 : body.optLong("timeout_ms", 12000);
                    if (timeout < 1000) timeout = 1000;
                    if (timeout > 20000) timeout = 20000;
                    if (url == null || url.trim().isEmpty() || !BrowserActivity.isAllowedTopLevel(Uri.parse(url))) return err("URL 不允许（仅允许公网 https，禁止明文 http/file/content/回环/私网/本地文件）");
                    BrowserSession s = instance;
                    boolean newlyCreated = false;
                    if (s == null || s.web == null) {
                        if (!MainActivity.isForeground()) {
                            return err("浏览面板只能在 App 前台时打开（当前没有浏览器会话；已有后台浏览器会话时会继续在后台工作）");
                        }
                        s = ensure(ctx);
                        newlyCreated = true;
                    }
                    JSONObject opened = s.openUrlSync(url, timeout);
                    if (opened.optBoolean("ok", false) && newlyCreated && s.ui == null) {
                        Activity act = MainActivity.getCurrentActivity();
                        if (act != null) {
                            try { act.startActivity(new android.content.Intent(act, BrowserActivity.class)); }
                            catch (Throwable ignored) {}
                        }
                    }
                    return opened;
                }
                BrowserSession s = instance;
                if (s == null || s.web == null) return err("浏览面板未打开");
                if ("/browser/eval".equals(path)) {
                    long timeout = body == null ? 12000 : body.optLong("timeout_ms", 12000);
                    if (timeout < 1000) timeout = 1000;
                    if (timeout > 20000) timeout = 20000;
                    return s.evalSync(body == null ? "" : body.optString("script", ""), timeout, body != null && body.optBoolean("wait_load", false));
                }
                if ("/browser/back".equals(path)) return s.goHistorySync(false, body == null ? 12000 : body.optLong("timeout_ms", 12000));
                if ("/browser/forward".equals(path)) return s.goHistorySync(true, body == null ? 12000 : body.optLong("timeout_ms", 12000));
                if ("/browser/screenshot".equals(path)) return s.screenshotSync();
                if ("/browser/clear".equals(path)) return s.clearDataSync();
                if ("/browser/close".equals(path)) {
                    destroySync(ctx);
                    JSONObject o = new JSONObject(); o.put("ok", true); return o;
                }
                return err("未知浏览器接口");
            } catch (Throwable t) {
                return err("浏览器桥接处理失败：" + QzAccessibilityService.safeMsg(t));
            }
        }
    }

    private JSONObject statusOnUi() throws Exception {
        final JSONObject[] holder = new JSONObject[1];
        final CountDownLatch latch = new CountDownLatch(1);
        main.post(new Runnable() { @Override public void run() {
            try {
                JSONObject o = new JSONObject();
                o.put("ok", true);
                o.put("open", true);
                o.put("foreground", ui != null && uiResumed);
                o.put("url", currentUrl == null ? "" : currentUrl);
                o.put("title", currentTitle == null ? "" : currentTitle);
                o.put("loading", loading);
                holder[0] = o;
            } catch (Throwable t) { holder[0] = err("读取浏览状态失败：" + QzAccessibilityService.safeMsg(t)); }
            latch.countDown();
        } });
        latch.await(1200, TimeUnit.MILLISECONDS);
        return holder[0] == null ? err("读取浏览状态超时") : holder[0];
    }

    private JSONObject openUrlSync(final String url, final long timeoutMs) throws Exception {
        final CountDownLatch latch = new CountDownLatch(1);
        final JSONObject[] initErr = new JSONObject[1];
        main.post(new Runnable() { @Override public void run() {
            if (web == null) { initErr[0] = err("浏览器会话不可用"); latch.countDown(); return; }
            if (!BrowserActivity.isAllowedTopLevel(Uri.parse(url))) { initErr[0] = err("URL 不允许（仅允许公网 https，禁止明文 http/file/content/回环/私网/本地文件）"); latch.countDown(); return; }
            pendingLoadError = "";
            pendingLoadLatch = latch;
            loading = true;
            navGeneration++;
            lastLoadError = "";
            currentUrl = url;
            progress = 5;
            notifyUi();
            updateNotification();
            try { web.loadUrl(url); }
            catch (Throwable t) { pendingLoadLatch = null; loading = false; initErr[0] = err("打开页面失败：" + QzAccessibilityService.safeMsg(t)); latch.countDown(); }
        } });
        boolean finished = latch.await(timeoutMs + 300, TimeUnit.MILLISECONDS);
        final boolean timedOut = !finished;
        final String pendErr = pendingLoadError;
        final CountDownLatch done = new CountDownLatch(1);
        final JSONObject[] holder = new JSONObject[1];
        main.post(new Runnable() { @Override public void run() {
            try {
                if (pendingLoadLatch != null) pendingLoadLatch = null;
                if (initErr[0] != null) { holder[0] = initErr[0]; done.countDown(); return; }
                if (pendErr != null && !pendErr.isEmpty()) { holder[0] = err(pendErr); done.countDown(); return; }
                JSONObject o = new JSONObject();
                o.put("ok", true);
                o.put("url", currentUrl == null ? "" : currentUrl);
                o.put("title", currentTitle == null ? "" : currentTitle);
                o.put("loading", loading);
                o.put("timed_out", timedOut && loading);
                o.put("navigated", true);
                o.put("load_error", lastLoadError == null ? "" : lastLoadError);
                holder[0] = o;
            } catch (Throwable t) { holder[0] = err("读取页面状态失败：" + QzAccessibilityService.safeMsg(t)); }
            done.countDown();
        } });
        done.await(1500, TimeUnit.MILLISECONDS);
        if (initErr[0] != null) return initErr[0];
        if (holder[0] == null) return err("打开页面后读取状态超时");
        return holder[0];
    }

    private JSONObject evalSync(final String script, final long timeoutMs, final boolean waitLoad) throws Exception {
        final CountDownLatch latch = new CountDownLatch(1);
        final JSONObject[] holder = new JSONObject[1];
        final long deadline = SystemClock.uptimeMillis() + timeoutMs;
        main.post(new Runnable() { @Override public void run() {
            if (web == null) { holder[0] = err("浏览器会话不可用"); latch.countDown(); return; }
            final int genBefore = navGeneration;
            try {
                web.evaluateJavascript(script, new ValueCallback<String>() {
                    @Override public void onReceiveValue(String value) {
                        JSONObject res = parseJsResult(value);
                        if (res == null) res = err("页面脚本返回无效结果");
                        if (!waitLoad || !res.optBoolean("ok", false)) {
                            fillState(res, false, false, deadline);
                            holder[0] = res;
                            latch.countDown();
                            return;
                        }
                        waitLoadAfterAction(res, genBefore, deadline, SystemClock.uptimeMillis(), holder, latch);
                    }
                });
            } catch (Throwable t) {
                holder[0] = err("页面脚本执行失败：" + QzAccessibilityService.safeMsg(t));
                latch.countDown();
            }
        } });
        latch.await(timeoutMs + 500, TimeUnit.MILLISECONDS);
        return holder[0] == null ? err("页面操作超时") : holder[0];
    }

    private void waitLoadAfterAction(final JSONObject actionRes, final int genBefore, final long deadline, final long actionStart, final JSONObject[] holder, final CountDownLatch latch) {
        final Runnable[] check = new Runnable[1];
        check[0] = new Runnable() {
            @Override public void run() {
                if (web == null) {
                    holder[0] = err("浏览器会话不可用");
                    latch.countDown();
                    return;
                }
                boolean isLoading = loading;
                boolean navStarted = navGeneration > genBefore;
                long now = SystemClock.uptimeMillis();
                if (isLoading) {
                    if (now >= deadline) {
                        fillState(actionRes, navStarted, true, deadline);
                        holder[0] = actionRes;
                        latch.countDown();
                        return;
                    }
                    main.postDelayed(check[0], 40);
                    return;
                }
                if (navStarted) {
                    fillState(actionRes, true, false, deadline);
                    holder[0] = actionRes;
                    latch.countDown();
                    return;
                }
                if (now - actionStart >= 250 || now >= deadline) {
                    fillState(actionRes, false, false, deadline);
                    holder[0] = actionRes;
                    latch.countDown();
                    return;
                }
                main.postDelayed(check[0], 40);
            }
        };
        check[0].run();
    }

    private void fillState(JSONObject o, boolean navigated, boolean timedOut, long deadline) {
        try {
            if (web != null) {
                o.put("url", currentUrl == null ? "" : currentUrl);
                o.put("title", currentTitle == null ? "" : currentTitle);
            }
            o.put("loading", loading);
            o.put("navigated", navigated);
            o.put("timed_out", timedOut && loading);
            o.put("load_error", lastLoadError == null ? "" : lastLoadError);
        } catch (Throwable ignored) {}
    }

    private static JSONObject parseJsResult(String value) {
        if (value == null) return null;
        try {
            Object parsed = new JSONTokener(value).nextValue();
            if (parsed instanceof JSONObject) return (JSONObject) parsed;
            if (parsed instanceof String) {
                String inner = ((String) parsed).trim();
                if (inner.isEmpty() || "null".equals(inner)) return null;
                return new JSONObject(inner);
            }
            if (parsed == null || parsed == JSONObject.NULL) return null;
        } catch (Throwable ignored) {}
        return null;
    }

    private JSONObject goHistorySync(final boolean forward, final long timeoutMs) throws Exception {
        final CountDownLatch latch = new CountDownLatch(1);
        final JSONObject[] holder = new JSONObject[1];
        final long deadline = SystemClock.uptimeMillis() + Math.max(1000, Math.min(20000, timeoutMs));
        main.post(new Runnable() { @Override public void run() {
            if (web == null) { holder[0] = err("浏览器会话不可用"); latch.countDown(); return; }
            if (forward && !web.canGoForward()) { holder[0] = err("没有可前进的历史记录"); latch.countDown(); return; }
            if (!forward && !web.canGoBack()) { holder[0] = err("没有可后退的历史记录"); latch.countDown(); return; }
            final int genBefore = navGeneration;
            final String urlBefore = currentUrl == null ? "" : currentUrl;
            final long start = SystemClock.uptimeMillis();
            try { if (forward) web.goForward(); else web.goBack(); }
            catch (Throwable t) { holder[0] = err("历史导航失败：" + QzAccessibilityService.safeMsg(t)); latch.countDown(); return; }
            final Runnable[] check = new Runnable[1];
            check[0] = new Runnable() {
                @Override public void run() {
                    if (web == null) { holder[0] = err("浏览器会话不可用"); latch.countDown(); return; }
                    long now = SystemClock.uptimeMillis();
                    boolean navStarted = navGeneration > genBefore;
                    String urlNow = currentUrl == null ? "" : currentUrl;
                    boolean changed = navStarted || !urlNow.equals(urlBefore);
                    if (changed && !loading) {
                        JSONObject o = new JSONObject();
                        try { o.put("ok", true); o.put("navigated", true); } catch (Throwable ignored) {}
                        fillState(o, true, false, deadline);
                        holder[0] = o; latch.countDown(); return;
                    }
                    if (loading && now >= deadline) {
                        JSONObject o = new JSONObject();
                        try { o.put("ok", true); } catch (Throwable ignored) {}
                        fillState(o, changed, true, deadline);
                        holder[0] = o; latch.countDown(); return;
                    }
                    if (!loading && !changed && (now - start >= 700 || now >= deadline)) {
                        JSONObject o = new JSONObject();
                        try { o.put("ok", true); o.put("navigated", false); } catch (Throwable ignored) {}
                        fillState(o, false, false, deadline);
                        holder[0] = o; latch.countDown(); return;
                    }
                    if (now >= deadline) {
                        JSONObject o = new JSONObject();
                        try { o.put("ok", true); } catch (Throwable ignored) {}
                        fillState(o, changed, true, deadline);
                        holder[0] = o; latch.countDown(); return;
                    }
                    main.postDelayed(check[0], 40);
                }
            };
            check[0].run();
        } });
        latch.await(Math.max(1000, Math.min(20000, timeoutMs)) + 800, TimeUnit.MILLISECONDS);
        return holder[0] == null ? err("历史导航超时") : holder[0];
    }

    private JSONObject screenshotSync() throws Exception {
        final CountDownLatch latch = new CountDownLatch(1);
        final JSONObject[] holder = new JSONObject[1];
        main.post(new Runnable() { @Override public void run() {
            try {
                if (ui == null || !uiResumed || web == null || web.getParent() == null || !web.isAttachedToWindow() || web.getWidth() <= 0 || web.getHeight() <= 0) {
                    holder[0] = err("浏览面板不在前台显示，无法截图（后台保活仅支持快照/点击/输入/滚动/历史；请回到浏览面板后再截图）");
                    latch.countDown();
                    return;
                }
                int w = web.getWidth();
                int h = web.getHeight();
                Bitmap bmp = Bitmap.createBitmap(w, h, Bitmap.Config.ARGB_8888);
                Canvas canvas = new Canvas(bmp);
                web.draw(canvas);
                boolean anyOpaque = false;
                boolean anyBlack = false;
                int stepX = Math.max(1, w / 20);
                int stepY = Math.max(1, h / 20);
                outer:
                for (int y = 0; y < h; y += stepY) {
                    for (int x = 0; x < w; x += stepX) {
                        int px = bmp.getPixel(x, y);
                        int alpha = (px >>> 24) & 0xff;
                        int rgb = px & 0x00FFFFFF;
                        if (alpha > 0) anyOpaque = true;
                        if (rgb != 0) { anyBlack = false; }
                        if (anyOpaque && !anyBlack) break outer;
                    }
                }
                // treat fully transparent or fully black sampled image as invalid/background-limited
                boolean allBlack = true;
                boolean allTransparent = true;
                for (int y = 0; y < h; y += stepY) {
                    for (int x = 0; x < w; x += stepX) {
                        int px = bmp.getPixel(x, y);
                        if ((px & 0x00FFFFFF) != 0) allBlack = false;
                        if (((px >>> 24) & 0xff) != 0) allTransparent = false;
                        if (!allBlack && !allTransparent) break;
                    }
                    if (!allBlack && !allTransparent) break;
                }
                if (allBlack || allTransparent) {
                    bmp.recycle();
                    holder[0] = err("浏览器截图内容为空或全黑（可能后台/系统限制或页面受保护），未保存截图");
                    latch.countDown();
                    return;
                }
                int outW = w, outH = h;
                if (w > MAX_SCREENSHOT_WIDTH) {
                    outW = MAX_SCREENSHOT_WIDTH;
                    outH = Math.max(1, (int) Math.round(h * (MAX_SCREENSHOT_WIDTH / (double) w)));
                    Bitmap scaled = Bitmap.createScaledBitmap(bmp, outW, outH, true);
                    bmp.recycle();
                    bmp = scaled;
                }
                byte[] bytes = null;
                double scale = 1.0;
                for (int attempt = 0; attempt < 5; attempt++) {
                    ByteArrayOutputStream bos = new ByteArrayOutputStream();
                    bmp.compress(Bitmap.CompressFormat.PNG, 100, bos);
                    bytes = bos.toByteArray();
                    if (bytes.length <= MAX_SCREENSHOT_BYTES) break;
                    scale *= 0.75;
                    int nw = Math.max(1, (int) Math.round(outW * scale));
                    int nh = Math.max(1, (int) Math.round(outH * scale));
                    Bitmap smaller = Bitmap.createScaledBitmap(bmp, nw, nh, true);
                    bmp.recycle();
                    bmp = smaller;
                    outW = nw; outH = nh;
                }
                bmp.recycle();
                if (bytes == null || bytes.length > MAX_SCREENSHOT_BYTES) { holder[0] = err("截图过大（上限 4MB）"); latch.countDown(); return; }
                JSONObject o = new JSONObject();
                o.put("ok", true);
                o.put("base64", Base64.encodeToString(bytes, Base64.NO_WRAP));
                o.put("width", outW);
                o.put("height", outH);
                holder[0] = o;
            } catch (Throwable t) { holder[0] = err("浏览器截图失败：" + QzAccessibilityService.safeMsg(t)); }
            latch.countDown();
        } });
        latch.await(6000, TimeUnit.MILLISECONDS);
        return holder[0] == null ? err("浏览器截图超时") : holder[0];
    }

    private JSONObject clearDataSync() throws Exception {
        final CountDownLatch latch = new CountDownLatch(1);
        final JSONObject[] holder = new JSONObject[1];
        main.post(new Runnable() { @Override public void run() {
            holder[0] = clearDataOnUi();
            latch.countDown();
        } });
        latch.await(2500, TimeUnit.MILLISECONDS);
        return holder[0] == null ? err("清除浏览数据超时") : holder[0];
    }

    JSONObject clearDataOnUi() {
        try {
            CookieManager cm = CookieManager.getInstance();
            cm.removeAllCookies(null);
            cm.flush();
            WebStorage.getInstance().deleteAllData();
            WebViewDatabase db = WebViewDatabase.getInstance(app);
            db.clearFormData();
            db.clearHttpAuthUsernamePassword();
            db.clearUsernamePassword();
            if (web != null) { web.clearCache(true); web.clearHistory(); }
            BrowserHistory.clear(app);
            Toast.makeText(app, "已清除浏览数据（Cookie/缓存/历史/表单/站点存储与最近浏览）", Toast.LENGTH_LONG).show();
            notifyUi();
            JSONObject o = new JSONObject(); o.put("ok", true); return o;
        } catch (Throwable t) { return err("清除浏览数据失败：" + QzAccessibilityService.safeMsg(t)); }
    }

    static void destroySync(Context ctx) throws Exception {
        if (Looper.myLooper() == Looper.getMainLooper()) { destroyInternal(ctx); return; }
        final CountDownLatch latch = new CountDownLatch(1);
        new Handler(Looper.getMainLooper()).post(new Runnable() { @Override public void run() { destroyInternal(ctx); latch.countDown(); } });
        latch.await(2000, TimeUnit.MILLISECONDS);
    }

    static void destroyFromService(Context ctx) {
        new Handler(Looper.getMainLooper()).post(new Runnable() { @Override public void run() { destroyInternal(ctx); } });
    }

    private static void destroyInternal(Context ctx) {
        BrowserSession s = instance;
        instance = null;
        if (s != null) {
            try { if (s.web != null) { s.web.stopLoading(); s.web.setWebChromeClient(null); } } catch (Throwable ignored) {}
            try { if (s.web != null && s.web.getParent() instanceof ViewGroup) ((ViewGroup) s.web.getParent()).removeView(s.web); } catch (Throwable ignored) {}
            try { if (s.web != null) s.web.destroy(); } catch (Throwable ignored) {}
            s.web = null;
            try { if (s.ui != null) s.ui.finish(); } catch (Throwable ignored) {}
            s.ui = null;
            s.uiResumed = false;
        }
        BrowserForegroundService.stop(ctx);
    }

    static void destroyFromUi() {
        if (Looper.myLooper() == Looper.getMainLooper()) destroyInternal(instance == null ? null : instance.app);
        else destroyFromService(instance == null ? null : instance.app);
    }

    private static JSONObject err(String msg) {
        JSONObject o = new JSONObject();
        try { o.put("ok", false); o.put("error", msg); } catch (Throwable ignored) {}
        return o;
    }
}
