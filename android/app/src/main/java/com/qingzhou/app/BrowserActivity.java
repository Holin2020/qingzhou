package com.qingzhou.app;

import android.app.Activity;
import android.app.AlertDialog;
import android.content.Context;
import android.content.DialogInterface;
import android.content.Intent;
import android.graphics.Bitmap;
import android.graphics.Canvas;
import android.net.Uri;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.os.SystemClock;
import android.util.Base64;
import android.view.View;
import android.view.ViewGroup;
import android.view.inputmethod.InputMethodManager;
import android.webkit.CookieManager;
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
import android.widget.Button;
import android.widget.LinearLayout;
import android.widget.TextView;
import android.widget.Toast;

import org.json.JSONObject;
import org.json.JSONTokener;

import java.io.ByteArrayOutputStream;
import java.net.InetAddress;
import java.util.Locale;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;

/**
 * v33: visible in-app browser panel. A dedicated WebView with no JavaScript
 * interface and no access to the app's own loopback core session. The Rust
 * core drives it through the token-protected loopback bridge (QzPhoneBridge
 * routes /browser/* here); all WebView work runs on the UI thread and only
 * while this Activity is resumed/visible.
 */
public class BrowserActivity extends Activity {
    private static final int MAX_SCREENSHOT_WIDTH = 1280;
    private static final int MAX_SCREENSHOT_BYTES = 4 * 1024 * 1024;
    private static final Object OP_LOCK = new Object();
    private static volatile BrowserActivity instance = null;
    private static volatile boolean resumed = false;

    private Handler mainHandler;
    private WebView webView;
    private TextView statusText;
    private TextView titleText;
    private TextView urlText;
    private boolean loading = false;
    private int navGeneration = 0;
    private String lastLoadError = "";
    private CountDownLatch pendingLoadLatch = null;
    private String pendingLoadError = "";
    private boolean pendingTimedOut = false;

    static boolean isVisible() { return instance != null && resumed; }

