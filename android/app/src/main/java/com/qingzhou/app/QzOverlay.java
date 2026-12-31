package com.qingzhou.app;

import android.app.Activity;
import android.content.Context;
import android.content.Intent;
import android.content.SharedPreferences;
import android.graphics.Color;
import android.graphics.PixelFormat;
import android.graphics.drawable.GradientDrawable;
import android.net.Uri;
import android.os.Build;
import android.os.Handler;
import android.os.Looper;
import android.provider.Settings;
import android.util.TypedValue;
import android.view.Gravity;
import android.view.MotionEvent;
import android.view.View;
import android.view.ViewConfiguration;
import android.view.ViewGroup;
import android.view.WindowManager;
import android.webkit.GeolocationPermissions;
import android.webkit.PermissionRequest;
import android.webkit.ValueCallback;
import android.webkit.WebChromeClient;
import android.webkit.WebResourceRequest;
import android.webkit.WebSettings;
import android.webkit.WebView;
import android.webkit.WebViewClient;
import android.widget.Button;
import android.widget.LinearLayout;
import android.widget.TextView;
import android.widget.Toast;

import org.json.JSONObject;

import java.io.BufferedReader;
import java.io.File;
import java.io.FileReader;
import java.util.Locale;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;

/**
 * v35 floating chat overlay (ball + compact WebView chat panel) using the system
 * overlay window type. Requires SYSTEM_ALERT_WINDOW granted by the user; default off.
 * Chat is independent of phone-control master switch and reuses the existing core
 * loopback UI/API + current session. The overlay WebView has NO JavaScript interface,
 * never receives QzFiles, and is locked to the current core loopback origin + token.
 * The Rust core temporarily hides it before snapshots/screenshots/actions and always
 * restores it afterwards; views are also excluded from accessibility.
 */
public final class QzOverlay {
    private static final String PREFS = "qz_overlay";
    private static final String KEY_ENABLED = "enabled";
    private static final String KEY_X = "ball_x";
    private static final String KEY_Y = "ball_y";
    private static final Handler MAIN = new Handler(Looper.getMainLooper());
    private static final Object LOCK = new Object();

    private static WindowManager wm;
    private static View ballView;
    private static View panelView;
    private static WebView panelWeb;
    private static volatile boolean ballShown = false;
    private static volatile boolean panelShown = false;
    private static volatile int agentHideCount = 0;
    private static volatile boolean savedBall = false;
    private static volatile boolean savedPanel = false;
    private static int ballX = -1;
    private static int ballY = -1;
    private static int panelPort = 0;

    private QzOverlay() {}

    private static int dp(Context ctx, int v) {
        return Math.round(TypedValue.applyDimension(TypedValue.COMPLEX_UNIT_DIP, v, ctx.getResources().getDisplayMetrics()));
    }

    private static WindowManager wm(Context ctx) {
        if (wm == null) wm = (WindowManager) ctx.getApplicationContext().getSystemService(Context.WINDOW_SERVICE);
        return wm;
    }

    private static SharedPreferences prefs(Context ctx) {
        return ctx.getApplicationContext().getSharedPreferences(PREFS, Context.MODE_PRIVATE);
    }

    public static boolean hasPermission(Context ctx) {
        try { return Build.VERSION.SDK_INT >= 23 && Settings.canDrawOverlays(ctx); } catch (Throwable t) { return false; }
    }

    public static boolean isEnabled(Context ctx) {
        try { return prefs(ctx).getBoolean(KEY_ENABLED, false); } catch (Throwable t) { return false; }
    }

    public static boolean isVisible(Context ctx) { return ballShown || panelShown; }
    public static boolean isPanelOpen(Context ctx) { return panelShown; }
    public static boolean isPaused(Context ctx) { return agentHideCount > 0; }

    public static JSONObject status(Context ctx) {
        JSONObject o = new JSONObject();
        try {
            o.put("ok", true);
            o.put("permission", hasPermission(ctx));
            o.put("enabled", isEnabled(ctx));
            o.put("visible", isVisible(ctx));
            o.put("ball_visible", ballShown);
            o.put("panel_open", panelShown);
            o.put("paused", isPaused(ctx));
        } catch (Throwable ignored) {}
        return o;
    }

