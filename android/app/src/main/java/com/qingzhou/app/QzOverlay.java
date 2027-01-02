package com.qingzhou.app;

import android.app.Activity;
import android.content.Context;
import android.content.Intent;
import android.content.SharedPreferences;
import android.graphics.Color;
import android.graphics.Outline;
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
import android.view.ViewOutlineProvider;
import android.view.WindowInsets;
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
import android.widget.ImageButton;
import android.widget.ImageView;
import android.widget.LinearLayout;
import android.widget.TextView;
import android.widget.Toast;

import org.json.JSONObject;

import java.io.BufferedReader;
import java.io.File;
import java.io.FileReader;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.HttpURLConnection;
import java.net.URL;
import java.nio.charset.StandardCharsets;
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
    private static final String KEY_PW = "panel_w";
    private static final String KEY_PH = "panel_h";
    private static final String KEY_PX = "panel_x";
    private static final String KEY_PY = "panel_y";
    private static final Handler MAIN = new Handler(Looper.getMainLooper());
    private static final Object LOCK = new Object();

    private static WindowManager wm;
    private static View ballView;
    private static View panelView;
    private static WebView panelWeb;
    private static volatile boolean ballShown = false;
    private static volatile boolean panelShown = false;
    private static volatile int agentHideCount = 0;
    private static volatile boolean appForeground = false;
    private static volatile boolean closingPanel = false;
    private static volatile int permissionWatchGen = 0;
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
                if (hasPermission(ctx)) {
                    // v39: enabling in the foreground does not pop a ball over the app; the ball
                    // appears automatically when the user leaves Qingzhou / another app covers it.
                    if (!appForeground && agentHideCount == 0 && !panelShown) showBallInternal(ctx);
                } else {
                    Toast.makeText(ctx, "请先授予「显示在其他应用上层」权限，授权后离开轻舟会显示悬浮球", Toast.LENGTH_LONG).show();
                }
            } else {
                disableInternal(ctx);
            }
        } });
    }

    /** Called when Qingzhou main UI comes to foreground: hide the ball (keep an open panel). */
    public static void onAppForeground(final Context ctx) {
        appForeground = true;
        permissionWatchGen++;
        MAIN.post(new Runnable() { @Override public void run() {
            if (agentHideCount > 0) return;
            if (!isEnabled(ctx) || !hasPermission(ctx)) { removeAllInternal(ctx, false); return; }
            if (panelShown) return; // user explicitly has the panel open (or pinned)
            removeBallOnlyInternal(ctx);
        } });
    }

    /** Called when Qingzhou goes to background / another app: show ONLY the ball (never auto-open panel). */
    public static void onAppBackground(final Context ctx) {
        appForeground = false;
        permissionWatchGen++;
        final int gen = permissionWatchGen;
        final Context app = ctx.getApplicationContext();
        MAIN.post(new Runnable() { @Override public void run() {
            if (gen != permissionWatchGen) return;
            if (agentHideCount > 0) return;
            if (!isEnabled(app)) return;
            if (!hasPermission(app)) {
                // v39 review: SYSTEM_ALERT_WINDOW is granted in a separate system Settings screen.
                // While the user grants it there and presses Home directly, our process gets no
                // further callback; poll briefly in the background and show the ball once granted.
                schedulePermissionWatch(app, gen);
                return;
            }
            if (panelShown) return; // keep an already-open panel; do not stack ball
            showBallInternal(app);
        } });
    }

    private static void schedulePermissionWatch(final Context ctx, final int gen) {
        final long deadline = System.currentTimeMillis() + 120000L;
        MAIN.postDelayed(new Runnable() { @Override public void run() {
            if (gen != permissionWatchGen || appForeground || agentHideCount > 0 || !isEnabled(ctx)) return;
            if (hasPermission(ctx)) {
                if (!panelShown && !ballShown) showBallInternal(ctx);
                return;
            }
            if (System.currentTimeMillis() < deadline) MAIN.postDelayed(this, 600);
        } }, 600);
    }

    private static void removeBallOnlyInternal(Context ctx) {
        try { if (ballView != null) wm(ctx).removeViewImmediate(ballView); } catch (Throwable ignored) {}
        ballShown = false;
    }

    /** Compatibility sync: reflect preference/permission and foreground state; never auto-opens panel. */
    public static void sync(final Context ctx) {
        MAIN.post(new Runnable() { @Override public void run() {
            if (agentHideCount > 0) return;
            boolean on = isEnabled(ctx);
            boolean perm = hasPermission(ctx);
            if (!on || !perm) { removeAllInternal(ctx, false); return; }
            if (panelShown) return;
            if (appForeground) removeBallOnlyInternal(ctx);
            else if (!ballShown) showBallInternal(ctx);
        } });
    }

    public static void showBall(final Context ctx) {
        MAIN.post(new Runnable() { @Override public void run() { showBallInternal(ctx); } });
    }

    public static void openPanel(final Context ctx) {
        MAIN.post(new Runnable() { @Override public void run() { if (!isEnabled(ctx)) { if (!hasPermission(ctx)) { Toast.makeText(ctx, "请先授予「显示在其他应用上层」权限", Toast.LENGTH_LONG).show(); return; } prefs(ctx).edit().putBoolean(KEY_ENABLED, true).apply(); } showPanelInternal(ctx, true); } });
    }

    /** v42 review: explicitly stop TTS in the panel WebView before hiding/pausing it (WebView.onPause alone may not block WebAudio). Safe when page is not loaded / JS helper missing; runs on the UI thread. */
    private static void stopPanelTts(final WebView w) {
        if (w == null) return;
        final Runnable r = new Runnable() { @Override public void run() {
            try {
                if (w.getUrl() == null) return;
                w.evaluateJavascript("(function(){try{if(window.qzOverlayStopTts)window.qzOverlayStopTts();else if(window.qzTtsStop)window.qzTtsStop();}catch(e){}})()", null);
            } catch (Throwable ignored) {}
        } };
        try {
            if (Looper.myLooper() == Looper.getMainLooper()) r.run(); else w.post(r);
        } catch (Throwable ignored) {}
    }

    /** v42: bring the existing Qingzhou main task to front (MainActivity is singleTask, no duplicate task), then hide the panel/ball while keeping the WebView state. */
    private static void bringMainToFront(final Context ctx) {
        MAIN.post(new Runnable() { @Override public void run() {
            try {
                Intent intent = new Intent(ctx, MainActivity.class);
                intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK | Intent.FLAG_ACTIVITY_SINGLE_TOP | Intent.FLAG_ACTIVITY_CLEAR_TOP);
                ctx.startActivity(intent);
                stopPanelTts(panelWeb);
                try { if (panelWeb != null) panelWeb.onPause(); } catch (Throwable ignored) {}
                try { if (panelView != null) wm(ctx).removeViewImmediate(panelView); } catch (Throwable ignored) {}
                panelShown = false;
                try { if (ballView != null) wm(ctx).removeViewImmediate(ballView); } catch (Throwable ignored) {}
                ballShown = false;
            } catch (Throwable t) {
                try { Toast.makeText(ctx, "回到轻舟失败：" + QzAccessibilityService.safeMsg(t), Toast.LENGTH_SHORT).show(); } catch (Throwable ignored) {}
            }
        } });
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
        permissionWatchGen++;
        removeAllInternal(ctx, true);
        try { prefs(ctx).edit().putBoolean(KEY_ENABLED, false).apply(); } catch (Throwable ignored) {}
    }

    private static void removeAllInternal(Context ctx, boolean destroyPanel) {
        stopPanelTts(panelWeb);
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
            if (panelShown) { stopPanelTts(panelWeb); try { if (panelView != null) wm(ctx).removeViewImmediate(panelView); } catch (Throwable ignored) {} panelShown = false; }
            if (ballView == null) ballView = buildBall(ctx);
            if (ballShown && ballView != null) return;
            if (ballView == null) return;
            int w = dp(ctx, 56);
            int sw = ctx.getResources().getDisplayMetrics().widthPixels;
            int sh = ctx.getResources().getDisplayMetrics().heightPixels;
            if (ballX < 0) ballX = prefs(ctx).getInt(KEY_X, Math.max(0, sw - w - dp(ctx, 6)));
            if (ballY < 0) ballY = prefs(ctx).getInt(KEY_Y, Math.max(dp(ctx, 90), sh / 4));
            ballX = Math.max(0, Math.min(ballX, Math.max(0, sw - w)));
            ballY = Math.max(0, Math.min(ballY, Math.max(0, sh - w)));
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
        stopPanelTts(panelWeb);
        try { if (panelWeb != null) panelWeb.onPause(); } catch (Throwable ignored) {}
        try { if (panelView != null) wm(ctx).removeViewImmediate(panelView); } catch (Throwable ignored) {}
        panelShown = false;
        // Keep the panel WebView alive (no reload on reopen) so messages/input/draft survive.
        // In foreground the ball stays hidden; in another app it returns to the floating ball.
        if (!appForeground && agentHideCount == 0 && isEnabled(ctx) && hasPermission(ctx)) showBallInternal(ctx);
    }

    private static void showPanelInternal(final Context ctx, boolean reload) {
        try {
            if (agentHideCount > 0) return;
            if (!hasPermission(ctx)) {
                try { Toast.makeText(ctx, "请先授予悬浮窗权限", Toast.LENGTH_SHORT).show(); } catch (Throwable ignored) {}
                return;
            }
            if (!isEnabled(ctx)) return;
            if (ballShown && ballView != null) {
                try { wm(ctx).removeViewImmediate(ballView); } catch (Throwable ignored) {}
                ballShown = false;
            }
            boolean created = false;
            if (panelView == null) { panelView = buildPanel(ctx); created = true; }
            if (panelView == null) return;
            if (panelShown) { try { if (panelWeb != null) panelWeb.onResume(); } catch (Throwable ignored) {} return; }
            int sw = ctx.getResources().getDisplayMetrics().widthPixels;
            int sh = ctx.getResources().getDisplayMetrics().heightPixels;
            int minW = dp(ctx, 220), minH = dp(ctx, 260);
            int maxW = Math.max(minW, Math.min(dp(ctx, 380), sw - dp(ctx, 16)));
            int maxH = Math.max(minH, Math.min(dp(ctx, 560), (int) (sh * 0.78)));
            int defW = Math.min(dp(ctx, 280), Math.max(dp(ctx, 220), sw - dp(ctx, 16)));
            int defH = Math.min(dp(ctx, 380), Math.max(dp(ctx, 260), (int) (sh * 0.62)));
            int w = Math.max(minW, Math.min(maxW, prefs(ctx).getInt(KEY_PW, defW)));
            int h = Math.max(minH, Math.min(maxH, prefs(ctx).getInt(KEY_PH, defH)));
            int defX = Math.max(dp(ctx, 8), (sw - w) / 2);
            int defY = Math.max(dp(ctx, 24), dp(ctx, 66));
            int x = Math.max(0, Math.min(sw - w, prefs(ctx).getInt(KEY_PX, defX)));
            int y = Math.max(0, Math.min(sh - h, prefs(ctx).getInt(KEY_PY, defY)));
            WindowManager.LayoutParams lp = new WindowManager.LayoutParams(
                    w, h, WindowManager.LayoutParams.TYPE_APPLICATION_OVERLAY,
                    WindowManager.LayoutParams.FLAG_LAYOUT_IN_SCREEN | WindowManager.LayoutParams.FLAG_NOT_TOUCH_MODAL,
                    PixelFormat.TRANSLUCENT);
            lp.gravity = Gravity.TOP | Gravity.START;
            lp.x = x; lp.y = y;
            // Panel is focusable (NO FLAG_NOT_FOCUSABLE) so WebView inputs can receive IME.
            lp.softInputMode = WindowManager.LayoutParams.SOFT_INPUT_ADJUST_RESIZE;
            lp.flags |= WindowManager.LayoutParams.FLAG_HARDWARE_ACCELERATED;
            wm(ctx).addView(panelView, lp);
            panelShown = true;
            try { if (panelWeb != null) { panelWeb.onResume(); panelWeb.setFocusable(true); panelWeb.setFocusableInTouchMode(true); } } catch (Throwable ignored) {}
            // No forced reload: existing WebView keeps draft/messages/stream state; ask UI to sync
            // shared active session and refresh after panel (re)attach.
            final WebView pw = panelWeb;
            if (pw != null) {
                pw.postDelayed(new Runnable() { @Override public void run() {
                    try { pw.evaluateJavascript("(function(){try{if(window.qzOverlayShown)window.qzOverlayShown();}catch(e){}})()", null); } catch (Throwable ignored) {}
                } }, 220);
            }
        } catch (Throwable t) {
            panelShown = false;
            try { Toast.makeText(ctx, "小窗打开失败：" + QzAccessibilityService.safeMsg(t), Toast.LENGTH_SHORT).show(); } catch (Throwable ignored) {}
        }
    }

    private static View buildBall(final Context ctx) {
        // v41: match the launcher icon exactly — no extra white circular plate/padding.
        // ic_launcher_round already carries its own dark-teal background + sail foreground
        // (adaptive icon on API 26+, circular legacy PNG below); clip adaptive layers to the
        // same circle so no square corners/white rim show on any launcher density.
        ImageView b = new ImageView(ctx);
        b.setImageResource(R.mipmap.ic_launcher_round);
        b.setScaleType(ImageView.ScaleType.CENTER_CROP);
        b.setPadding(0, 0, 0, 0);
        b.setBackground(null);
        b.setClipToOutline(true);
        b.setOutlineProvider(new ViewOutlineProvider() {
            @Override public void getOutline(View view, Outline outline) {
                outline.setOval(0, 0, view.getWidth(), view.getHeight());
            }
        });
        b.setElevation(dp(ctx, 6));
        b.setId(R.id.qz_overlay_ball);
        b.setContentDescription("轻舟悬浮球");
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
                                int sw = ctx.getResources().getDisplayMetrics().widthPixels;
                                int sh = ctx.getResources().getDisplayMetrics().heightPixels;
                                lp.x = Math.max(0, Math.min(sw - v.getWidth(), startX + (int) dx));
                                lp.y = Math.max(0, Math.min(sh - v.getHeight(), startY + (int) dy));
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
        root.setFocusable(true);
        root.setFocusableInTouchMode(true);
        // v39: listen to IME insets so the focused input stays visible above the soft keyboard.
        root.setOnApplyWindowInsetsListener(new View.OnApplyWindowInsetsListener() {
            @Override public WindowInsets onApplyWindowInsets(View v, WindowInsets insets) {
                int ime = 0;
                try {
                    if (Build.VERSION.SDK_INT >= 30) ime = insets.getInsets(WindowInsets.Type.ime()).bottom;
                    else ime = insets.getSystemWindowInsetBottom();
                } catch (Throwable ignored) {}
                try { v.setPadding(0, 0, 0, Math.max(0, ime)); } catch (Throwable ignored) {}
                return insets;
            }
        });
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
        // Drag panel by title area.
        bar.setOnTouchListener(new View.OnTouchListener() {
            float downX, downY; int startX, startY; boolean moved;
            @Override public boolean onTouch(View v, MotionEvent e) {
                switch (e.getActionMasked()) {
                    case MotionEvent.ACTION_DOWN:
                        try { WindowManager.LayoutParams lp0 = (WindowManager.LayoutParams) root.getLayoutParams(); startX = lp0 == null ? 0 : lp0.x; startY = lp0 == null ? 0 : lp0.y; } catch (Throwable ignored) {}
                        downX = e.getRawX(); downY = e.getRawY(); moved = false; return true;
                    case MotionEvent.ACTION_MOVE:
                        float dx = e.getRawX() - downX, dy = e.getRawY() - downY;
                        if (Math.abs(dx) > dp(ctx, 3) || Math.abs(dy) > dp(ctx, 3)) moved = true;
                        try {
                            WindowManager.LayoutParams lp = (WindowManager.LayoutParams) root.getLayoutParams();
                            if (lp != null) {
                                int sw = ctx.getResources().getDisplayMetrics().widthPixels, sh = ctx.getResources().getDisplayMetrics().heightPixels;
                                lp.x = Math.max(0, Math.min(Math.max(0, sw - lp.width), startX + (int) dx));
                                lp.y = Math.max(0, Math.min(Math.max(0, sh - lp.height), startY + (int) dy));
                                wm(ctx).updateViewLayout(root, lp);
                            }
                        } catch (Throwable ignored) {}
                        return true;
                    case MotionEvent.ACTION_UP:
                        if (moved) {
                            try {
                                WindowManager.LayoutParams lp = (WindowManager.LayoutParams) root.getLayoutParams();
                                if (lp != null) prefs(ctx).edit().putInt(KEY_PX, lp.x).putInt(KEY_PY, lp.y).apply();
                            } catch (Throwable ignored) {}
                        }
                        return true;
                }
                return false;
            }
        });
        ImageButton front = new ImageButton(ctx);
        front.setImageResource(R.drawable.ic_overlay_foreground);
        front.setContentDescription("回到轻舟主界面");
        try { front.setTooltipText("回到轻舟主界面"); } catch (Throwable ignored) {}
        front.setScaleType(ImageView.ScaleType.CENTER_INSIDE);
        front.setColorFilter(0xFFE8F7EF);
        front.setBackgroundColor(Color.TRANSPARENT);
        front.setPadding(dp(ctx, 7), dp(ctx, 7), dp(ctx, 7), dp(ctx, 7));
        front.setMinimumWidth(0); front.setMinimumHeight(0);
        front.setOnClickListener(new View.OnClickListener() { @Override public void onClick(View v) { bringMainToFront(ctx); } });
        bar.addView(front, new LinearLayout.LayoutParams(dp(ctx, 32), dp(ctx, 32)));
        Button resize = new Button(ctx);
        resize.setText("缩放");
        resize.setContentDescription("拖动调整小窗大小");
        resize.setTextSize(12f);
        resize.setAllCaps(false);
        resize.setTextColor(0xFFE8F7EF);
        resize.setBackgroundColor(Color.TRANSPARENT);
        resize.setPadding(dp(ctx, 6), 0, dp(ctx, 6), 0);
        resize.setMinWidth(0); resize.setMinimumWidth(0);
        resize.setOnTouchListener(new View.OnTouchListener() {
            float downX, downY; int startW, startH;
            @Override public boolean onTouch(View v, MotionEvent e) {
                switch (e.getActionMasked()) {
                    case MotionEvent.ACTION_DOWN:
                        try { WindowManager.LayoutParams lp0 = (WindowManager.LayoutParams) root.getLayoutParams(); startW = lp0 == null ? 0 : lp0.width; startH = lp0 == null ? 0 : lp0.height; } catch (Throwable ignored) {}
                        downX = e.getRawX(); downY = e.getRawY(); return true;
                    case MotionEvent.ACTION_MOVE:
                        try {
                            WindowManager.LayoutParams lp = (WindowManager.LayoutParams) root.getLayoutParams();
                            if (lp != null) {
                                int sw = ctx.getResources().getDisplayMetrics().widthPixels, sh = ctx.getResources().getDisplayMetrics().heightPixels;
                                int minW = dp(ctx, 220), minH = dp(ctx, 260);
                                int maxW = Math.max(minW, Math.min(dp(ctx, 380), sw - dp(ctx, 16)));
                                int maxH = Math.max(minH, Math.min(dp(ctx, 560), (int) (sh * 0.78)));
                                lp.width = Math.max(minW, Math.min(maxW, startW + (int) (e.getRawX() - downX)));
                                lp.height = Math.max(minH, Math.min(maxH, startH + (int) (e.getRawY() - downY)));
                                wm(ctx).updateViewLayout(root, lp);
                            }
                        } catch (Throwable ignored) {}
                        return true;
                    case MotionEvent.ACTION_UP:
                        try {
                            WindowManager.LayoutParams lp = (WindowManager.LayoutParams) root.getLayoutParams();
                            if (lp != null) prefs(ctx).edit().putInt(KEY_PW, lp.width).putInt(KEY_PH, lp.height).apply();
                        } catch (Throwable ignored) {}
                        return true;
                }
                return false;
            }
        });
        bar.addView(resize);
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
        close.setOnClickListener(new View.OnClickListener() { @Override public void onClick(View v) {
            // v39 review: wait until the core confirms phone_overlay_enabled=false before destroying
            // the WebView/panel; a fixed 180ms timer could abort a slow POST and leave core=true.
            closePanelAfterCoreConfirm(ctx);
        } });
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
        web.setFocusable(true);
        web.setFocusableInTouchMode(true);
        web.setWebViewClient(new WebViewClient() {
            @Override public void onPageFinished(WebView view, String url) {
                try { view.evaluateJavascript("(function(){try{if(window.qzOverlayShown)window.qzOverlayShown();}catch(e){}})()", null); } catch (Throwable ignored) {}
            }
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

    private static String[] readAnnounce(Context ctx) {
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
        if (p > 0 && p <= 65535 && token != null && token.length() > 0 && token.matches("^[0-9a-fA-F]+$")) return new String[]{ String.valueOf(p), token };
        return null;
    }

    private static void loadOverlayUrl(Context ctx, WebView web) {
        String[] ann = readAnnounce(ctx);
        if (ann != null) {
            panelPort = Integer.parseInt(ann[0]);
            web.loadUrl("http://127.0.0.1:" + panelPort + "/?token=" + ann[1] + "&overlay=1");
        } else {
            panelPort = 0;
            web.loadUrl("about:blank");
        }
    }

    /** v39 review: persist phone_overlay_enabled=false via the authenticated loopback API, and only
     * destroy the panel/WebView after a 2xx confirmation. On failure keep the panel and toast. */
    private static void closePanelAfterCoreConfirm(final Context ctx) {
        if (closingPanel) return;
        stopPanelTts(panelWeb);
        final Context app = ctx.getApplicationContext();
        final String[] ann = readAnnounce(app);
        if (ann == null) {
            try { Toast.makeText(app, "关闭悬浮小窗失败：核心服务未就绪，面板保留", Toast.LENGTH_SHORT).show(); } catch (Throwable ignored) {}
            return;
        }
        closingPanel = true;
        final String port = ann[0], token = ann[1];
        new Thread(new Runnable() { @Override public void run() {
            boolean ok = false;
            HttpURLConnection conn = null;
            try {
                URL u = new URL("http://127.0.0.1:" + port + "/api/config?token=" + token);
                conn = (HttpURLConnection) u.openConnection();
                conn.setConnectTimeout(2500);
                conn.setReadTimeout(5000);
                conn.setRequestMethod("POST");
                conn.setDoOutput(true);
                conn.setRequestProperty("Content-Type", "application/json");
                conn.setRequestProperty("x-qz-token", token);
                byte[] body = "{\"phone_overlay_enabled\":false}".getBytes(StandardCharsets.UTF_8);
                conn.setFixedLengthStreamingMode(body.length);
                OutputStream os = conn.getOutputStream();
                try { os.write(body); os.flush(); } finally { os.close(); }
                int code = conn.getResponseCode();
                ok = code >= 200 && code < 300;
                try { InputStream is = ok ? conn.getInputStream() : conn.getErrorStream(); if (is != null) is.close(); } catch (Throwable ignored) {}
            } catch (Throwable ignored) {
                ok = false;
            } finally {
                try { if (conn != null) conn.disconnect(); } catch (Throwable ignored) {}
            }
            final boolean success = ok;
            MAIN.post(new Runnable() { @Override public void run() {
                closingPanel = false;
                if (success) {
                    disableInternal(app);
                } else {
                    try { Toast.makeText(app, "关闭悬浮小窗失败：核心配置未保存，面板保留", Toast.LENGTH_SHORT).show(); } catch (Throwable ignored) {}
                }
            } });
        } }, "qz-overlay-close").start();
    }

    /** Hide overlay for agent read/screenshot/action; thread-safe from bridge worker. */
    public static JSONObject bridgeHide(Context ctx) {
        final Context app = ctx.getApplicationContext();
        final CountDownLatch latch = new CountDownLatch(1);
        final boolean[] hidden = new boolean[]{ false };
        final boolean[] timeout = new boolean[]{ false };
        final boolean[] hideFailed = new boolean[]{ false };
        MAIN.post(new Runnable() { @Override public void run() {
            try {
                if (agentHideCount == 0) {
                    savedBall = ballShown;
                    savedPanel = panelShown;
                    if (savedBall || savedPanel) {
                        try { if (ballView != null) wm(app).removeViewImmediate(ballView); } catch (Throwable t) { hideFailed[0] = true; }
                        try { if (panelView != null) wm(app).removeViewImmediate(panelView); } catch (Throwable t) { hideFailed[0] = true; }
                        stopPanelTts(panelWeb);
                        try { if (panelWeb != null) panelWeb.onPause(); } catch (Throwable ignored) {}
                        if (!hideFailed[0]) { ballShown = false; panelShown = false; }
                    }
                }
                if (!hideFailed[0]) agentHideCount++;
                hidden[0] = savedBall || savedPanel;
            } finally { latch.countDown(); }
        } });
        try {
            if (!latch.await(TimeUnit.MILLISECONDS.convert(1500, TimeUnit.MILLISECONDS), TimeUnit.MILLISECONDS)) timeout[0] = true;
        } catch (InterruptedException ignored) { timeout[0] = true; }
        if (timeout[0]) return err("隐藏悬浮小窗超时");
        if (hideFailed[0]) return err("隐藏悬浮小窗失败（窗口移除异常），已中止本次手机操作");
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