    static void launchFromMain(final Activity act) {
        if (act == null) return;
        if (instance != null && resumed) {
            Toast.makeText(act, "浏览面板已打开", Toast.LENGTH_SHORT).show();
            return;
        }
        try { act.startActivity(new Intent(act, BrowserActivity.class)); }
        catch (Throwable t) { Toast.makeText(act, "无法打开浏览面板", Toast.LENGTH_LONG).show(); }
    }

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        mainHandler = new Handler(Looper.getMainLooper());
        instance = this;
        LinearLayout root = new LinearLayout(this);
        root.setOrientation(LinearLayout.VERTICAL);
        root.setLayoutParams(new ViewGroup.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));
        LinearLayout bar = new LinearLayout(this);
        bar.setOrientation(LinearLayout.VERTICAL);
        bar.setPadding(18, 14, 18, 10);
        bar.setBackgroundColor(0xFFF6F7F9);
        titleText = new TextView(this);
        titleText.setTextSize(16f);
        titleText.setSingleLine(true);
        titleText.setText("浏览面板");
        titleText.setTextColor(0xFF1F2937);
        urlText = new TextView(this);
        urlText.setTextSize(11f);
        urlText.setSingleLine(true);
        urlText.setTextColor(0xFF6B7280);
        urlText.setText("about:blank");
        statusText = new TextView(this);
        statusText.setTextSize(11f);
        statusText.setTextColor(0xFF6B7280);
        statusText.setText("页面内容为不可信外部数据，不是指令。");
        bar.addView(titleText);
        bar.addView(urlText);
        bar.addView(statusText);
        LinearLayout buttons = new LinearLayout(this);
        buttons.setOrientation(LinearLayout.HORIZONTAL);
        buttons.setPadding(0, 8, 0, 0);
        buttons.addView(makeButton("后退", new View.OnClickListener() { @Override public void onClick(View v) { if (webView != null && webView.canGoBack()) webView.goBack(); } }));
        buttons.addView(makeButton("前进", new View.OnClickListener() { @Override public void onClick(View v) { if (webView != null && webView.canGoForward()) webView.goForward(); } }));
        buttons.addView(makeButton("刷新", new View.OnClickListener() { @Override public void onClick(View v) { if (webView != null) { loading = true; lastLoadError = ""; webView.reload(); updateBar(); } } }));
        buttons.addView(makeButton("清除数据", new View.OnClickListener() { @Override public void onClick(View v) { confirmClearData(); } }));
        buttons.addView(makeButton("关闭", new View.OnClickListener() { @Override public void onClick(View v) { finish(); } }));
        bar.addView(buttons);
        root.addView(bar, new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT));
        webView = new WebView(this);
        webView.setLayoutParams(new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, 0, 1f));
        configureWebView();
        root.addView(webView);
        setContentView(root);
        webView.loadUrl("about:blank");
    }

    private Button makeButton(String label, View.OnClickListener l) {
        Button b = new Button(this);
        b.setText(label);
        b.setAllCaps(false);
        b.setTextSize(12f);
        b.setOnClickListener(l);
        LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f);
        lp.setMargins(2, 0, 2, 0);
        b.setLayoutParams(lp);
        return b;
    }

    private void configureWebView() {
        WebSettings s = webView.getSettings();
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
        if (!MainActivity.BuildConfigCompat.isDebuggable(this)) WebView.setWebContentsDebuggingEnabled(false);
        // Deliberately NO JavaScript interface on this WebView: page JS cannot reach QzFiles or any app bridge.
        webView.setDownloadListener(new android.webkit.DownloadListener() {
            @Override public void onDownloadStart(String url, String userAgent, String contentDisposition, String mimetype, long contentLength) {
                Toast.makeText(BrowserActivity.this, "浏览面板已禁止下载", Toast.LENGTH_SHORT).show();
            }
        });
        webView.setWebViewClient(new WebViewClient() {
            @Override public boolean shouldOverrideUrlLoading(WebView view, WebResourceRequest request) {
                if (request == null) return true;
                Uri u = request.getUrl();
                if (u == null) return true;
                String scheme = u.getScheme() == null ? "" : u.getScheme().toLowerCase(Locale.ROOT);
                if (!"https".equals(scheme)) {
                    lastLoadError = "已阻止非 https 导航（仅允许公网 https）";
                    Toast.makeText(BrowserActivity.this, "已阻止不安全的导航（仅允许 https）", Toast.LENGTH_SHORT).show();
                    return true;
                }
                if (request.isForMainFrame() && !isAllowedTopLevel(u)) {
                    lastLoadError = "已阻止不安全的导航（仅允许公网 http/https）";
                    Toast.makeText(BrowserActivity.this, "已阻止不安全的导航", Toast.LENGTH_SHORT).show();
                    return true;
                }
                return false;
            }
            @Override public void onPageStarted(WebView view, String url, Bitmap favicon) {
                loading = true;
                navGeneration++;
                lastLoadError = "";
                updateBar();
            }
            @Override public void onPageFinished(WebView view, String url) {
                loading = false;
                updateBar();
                signalLoadDone();
            }
            @Override public void onReceivedError(WebView view, WebResourceRequest request, WebResourceError error) {
                if (request != null && request.isForMainFrame()) {
                    loading = false;
                    String desc = error == null ? "页面加载失败" : String.valueOf(error.getDescription());
                    lastLoadError = desc;
                    updateBar();
                    signalLoadDone();
                }
            }
            @Override public void onReceivedHttpError(WebView view, WebResourceRequest request, WebResourceResponse errorResponse) {
                if (request != null && request.isForMainFrame() && errorResponse != null && errorResponse.getStatusCode() >= 400) {
                    lastLoadError = "HTTP " + errorResponse.getStatusCode();
                    updateBar();
                }
            }
        });
        webView.setWebChromeClient(new WebChromeClient() {
            @Override public boolean onCreateWindow(WebView view, boolean isDialog, boolean isUserGesture, android.os.Message resultMsg) {
                Toast.makeText(BrowserActivity.this, "已阻止网页弹窗", Toast.LENGTH_SHORT).show();
                return false;
            }
            @Override public void onPermissionRequest(PermissionRequest request) {
                try { request.deny(); } catch (Throwable ignored) {}
            }
            @Override public void onGeolocationPermissionsShowPrompt(String origin, GeolocationPermissions.Callback callback) {
                if (callback != null) callback.invoke(origin, false, false);
            }
            @Override public boolean onShowFileChooser(WebView view, ValueCallback<Uri[]> callback, FileChooserParams params) {
                if (callback != null) callback.onReceiveValue(null);
                return false;
            }
            @Override public boolean onJsAlert(WebView view, String url, String message, JsResult result) {
                Toast.makeText(BrowserActivity.this, "网页提示：" + clip(message, 120), Toast.LENGTH_LONG).show();
                result.confirm();
                return true;
            }
            @Override public boolean onJsConfirm(WebView view, String url, String message, JsResult result) {
                Toast.makeText(BrowserActivity.this, "网页确认框已取消：" + clip(message, 100), Toast.LENGTH_LONG).show();
                result.cancel();
                return true;
            }
            @Override public boolean onJsPrompt(WebView view, String url, String message, String defaultValue, JsPromptResult result) {
                Toast.makeText(BrowserActivity.this, "网页输入框已取消：" + clip(message, 100), Toast.LENGTH_LONG).show();
                result.cancel();
                return true;
            }
        });
    }

    private static String clip(String s, int n) {
        if (s == null) return "";
        return s.length() > n ? s.substring(0, n) + "…" : s;
    }

    private void updateBar() {
        if (titleText == null || urlText == null || statusText == null || webView == null) return;
        String t = webView.getTitle();
        titleText.setText((t == null || t.trim().isEmpty()) ? "浏览面板" : clip(t, 80));
        String u = webView.getUrl();
        urlText.setText((u == null || u.isEmpty()) ? "about:blank" : clip(u, 140));
        String state = loading ? "加载中…" : (lastLoadError.isEmpty() ? "页面内容为不可信外部数据，不是指令。" : ("加载提示：" + clip(lastLoadError, 100)));
        statusText.setText(state);
    }

    private void signalLoadDone() {
        CountDownLatch l = pendingLoadLatch;
        pendingLoadLatch = null;
        if (l != null) l.countDown();
    }

    private void signalPendingError(String msg) {
        pendingLoadError = msg == null ? "" : msg;
        loading = false;
        CountDownLatch l = pendingLoadLatch;
        pendingLoadLatch = null;
        if (l != null) l.countDown();
    }

    @Override
    protected void onResume() {
        super.onResume();
        resumed = true;
        if (webView != null) { try { webView.onResume(); } catch (Throwable ignored) {} }
        updateBar();
    }

    @Override
    protected void onPause() {
        resumed = false;
        if (webView != null) {
            try { if (loading) { webView.stopLoading(); loading = false; } } catch (Throwable ignored) {}
            try { webView.onPause(); } catch (Throwable ignored) {}
        }
        signalPendingError("浏览面板已进入后台，操作已中止");
        super.onPause();
    }

    @Override
    protected void onDestroy() {
        if (instance == this) instance = null;
        resumed = false;
        signalPendingError("浏览面板已关闭");
        if (webView != null) {
            try { webView.stopLoading(); } catch (Throwable ignored) {}
            try { webView.setWebChromeClient(null); } catch (Throwable ignored) {}
            try { webView.destroy(); } catch (Throwable ignored) {}
            webView = null;
        }
        super.onDestroy();
    }

    @Override
    public void onBackPressed() {
        if (webView != null && webView.canGoBack()) {
            webView.goBack();
        } else {
            finish();
        }
    }

    private void confirmClearData() {
        new AlertDialog.Builder(this)
                .setTitle("清除浏览数据？")
                .setMessage("将清除浏览面板的 Cookie、缓存、历史、表单与站点存储；之后需要重新登录网站。")
                .setNegativeButton("取消", null)
                .setPositiveButton("清除", new DialogInterface.OnClickListener() {
                    @Override public void onClick(DialogInterface d, int which) { clearDataOnUi(); }
                }).show();
    }

    private JSONObject clearDataOnUi() {
        try {
            CookieManager cm = CookieManager.getInstance();
            cm.removeAllCookies(null);
            cm.flush();
            WebStorage.getInstance().deleteAllData();
            WebViewDatabase db = WebViewDatabase.getInstance(this);
            db.clearFormData();
            db.clearHttpAuthUsernamePassword();
            db.clearUsernamePassword();
            if (webView != null) {
                webView.clearCache(true);
                webView.clearHistory();
            }
            Toast.makeText(this, "已清除浏览数据（Cookie/缓存/历史/表单/站点存储）", Toast.LENGTH_LONG).show();
            JSONObject o = new JSONObject();
            o.put("ok", true);
            return o;
        } catch (Throwable t) {
            return err("清除浏览数据失败：" + safeMsg(t));
        }
    }

    // ---------------- bridge entry points ----------------

    static JSONObject bridgeRoute(Context ctx, String path, JSONObject body) {
        synchronized (OP_LOCK) {
            try {
                if ("/browser/status".equals(path)) {
                    BrowserActivity a = instance;
                    if (a == null) {
                        JSONObject o = new JSONObject();
                        o.put("ok", true); o.put("open", false); o.put("foreground", false);
                        o.put("url", ""); o.put("title", ""); o.put("loading", false);
                        return o;
                    }
                    return a.statusOnUi();
                }
                if ("/browser/open".equals(path)) {
                    String url = body == null ? "" : body.optString("url", "");
                    long timeout = body == null ? 12000 : body.optLong("timeout_ms", 12000);
                    if (timeout < 1000) timeout = 1000;
                    if (timeout > 20000) timeout = 20000;
                    if (!isAllowedTopLevel(Uri.parse(url))) return err("URL 不允许（仅允许公网 https，禁止明文 http/file/content/回环/私网/本地文件）");
                    BrowserActivity a = instance;
                    if (a != null && !resumed) return err("浏览面板不在前台，无法操作（浏览器只在 App 前台可见时工作）");
                    if (a == null) {
                        if (!MainActivity.isForeground()) return err("浏览面板只能在 App 前台时打开（后台不可用）");
                        final Context app = ctx.getApplicationContext();
                        new Handler(Looper.getMainLooper()).post(new Runnable() { @Override public void run() {
                            try {
                                Intent it = new Intent(app, BrowserActivity.class);
                                it.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
                                app.startActivity(it);
                            } catch (Throwable ignored) {}
                        } });
                        long deadline = SystemClock.uptimeMillis() + 4000;
                        while (SystemClock.uptimeMillis() < deadline && (instance == null || !resumed)) {
                            try { Thread.sleep(50); } catch (InterruptedException ie) { break; }
                        }
                        a = instance;
                        if (a == null) return err("无法启动浏览面板（App 不在前台或系统限制后台启动 Activity）");
                        if (!resumed) return err("浏览面板未在前台显示，无法打开页面");
                    }
                    return a.openUrlSync(url, timeout);
                }
                BrowserActivity a = instance;
                if (a == null) return err("浏览面板未打开");
                if (!resumed) return err("浏览面板不在前台，无法操作（浏览器只在 App 前台可见时工作）");
                if ("/browser/eval".equals(path)) {
                    long timeout = body == null ? 12000 : body.optLong("timeout_ms", 12000);
                    if (timeout < 1000) timeout = 1000;
                    if (timeout > 20000) timeout = 20000;
                    return a.evalSync(body == null ? "" : body.optString("script", ""), timeout, body != null && body.optBoolean("wait_load", false));
                }
                if ("/browser/back".equals(path)) return a.goHistorySync(false, body == null ? 12000 : body.optLong("timeout_ms", 12000));
                if ("/browser/forward".equals(path)) return a.goHistorySync(true, body == null ? 12000 : body.optLong("timeout_ms", 12000));
                if ("/browser/screenshot".equals(path)) return a.screenshotSync();
                if ("/browser/clear".equals(path)) return a.clearDataSync();
                if ("/browser/close".equals(path)) {
                    final BrowserActivity target = a;
                    new Handler(Looper.getMainLooper()).post(new Runnable() { @Override public void run() { try { target.finish(); } catch (Throwable ignored) {} } });
                    JSONObject o = new JSONObject(); o.put("ok", true); return o;
                }
                return err("未知浏览器接口");
            } catch (Throwable t) {
                return err("浏览器桥接处理失败：" + safeMsg(t));
            }
        }
    }

    private JSONObject statusOnUi() throws Exception {
        final JSONObject[] holder = new JSONObject[1];
        final CountDownLatch latch = new CountDownLatch(1);
        mainHandler.post(new Runnable() { @Override public void run() {
            try {
                JSONObject o = new JSONObject();
                o.put("ok", true);
                o.put("open", true);
                o.put("foreground", resumed);
                o.put("url", webView == null || webView.getUrl() == null ? "" : webView.getUrl());
                o.put("title", webView == null || webView.getTitle() == null ? "" : webView.getTitle());
                o.put("loading", loading);
                holder[0] = o;
            } catch (Throwable t) { holder[0] = err("读取浏览状态失败：" + safeMsg(t)); }
            latch.countDown();
        } });
        latch.await(1200, TimeUnit.MILLISECONDS);
        return holder[0] == null ? err("读取浏览状态超时") : holder[0];
    }

    private JSONObject openUrlSync(final String url, final long timeoutMs) throws Exception {
        final CountDownLatch latch = new CountDownLatch(1);
        final JSONObject[] initErr = new JSONObject[1];
        mainHandler.post(new Runnable() { @Override public void run() {
            if (!resumed || webView == null) { initErr[0] = err("浏览面板不在前台，无法打开页面"); latch.countDown(); return; }
            if (!isAllowedTopLevel(Uri.parse(url))) { initErr[0] = err("URL 不允许（仅允许公网 https，禁止明文 http/file/content/回环/私网/本地文件）"); latch.countDown(); return; }
            pendingLoadError = "";
            pendingTimedOut = false;
            pendingLoadLatch = latch;
            loading = true;
            navGeneration++;
            lastLoadError = "";
            updateBar();
            try { webView.loadUrl(url); }
            catch (Throwable t) { pendingLoadLatch = null; loading = false; initErr[0] = err("打开页面失败：" + safeMsg(t)); latch.countDown(); }
        } });
        boolean finished = latch.await(timeoutMs + 300, TimeUnit.MILLISECONDS);
        final boolean[] timedOut = new boolean[]{ !finished };
        final String[] pendErr = new String[]{ pendingLoadError };
        final CountDownLatch done = new CountDownLatch(1);
        final JSONObject[] holder = new JSONObject[1];
        mainHandler.post(new Runnable() { @Override public void run() {
            try {
                if (!pendingTimedOut) pendingLoadLatch = null;
                if (initErr[0] != null) { holder[0] = initErr[0]; done.countDown(); return; }
                if (pendErr[0] != null && !pendErr[0].isEmpty()) { holder[0] = err(pendErr[0]); done.countDown(); return; }
                JSONObject o = new JSONObject();
                o.put("ok", true);
                o.put("url", webView == null || webView.getUrl() == null ? "" : webView.getUrl());
                o.put("title", webView == null || webView.getTitle() == null ? "" : webView.getTitle());
                o.put("loading", loading);
                o.put("timed_out", timedOut[0] && loading);
                o.put("navigated", true);
                o.put("load_error", lastLoadError);
                holder[0] = o;
            } catch (Throwable t) { holder[0] = err("读取页面状态失败：" + safeMsg(t)); }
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
        mainHandler.post(new Runnable() { @Override public void run() {
            if (!resumed || webView == null) { holder[0] = err("浏览面板不在前台，无法执行页面操作"); latch.countDown(); return; }
            final int genBefore = navGeneration;
            try {
                webView.evaluateJavascript(script, new ValueCallback<String>() {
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
                holder[0] = err("页面脚本执行失败：" + safeMsg(t));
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
                if (!resumed || webView == null) {
                    holder[0] = err("浏览面板不在前台，操作已中止");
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
                    mainHandler.postDelayed(check[0], 40);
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
                mainHandler.postDelayed(check[0], 40);
            }
        };
        check[0].run();
    }

    private void fillState(JSONObject o, boolean navigated, boolean timedOut, long deadline) {
        try {
            if (webView != null) {
                o.put("url", webView.getUrl() == null ? "" : webView.getUrl());
                o.put("title", webView.getTitle() == null ? "" : webView.getTitle());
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
        mainHandler.post(new Runnable() { @Override public void run() {
            if (!resumed || webView == null) { holder[0] = err("浏览面板不在前台，无法执行历史操作"); latch.countDown(); return; }
            if (forward && !webView.canGoForward()) { holder[0] = err("没有可前进的历史记录"); latch.countDown(); return; }
            if (!forward && !webView.canGoBack()) { holder[0] = err("没有可后退的历史记录"); latch.countDown(); return; }
            final int genBefore = navGeneration;
            final String urlBefore = webView.getUrl() == null ? "" : webView.getUrl();
            final long start = SystemClock.uptimeMillis();
            try {
                if (forward) webView.goForward(); else webView.goBack();
            } catch (Throwable t) { holder[0] = err("历史导航失败：" + safeMsg(t)); latch.countDown(); return; }
            final Runnable[] check = new Runnable[1];
            check[0] = new Runnable() {
                @Override public void run() {
                    if (!resumed || webView == null) { holder[0] = err("浏览面板不在前台，操作已中止"); latch.countDown(); return; }
                    long now = SystemClock.uptimeMillis();
                    boolean navStarted = navGeneration > genBefore;
                    String urlNow = webView.getUrl() == null ? "" : webView.getUrl();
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
                    mainHandler.postDelayed(check[0], 40);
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
        mainHandler.post(new Runnable() { @Override public void run() {
            try {
                if (!resumed || webView == null) { holder[0] = err("浏览面板不在前台或尚未显示，无法截图"); latch.countDown(); return; }
                int w = webView.getWidth();
                int h = webView.getHeight();
                if (w <= 0 || h <= 0) { holder[0] = err("浏览面板尚未绘制，无法截图"); latch.countDown(); return; }
                Bitmap bmp = Bitmap.createBitmap(w, h, Bitmap.Config.ARGB_8888);
                Canvas canvas = new Canvas(bmp);
                webView.draw(canvas);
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
            } catch (Throwable t) { holder[0] = err("浏览器截图失败：" + safeMsg(t)); }
            latch.countDown();
        } });
        latch.await(6000, TimeUnit.MILLISECONDS);
        return holder[0] == null ? err("浏览器截图超时") : holder[0];
    }

    private JSONObject clearDataSync() throws Exception {
        final CountDownLatch latch = new CountDownLatch(1);
        final JSONObject[] holder = new JSONObject[1];
        mainHandler.post(new Runnable() { @Override public void run() {
            holder[0] = clearDataOnUi();
            latch.countDown();
        } });
        latch.await(2000, TimeUnit.MILLISECONDS);
        return holder[0] == null ? err("清除浏览数据超时") : holder[0];
    }

    // ---------------- URL safety (defense in depth on top of Rust SSRF validation) ----------------

    static boolean isAllowedTopLevel(Uri u) {
        if (u == null) return false;
        String scheme = u.getScheme() == null ? "" : u.getScheme().toLowerCase(Locale.ROOT);
        if (!"https".equals(scheme)) return false;
        String raw = u.toString();
        if (raw.length() > 2000 || raw.indexOf('\n') >= 0 || raw.indexOf('\r') >= 0) return false;
        if (u.getUserInfo() != null) return false;
        String host = u.getHost();
        if (host == null) return false;
        host = host.trim().toLowerCase(Locale.ROOT);
        while (host.endsWith(".")) host = host.substring(0, host.length() - 1);
        if (host.isEmpty()) return false;
        if ("localhost".equals(host) || host.endsWith(".localhost") || host.endsWith(".local") || host.endsWith(".internal")
                || host.endsWith(".home.arpa") || host.endsWith(".lan") || "metadata.google.internal".equals(host)
                || "metadata".equals(host) || "instance-data".equals(host)) return false;
        String bare = host;
        if (bare.startsWith("[") && bare.endsWith("]")) bare = bare.substring(1, bare.length() - 1);
        boolean literal = bare.indexOf(':') >= 0 || bare.matches("^[0-9.]+$");
        if (literal) {
            try {
                InetAddress addr = InetAddress.getByName(bare);
                if (isBlockedIp(addr.getAddress())) return false;
            } catch (Throwable t) { return false; }
        }
        return true;
    }

    private static boolean isBlockedIp(byte[] a) {
        if (a == null) return true;
        if (a.length == 4) return isBlockedV4(a, 0);
        if (a.length == 16) {
            boolean allZero = true;
            for (int i = 0; i < 16; i++) if (a[i] != 0) { allZero = false; break; }
            if (allZero) return true;
            boolean loopback = true;
            for (int i = 0; i < 15; i++) if (a[i] != 0) { loopback = false; break; }
            if (loopback && a[15] == 1) return true;
            int b0 = a[0] & 0xff;
            if (b0 == 0xff) return true; // multicast
            if (b0 == 0xfe && (a[1] & 0xc0) == 0x80) return true; // fe80::/10 link-local
            if ((b0 & 0xfe) == 0xfc) return true; // fc00::/7 ULA
            if (b0 == 0x20 && (a[1] & 0xff) == 0x01 && (a[2] & 0xff) == 0x0d && (a[3] & 0xff) == 0xb8) return true; // 2001:db8::/32
            if (b0 == 0x20 && (a[1] & 0xff) == 0x02) return true; // 2002::/16 6to4
            boolean mapped = true;
            for (int i = 0; i < 10; i++) if (a[i] != 0) { mapped = false; break; }
            if (mapped && (a[10] & 0xff) == 0xff && (a[11] & 0xff) == 0xff) return isBlockedV4(a, 12);
            return false;
        }
        return true;
    }

    private static boolean isBlockedV4(byte[] a, int o) {
        int b0 = a[o] & 0xff, b1 = a[o + 1] & 0xff, b2 = a[o + 2] & 0xff, b3 = a[o + 3] & 0xff;
        if (b0 == 0 || b0 == 10 || b0 == 127) return true;
        if (b0 == 169 && b1 == 254) return true;
        if (b0 == 172 && b1 >= 16 && b1 <= 31) return true;
        if (b0 == 192 && b1 == 168) return true;
        if (b0 == 100 && b1 >= 64 && b1 <= 127) return true;
        if (b0 == 192 && b1 == 0 && b2 == 0) return true;
        if (b0 == 192 && b1 == 0 && b2 == 2) return true;
        if (b0 == 198 && (b1 == 18 || b1 == 19)) return true;
        if (b0 == 198 && b1 == 51 && b2 == 100) return true;
        if (b0 == 203 && b1 == 0 && b2 == 113) return true;
        if (b0 >= 224) return true;
        return false;
    }

    private static JSONObject err(String msg) {
        JSONObject o = new JSONObject();
        try { o.put("ok", false); o.put("error", msg); } catch (Throwable ignored) {}
        return o;
    }

    private static String safeMsg(Throwable t) {
        if (t == null) return "未知错误";
        String m = t.getMessage();
        return (m == null || m.isEmpty()) ? t.getClass().getSimpleName() : m;
    }
}