    public static void requestPermission(final Activity act) {
        if (act == null) return;
        try {
            Intent i = new Intent(Settings.ACTION_MANAGE_OVERLAY_PERMISSION, Uri.parse("package:" + act.getPackageName()));
            act.startActivity(i);
        } catch (Throwable t) {
            try { act.startActivity(new Intent(Settings.ACTION_MANAGE_OVERLAY_PERMISSION)); }
            catch (Throwable t2) { try { act.startActivity(new Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.parse("package:" + act.getPackageName()))); } catch (Throwable ignored) {} }
        }
    }

    public static void setEnabled(final Context ctx, final boolean on) {
        try { prefs(ctx).edit().putBoolean(KEY_ENABLED, on).apply(); } catch (Throwable ignored) {}
        MAIN.post(new Runnable() { @Override public void run() {
            if (on) {
                if (hasPermission(ctx)) showBallInternal(ctx);
                else Toast.makeText(ctx, "请先授予「显示在其他应用上层」权限", Toast.LENGTH_LONG).show();
            } else {
                disableInternal(ctx);
            }
        } });
    }

    /** Called from MainActivity.onResume: reflect preference + permission changes. */
    public static void sync(final Context ctx) {
        MAIN.post(new Runnable() { @Override public void run() {
            // v35 review: never re-show the overlay while agent hide is active; bridgeRestore
            // decrements the counter and restores the saved state explicitly.
            if (agentHideCount > 0) return;
            boolean on = isEnabled(ctx);
            boolean perm = hasPermission(ctx);
            if (on && perm) {
                if (!ballShown && !panelShown) showBallInternal(ctx);
            } else {
                removeAllInternal(ctx, false);
            }
        } });
    }

    public static void showBall(final Context ctx) {
        MAIN.post(new Runnable() { @Override public void run() { showBallInternal(ctx); } });
    }

    public static void openPanel(final Context ctx) {
        MAIN.post(new Runnable() { @Override public void run() { showPanelInternal(ctx, true); } });
    }

    public static void closePanel(final Context ctx) {
        MAIN.post(new Runnable() { @Override public void run() {
            if (isEnabled(ctx) && hasPermission(ctx)) collapseToBallInternal(ctx);
            else disableInternal(ctx);
        } });
    }

    public static void disable(final Context ctx) {
        try { prefs(ctx).edit().putBoolean(KEY_ENABLED, false).apply(); } catch (Throwable ignored) {}
        MAIN.post(new Runnable() { @Override public void run() { disableInternal(ctx); } });
    }

    private static void disableInternal(Context ctx) {
        removeAllInternal(ctx, true);
        try { prefs(ctx).edit().putBoolean(KEY_ENABLED, false).apply(); } catch (Throwable ignored) {}
    }

    private static void removeAllInternal(Context ctx, boolean destroyPanel) {
        try { if (ballView != null) wm(ctx).removeViewImmediate(ballView); } catch (Throwable ignored) {}
        try { if (panelView != null) wm(ctx).removeViewImmediate(panelView); } catch (Throwable ignored) {}
        ballShown = false;
        panelShown = false;
        if (destroyPanel) {
            try { if (panelWeb != null) { panelWeb.stopLoading(); panelWeb.destroy(); } } catch (Throwable ignored) {}
            panelWeb = null;
            panelView = null;
            ballView = null;
            agentHideCount = 0;
            savedBall = false;
            savedPanel = false;
            panelPort = 0;
        }
    }

    private static void showBallInternal(final Context ctx) {
        try {
            if (agentHideCount > 0) return;
            if (!hasPermission(ctx)) return;
            if (panelShown) { try { if (panelView != null) wm(ctx).removeViewImmediate(panelView); } catch (Throwable ignored) {} panelShown = false; }
            if (ballView == null) ballView = buildBall(ctx);
            if (ballShown && ballView != null) return;
            if (ballView == null) return;
            int w = dp(ctx, 52);
            if (ballX < 0) ballX = Math.max(0, ctx.getResources().getDisplayMetrics().widthPixels - w - dp(ctx, 6));
            if (ballY < 0) ballY = Math.max(dp(ctx, 90), ctx.getResources().getDisplayMetrics().heightPixels / 4);
            WindowManager.LayoutParams lp = new WindowManager.LayoutParams(
                    w, w, WindowManager.LayoutParams.TYPE_APPLICATION_OVERLAY,
                    WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE | WindowManager.LayoutParams.FLAG_LAYOUT_NO_LIMITS,
                    PixelFormat.TRANSLUCENT);
            lp.gravity = Gravity.TOP | Gravity.START;
            lp.x = ballX; lp.y = ballY;
            wm(ctx).addView(ballView, lp);
            ballShown = true;
        } catch (Throwable t) {
            ballShown = false;
            try { Toast.makeText(ctx, "悬浮球显示失败：" + QzAccessibilityService.safeMsg(t), Toast.LENGTH_SHORT).show(); } catch (Throwable ignored) {}
        }
    }

    private static void collapseToBallInternal(Context ctx) {
        try { if (panelWeb != null) panelWeb.onPause(); } catch (Throwable ignored) {}
        try { if (panelView != null) wm(ctx).removeViewImmediate(panelView); } catch (Throwable ignored) {}
        panelShown = false;
        showBallInternal(ctx);
    }

    private static void showPanelInternal(final Context ctx, boolean reload) {
        try {
            if (agentHideCount > 0) return;
            if (!hasPermission(ctx)) {
                try { Toast.makeText(ctx, "请先授予悬浮窗权限", Toast.LENGTH_SHORT).show(); } catch (Throwable ignored) {}
                return;
            }
            if (ballShown && ballView != null) {
                try { wm(ctx).removeViewImmediate(ballView); } catch (Throwable ignored) {}
                ballShown = false;
            }
            boolean created = false;
            if (panelView == null) { panelView = buildPanel(ctx); created = true; }
            if (panelView == null) return;
            if (panelShown) { if (reload && panelWeb != null) reloadPanel(ctx); return; }
            int sw = ctx.getResources().getDisplayMetrics().widthPixels;
            int sh = ctx.getResources().getDisplayMetrics().heightPixels;
            int w = Math.min(dp(ctx, 336), sw - dp(ctx, 16));
            int h = Math.min(dp(ctx, 470), (int) (sh * 0.72));
            int x = Math.max(dp(ctx, 8), (sw - w) / 2);
            int y = Math.max(dp(ctx, 24), dp(ctx, 66));
            WindowManager.LayoutParams lp = new WindowManager.LayoutParams(
                    w, h, WindowManager.LayoutParams.TYPE_APPLICATION_OVERLAY,
                    WindowManager.LayoutParams.FLAG_LAYOUT_IN_SCREEN,
                    PixelFormat.TRANSLUCENT);
            lp.gravity = Gravity.TOP | Gravity.START;
            lp.x = x; lp.y = y;
            lp.softInputMode = WindowManager.LayoutParams.SOFT_INPUT_ADJUST_RESIZE;
            wm(ctx).addView(panelView, lp);
            panelShown = true;
            try { if (panelWeb != null) panelWeb.onResume(); } catch (Throwable ignored) {}
            if (reload && !created && panelWeb != null) reloadPanel(ctx);
        } catch (Throwable t) {
            panelShown = false;
            try { Toast.makeText(ctx, "小窗打开失败：" + QzAccessibilityService.safeMsg(t), Toast.LENGTH_SHORT).show(); } catch (Throwable ignored) {}
        }
    }

    private static View buildBall(final Context ctx) {
        TextView b = new TextView(ctx);
        b.setText("舟");
        b.setTextColor(Color.WHITE);
        b.setTextSize(18f);
        b.setGravity(Gravity.CENTER);
        GradientDrawable gd = new GradientDrawable();
        gd.setShape(GradientDrawable.OVAL);
        gd.setColor(0xFF1F6F6A);
        b.setBackground(gd);
        b.setElevation(dp(ctx, 6));
        b.setId(R.id.qz_overlay_ball);
        try { b.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO_HIDE_DESCENDANTS); } catch (Throwable ignored) {}
        final int slop = ViewConfiguration.get(ctx).getScaledTouchSlop();
        b.setOnTouchListener(new View.OnTouchListener() {
            float downX, downY; int startX, startY; boolean moved;
            @Override public boolean onTouch(View v, MotionEvent e) {
                switch (e.getActionMasked()) {
                    case MotionEvent.ACTION_DOWN:
                        downX = e.getRawX(); downY = e.getRawY(); startX = ballX; startY = ballY; moved = false; return true;
                    case MotionEvent.ACTION_MOVE:
                        float dx = e.getRawX() - downX, dy = e.getRawY() - downY;
                        if (Math.abs(dx) > slop || Math.abs(dy) > slop) moved = true;
                        try {
                            WindowManager.LayoutParams lp = (WindowManager.LayoutParams) v.getLayoutParams();
                            if (lp != null) {
                                lp.x = Math.max(0, startX + (int) dx);
                                lp.y = Math.max(0, startY + (int) dy);
                                ballX = lp.x; ballY = lp.y;
                                wm(ctx).updateViewLayout(v, lp);
                            }
                        } catch (Throwable ignored) {}
                        return true;
                    case MotionEvent.ACTION_UP:
                        if (!moved) {
                            showPanelInternal(ctx, true);
                        } else {
                            try {
                                int sw = ctx.getResources().getDisplayMetrics().widthPixels;
                                int w = v.getWidth();
                                WindowManager.LayoutParams lp = (WindowManager.LayoutParams) v.getLayoutParams();
                                if (lp != null) {
                                    lp.x = (lp.x + w / 2 < sw / 2) ? dp(ctx, 4) : Math.max(0, sw - w - dp(ctx, 4));
                                    ballX = lp.x; ballY = lp.y;
                                    wm(ctx).updateViewLayout(v, lp);
                                }
                                prefs(ctx).edit().putInt(KEY_X, ballX).putInt(KEY_Y, ballY).apply();
                            } catch (Throwable ignored) {}
                        }
                        return true;
                }
                return false;
            }
        });
        return b;
    }

    private static View buildPanel(final Context ctx) {
        LinearLayout root = new LinearLayout(ctx);
        root.setOrientation(LinearLayout.VERTICAL);
        root.setId(R.id.qz_overlay_root);
        root.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO_HIDE_DESCENDANTS);
        GradientDrawable bg = new GradientDrawable();
        bg.setColor(0xFF111A1F);
        bg.setCornerRadius(dp(ctx, 14));
        root.setBackground(bg);
        root.setClipToOutline(true);
        LinearLayout bar = new LinearLayout(ctx);
        bar.setOrientation(LinearLayout.HORIZONTAL);
        bar.setGravity(Gravity.CENTER_VERTICAL);
        bar.setPadding(dp(ctx, 12), dp(ctx, 6), dp(ctx, 6), dp(ctx, 6));
        TextView title = new TextView(ctx);
        title.setText("轻舟小窗");
        title.setTextColor(Color.WHITE);
        title.setTextSize(13f);
        title.setSingleLine(true);
        LinearLayout.LayoutParams tlp = new LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f);
        bar.addView(title, tlp);
        Button collapse = new Button(ctx);
        collapse.setText("收起");
        collapse.setTextSize(11f);
        collapse.setAllCaps(false);
        collapse.setTextColor(0xFFE8F7EF);
        collapse.setBackgroundColor(Color.TRANSPARENT);
        collapse.setPadding(dp(ctx, 6), 0, dp(ctx, 6), 0);
        collapse.setMinWidth(0); collapse.setMinimumWidth(0);
        collapse.setOnClickListener(new View.OnClickListener() { @Override public void onClick(View v) { collapseToBallInternal(ctx); } });
        bar.addView(collapse);
        Button close = new Button(ctx);
        close.setText("关闭");
        close.setTextSize(11f);
        close.setAllCaps(false);
        close.setTextColor(0xFFFFB4A8);
        close.setBackgroundColor(Color.TRANSPARENT);
        close.setPadding(dp(ctx, 6), 0, dp(ctx, 6), 0);
        close.setMinWidth(0); close.setMinimumWidth(0);
        close.setOnClickListener(new View.OnClickListener() { @Override public void onClick(View v) { disableInternal(ctx); } });
        bar.addView(close);
        root.addView(bar, new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT));
        WebView web = new WebView(ctx);
        configureWebView(ctx, web);
        panelWeb = web;
        panelPort = 0;
        loadOverlayUrl(ctx, web);
        root.addView(web, new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, 0, 1f));
        return root;
    }

    private static void configureWebView(final Context ctx, WebView web) {
        WebSettings s = web.getSettings();
        s.setJavaScriptEnabled(true);
        s.setDomStorageEnabled(true);
        s.setDatabaseEnabled(false);
        s.setAllowFileAccess(false);
        s.setAllowContentAccess(false);
        s.setAllowFileAccessFromFileURLs(false);
        s.setAllowUniversalAccessFromFileURLs(false);
        s.setMixedContentMode(WebSettings.MIXED_CONTENT_NEVER_ALLOW);
        s.setSaveFormData(false);
        s.setGeolocationEnabled(false);
        s.setJavaScriptCanOpenWindowsAutomatically(false);
        s.setSupportMultipleWindows(false);
        s.setMediaPlaybackRequiresUserGesture(true);
        s.setSafeBrowsingEnabled(true);
        if (!MainActivity.BuildConfigCompat.isDebuggable(ctx)) WebView.setWebContentsDebuggingEnabled(false);
        // No JavaScript interface here: the overlay page cannot reach QzFiles/QzOverlay or app config.
        web.setDownloadListener(new android.webkit.DownloadListener() {
            @Override public void onDownloadStart(String url, String userAgent, String contentDisposition, String mimetype, long contentLength) {
                Toast.makeText(ctx, "小窗已禁止下载", Toast.LENGTH_SHORT).show();
            }
        });
        web.setWebViewClient(new WebViewClient() {
            @Override public boolean shouldOverrideUrlLoading(WebView view, WebResourceRequest request) {
                if (request == null || request.getUrl() == null) return true;
                return !isAllowedOverlayUrl(ctx, request.getUrl().toString());
            }
            @Override public boolean shouldOverrideUrlLoading(WebView view, String url) {
                return !isAllowedOverlayUrl(ctx, url);
            }
        });
        web.setWebChromeClient(new WebChromeClient() {
            @Override public boolean onCreateWindow(WebView view, boolean isDialog, boolean isUserGesture, android.os.Message resultMsg) { return false; }
            @Override public void onPermissionRequest(PermissionRequest request) { try { request.deny(); } catch (Throwable ignored) {} }
            @Override public void onGeolocationPermissionsShowPrompt(String origin, GeolocationPermissions.Callback callback) { if (callback != null) callback.invoke(origin, false, false); }
            @Override public boolean onShowFileChooser(WebView view, ValueCallback<Uri[]> callback, FileChooserParams params) { if (callback != null) callback.onReceiveValue(null); return false; }
        });
    }

    private static boolean isAllowedOverlayUrl(Context ctx, String url) {
        if (url == null) return false;
        if (panelPort <= 0) {
            // Allow only about:blank placeholder until announce is read.
            return "about:blank".equals(url);
        }
        String origin = "http://127.0.0.1:" + panelPort + "/";
        return url.startsWith(origin) && url.indexOf('\n') < 0 && url.indexOf('\r') < 0;
    }

    private static void reloadPanel(Context ctx) {
        if (panelWeb != null) loadOverlayUrl(ctx, panelWeb);
    }

    private static void loadOverlayUrl(Context ctx, WebView web) {
        String port = null, token = null;
        try {
            File f = new File(ctx.getFilesDir(), "announce.txt");
            if (f.exists()) {
                BufferedReader r = new BufferedReader(new FileReader(f));
                try {
                    String line;
                    while ((line = r.readLine()) != null) {
                        if (line.startsWith("QZ_PORT=")) port = line.substring(8).trim();
                        else if (line.startsWith("QZ_TOKEN=")) token = line.substring(9).trim();
                    }
                } finally { r.close(); }
            }
        } catch (Throwable ignored) {}
        int p = 0;
        try { if (port != null) p = Integer.parseInt(port); } catch (Throwable ignored) {}
        if (p > 0 && p <= 65535 && token != null && token.length() > 0 && token.matches("^[0-9a-fA-F]+$")) {
            panelPort = p;
            web.loadUrl("http://127.0.0.1:" + p + "/?token=" + token + "&overlay=1");
        } else {
            panelPort = 0;
            web.loadUrl("about:blank");
        }
    }

    /** Hide overlay for agent read/screenshot/action; thread-safe from bridge worker. */
    public static JSONObject bridgeHide(Context ctx) {
        final Context app = ctx.getApplicationContext();
        final CountDownLatch latch = new CountDownLatch(1);
        final boolean[] hidden = new boolean[]{ false };
        final boolean[] timeout = new boolean[]{ false };
        MAIN.post(new Runnable() { @Override public void run() {
            try {
                if (agentHideCount == 0) {
                    savedBall = ballShown;
                    savedPanel = panelShown;
                    if (savedBall || savedPanel) {
                        if (ballView != null) { try { wm(app).removeViewImmediate(ballView); } catch (Throwable ignored) {} }
                        if (panelView != null) { try { wm(app).removeViewImmediate(panelView); } catch (Throwable ignored) {} }
                        try { if (panelWeb != null) panelWeb.onPause(); } catch (Throwable ignored) {}
                        ballShown = false;
                        panelShown = false;
                    }
                }
                agentHideCount++;
                hidden[0] = savedBall || savedPanel;
            } finally { latch.countDown(); }
        } });
        try {
            if (!latch.await(TimeUnit.MILLISECONDS.convert(1500, TimeUnit.MILLISECONDS), TimeUnit.MILLISECONDS)) timeout[0] = true;
        } catch (InterruptedException ignored) { timeout[0] = true; }
        if (timeout[0]) return err("隐藏悬浮小窗超时");
        // Give the compositor a short moment to remove the overlay from screenshots.
        if (hidden[0]) { try { Thread.sleep(120); } catch (InterruptedException ignored) {} }
        JSONObject o = new JSONObject();
        try { o.put("ok", true); o.put("hidden", hidden[0]); } catch (Throwable ignored) {}
        return o;
    }

    /** Restore previous overlay state (ball and/or panel) after agent operation. */
    public static JSONObject bridgeRestore(Context ctx) {
        final Context app = ctx.getApplicationContext();
        final CountDownLatch latch = new CountDownLatch(1);
        final boolean[] timeout = new boolean[]{ false };
        MAIN.post(new Runnable() { @Override public void run() {
            try {
                if (agentHideCount > 0) agentHideCount--;
                if (agentHideCount == 0) {
                    boolean sb = savedBall, sp = savedPanel;
                    savedBall = false;
                    savedPanel = false;
                    if ((sb || sp) && isEnabled(app) && hasPermission(app)) {
                        if (sp) showPanelInternal(app, false);
                        else if (sb) showBallInternal(app);
                    }
                }
            } finally { latch.countDown(); }
        } });
        try {
            if (!latch.await(TimeUnit.MILLISECONDS.convert(1500, TimeUnit.MILLISECONDS), TimeUnit.MILLISECONDS)) timeout[0] = true;
        } catch (InterruptedException ignored) { timeout[0] = true; }
        if (timeout[0]) return err("恢复悬浮小窗超时");
        JSONObject o = new JSONObject();
        try { o.put("ok", true); o.put("visible", isVisible(app)); } catch (Throwable ignored) {}
        return o;
    }
    private static JSONObject err(String msg) {
        JSONObject o = new JSONObject();
        try { o.put("ok", false); o.put("error", msg); } catch (Throwable ignored) {}
        return o;
    }

}
