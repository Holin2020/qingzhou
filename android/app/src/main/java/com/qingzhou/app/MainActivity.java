package com.qingzhou.app;

import android.Manifest;
import android.app.Activity;
import android.app.PictureInPictureParams;
import android.content.ClipData;
import android.content.Context;
import android.content.SharedPreferences;
import android.content.res.Configuration;
import android.util.Rational;
import android.content.ActivityNotFoundException;
import android.content.Intent;
import android.graphics.Bitmap;
import android.net.Uri;
import android.os.Build;
import android.content.pm.PackageManager;
import android.media.projection.MediaProjectionManager;
import android.os.Bundle;
import android.os.PowerManager;
import android.provider.Settings;
import android.util.Log;
import android.view.View;
import android.view.ViewGroup;
import android.webkit.MimeTypeMap;
import android.webkit.WebChromeClient;
import android.webkit.WebResourceRequest;
import android.webkit.WebResourceError;
import android.webkit.WebSettings;
import android.webkit.WebView;
import android.webkit.WebViewClient;
import android.webkit.ValueCallback;
import android.widget.TextView;
import android.widget.Toast;

import org.json.JSONObject;

import java.io.BufferedReader;
import java.io.File;
import java.io.FileReader;
import java.net.HttpURLConnection;
import java.net.URL;
import java.util.ArrayList;
import java.util.List;
import java.util.Locale;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;

/**
 * Thin shell. It does not contain any model logic, API key or signing key.
 * CoreService owns the Rust core process; this Activity starts the service, waits for
 * its loopback announce file and points a locked-down WebView at it. Back leaves the
 * activity in the background so the foreground scheduler service and core survive.
 */
public class MainActivity extends Activity {
    private static final String TAG = "Qingzhou";
    private static final int REQ_FILE = 1001;
    private static final int REQ_NOTIF_PERMISSION = 1002;
    private static final int REQ_SCREEN_CAPTURE = 1003;
    private ValueCallback<Uri[]> fileCallback;
    private WebView web;
    private String pendingSessionId = null;
    private String pendingWorkspaceId = null;
    private int mainFrameRetries = 0;
    private boolean consentDialogShowing = false;
    private static volatile MainActivity currentActivity = null;
    private static volatile boolean foreground = false;
    private static volatile boolean pipSupported = false;
    private static volatile boolean pipEnabled = false;
    private static volatile boolean pipActive = false;
    private static volatile int[] pipBounds = null;
    private static final String PIP_PREFS = "qz_pip";
    private boolean suppressPip = false;
    private int corePort = 0;
    private String coreToken = null;
    static MainActivity getCurrentActivity() { return currentActivity; }
    static boolean isForeground() { return foreground; }

    static boolean isPipSupported(Context ctx) {
        try { return Build.VERSION.SDK_INT >= 26 && ctx.getPackageManager().hasSystemFeature(PackageManager.FEATURE_PICTURE_IN_PICTURE); }
        catch (Throwable t) { return false; }
    }
    static boolean isPipEnabled() { return pipEnabled; }
    static boolean isPipActive() { return pipActive; }
    static int[] getPipBounds() { int[] b = pipBounds; return b == null ? null : b.clone(); }

    /** v37 fix: synchronously recompute PiP window bounds on the UI thread (never trust a stale cache).
     *  Used before every status/snapshot/screenshot query by the bridge; returns null when unavailable. */
    static int[] refreshPipBounds(Context ctx) {
        final MainActivity a = currentActivity;
        if (a == null) return null;
        final int[][] holder = new int[1][];
        final CountDownLatch latch = new CountDownLatch(1);
        a.runOnUiThread(new Runnable() { @Override public void run() {
            try {
                a.updatePipBounds();
                int[] b = a.pipBounds;
                holder[0] = b == null ? null : b.clone();
            } catch (Throwable ignored) {}
            finally { latch.countDown(); }
        } });
        try { latch.await(700, TimeUnit.MILLISECONDS); } catch (InterruptedException ignored) {}
        return holder[0];
    }
    static void suppressPipForInternalNavigation() {
        MainActivity a = currentActivity;
        if (a != null) {
            a.suppressPip = true;
            a.updatePipParams();
        }
    }
    /** v39: PiP auto-entry is retired; overlay ball/panel is the primary cross-app chat. */
    static void enterPipBeforeExternalLaunch(Context ctx) { /* no-op */ }

    private interface Callback { void onReady(int port, String token); void onError(String message); }

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        currentActivity = this;
        pipSupported = isPipSupported(this);
        pipActive = false;
        pipBounds = null;
        // v37 fix: never trust stale SharedPreferences as the enabling source. Start disabled
        // until the core /api/phone/state confirms phone_pip_enabled=true; killing/restarting
        // the process with an old prefs=true must not auto-enter PiP before confirmation.
        pipEnabled = false;
        try { getSharedPreferences(PIP_PREFS, MODE_PRIVATE).edit().putBoolean("enabled", false).apply(); } catch (Throwable ignored) {}
        handleLaunchIntent(getIntent());
        TextView status = new TextView(this);
        status.setText("正在启动本地核心…");
        status.setPadding(48, 48, 48, 48);
        setContentView(status, new ViewGroup.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));
        startCore(new Callback() {
            @Override public void onReady(int port, String token) { runOnUiThread(new Runnable() { public void run() { showWeb(port, token); } }); }
            @Override public void onError(String message) {
                Log.e(TAG, "core start failed: " + message);
                runOnUiThread(new Runnable() { public void run() { status.setText("启动失败: " + message); } });
            }
        });
    }

    private void startCoreService() {
        Intent svc = new Intent(this, CoreService.class);
        try {
            if (Build.VERSION.SDK_INT >= 26) startForegroundService(svc); else startService(svc);
        } catch (Throwable t) {
            Log.w(TAG, "startForegroundService failed: " + t);
            try { startService(svc); } catch (Throwable t2) { Log.e(TAG, "startService failed: " + t2); }
        }
    }

    private void startCore(final Callback cb) {
        startCoreService();
        new Thread(new Runnable() { public void run() {
            try {
                File announce = new File(getFilesDir(), "announce.txt");
                String port = null, token = null;
                long deadline = System.currentTimeMillis() + 25000L;
                while (System.currentTimeMillis() < deadline) {
                    if (announce.exists()) {
                        try (BufferedReader r = new BufferedReader(new FileReader(announce))) {
                            String line;
                            while ((line = r.readLine()) != null) {
                                if (line.startsWith("QZ_PORT=")) port = line.substring(8).trim();
                                else if (line.startsWith("QZ_TOKEN=")) token = line.substring(9).trim();
                            }
                        }
                        if (port != null && token != null) {

                            // v14: the announce file may be left over from a killed previous core after an

                            // app update. Never hand a stale port to WebView: wait until /api/state answers

                            // 200 with this token. CoreService removes/restarts a dead core and rewrites it.

                            try {

                                if (coreHealthy(Integer.parseInt(port), token)) break;

                            } catch (NumberFormatException ignored) {}

                            port = null; token = null;

                        }

                    }

                    Thread.sleep(150);

                }

                if (port == null || token == null) { cb.onError("core did not announce port/token in time"); return; }

                cb.onReady(Integer.parseInt(port), token);
            } catch (Exception e) { cb.onError(e.toString()); }
        } }, "qz-core-wait").start();
    }

    private static boolean coreHealthy(int port, String token) {

        HttpURLConnection c = null;

        try {

            URL u = new URL("http://127.0.0.1:" + port + "/api/state?token=" + token);

            c = (HttpURLConnection) u.openConnection();

            c.setConnectTimeout(500);

            c.setReadTimeout(700);

            c.setRequestMethod("GET");

            c.setUseCaches(false);

            return c.getResponseCode() == 200;

        } catch (Exception e) {

            return false;

        } finally {

            if (c != null) c.disconnect();

        }

    }



    private void handleLaunchIntent(Intent intent) {
        if (intent == null) return;
        String sid = intent.getStringExtra("qz_session_id");
        String ws = intent.getStringExtra("qz_workspace_id");
        if (sid != null && !sid.isEmpty()) { pendingSessionId = sid; pendingWorkspaceId = ws; }
    }

    @Override
    protected void onResume() {
        super.onResume();
        foreground = true;
        currentActivity = this;
        suppressPip = false;
        try { QzOverlay.onAppForeground(this); } catch (Throwable ignored) {}
        updatePipParams();
        deliverPipStateToWeb();
        refreshSharedSessionInWeb();
        if (corePort > 0 && coreToken != null) refreshPipConfigFromCore(corePort, coreToken);
    }

    @Override
    public void startActivity(Intent intent) {
        suppressPipForInternalUi();
        super.startActivity(intent);
    }

    @Override
    public void startActivityForResult(Intent intent, int requestCode) {
        suppressPipForInternalUi();
        super.startActivityForResult(intent, requestCode);
    }

    private void suppressPipForInternalUi() {
        suppressPip = true;
        updatePipParams();
    }

    @Override
    protected void onUserLeaveHint() {
        super.onUserLeaveHint();
        // v39: no automatic PiP entry; overlay ball appears via onPause/onAppBackground.
    }

    private void refreshSharedSessionInWeb() {
        try {
            if (web != null) web.evaluateJavascript("(function(){try{if(window.qzRefreshShared)window.qzRefreshShared();}catch(e){}})()", null);
        } catch (Throwable ignored) {}
    }

    @Override
    public void onPictureInPictureModeChanged(boolean isInPipMode, Configuration newConfig) {
        super.onPictureInPictureModeChanged(isInPipMode, newConfig);
        pipActive = isInPipMode;
        pipBounds = null;
        if (isInPipMode) updatePipBounds();
        try {
            if (web != null) {
                String js = "(function(){try{if(window.qzSetPip)window.qzSetPip(" + (isInPipMode ? "true" : "false") + ");}catch(e){}})()";
                web.evaluateJavascript(js, null);
            }
        } catch (Throwable ignored) {}
        updatePipParams();
        if (isInPipMode && web != null) {
            web.postDelayed(new Runnable() { @Override public void run() { updatePipBounds(); } }, 350);
        }
    }

    private PictureInPictureParams.Builder pipBuilder() {
        PictureInPictureParams.Builder b = new PictureInPictureParams.Builder();
        // Portrait chat: 9:16 (0.5625), inside Android's 0.42..2.39 aspect-ratio range.
        b.setAspectRatio(new Rational(9, 16));
        return b;
    }

    private void updatePipParams() {
        if (Build.VERSION.SDK_INT < 26) return;
        try {
            PictureInPictureParams.Builder b = pipBuilder();
            if (Build.VERSION.SDK_INT >= 31) {
                // v39: PiP is retired; never auto-enter. Kept only as harmless legacy API state.
                b.setAutoEnterEnabled(false);
                b.setSeamlessResizeEnabled(true);
            }
            setPictureInPictureParams(b.build());
        } catch (Throwable ignored) {}
    }

    private boolean tryEnterPip(boolean external) {
        if (Build.VERSION.SDK_INT < 26 || !pipSupported || !pipEnabled || web == null || isFinishing() || pipActive) return false;
        if (!external && suppressPip) return false;
        try {
            PictureInPictureParams.Builder b = pipBuilder();
            if (Build.VERSION.SDK_INT >= 31) {
                b.setAutoEnterEnabled(false);
                b.setSeamlessResizeEnabled(true);
            }
            boolean ok = enterPictureInPictureMode(b.build());
            if (!ok) Log.w(TAG, "enterPictureInPictureMode returned false");
            return ok;
        } catch (Throwable t) {
            Log.w(TAG, "enterPictureInPictureMode failed: " + t);
            return false;
        }
    }

    private void updatePipBounds() {
        if (!pipActive) { pipBounds = null; return; }
        try {
            int[] b = new int[4];
            if (Build.VERSION.SDK_INT >= 30) {
                android.graphics.Rect r = getWindowManager().getCurrentWindowMetrics().getBounds();
                b[0] = r.left; b[1] = r.top; b[2] = r.right; b[3] = r.bottom;
            } else if (web != null) {
                int[] loc = new int[2];
                View rootView = web.getRootView();
                rootView.getLocationOnScreen(loc);
                b[0] = loc[0]; b[1] = loc[1]; b[2] = loc[0] + rootView.getWidth(); b[3] = loc[1] + rootView.getHeight();
            }
            if (b[2] > b[0] && b[3] > b[1]) pipBounds = b;
        } catch (Throwable ignored) {}
    }

    private void deliverPipStateToWeb() {
        try {
            if (web != null) {
                String js = "(function(){try{if(window.qzSetPip)window.qzSetPip(" + (pipActive ? "true" : "false") + ");}catch(e){}})()";
                web.evaluateJavascript(js, null);
            }
        } catch (Throwable ignored) {}
    }

    void setPipEnabledFromUi(boolean on) { setPipEnabledInternal(on); }

    private void setPipEnabledInternal(boolean on) {
        pipEnabled = on && pipSupported;
        try { getSharedPreferences(PIP_PREFS, MODE_PRIVATE).edit().putBoolean("enabled", pipEnabled).apply(); } catch (Throwable ignored) {}
        updatePipParams();
    }

    private void refreshPipConfigFromCore(final int port, final String token) {
        new Thread(new Runnable() { public void run() {
            HttpURLConnection c = null;
            try {
                URL u = new URL("http://127.0.0.1:" + port + "/api/phone/state");
                c = (HttpURLConnection) u.openConnection();
                c.setConnectTimeout(1500); c.setReadTimeout(2500); c.setUseCaches(false);
                c.setRequestProperty("x-qz-token", token);
                if (c.getResponseCode() != 200) return;
                try (BufferedReader r = new BufferedReader(new java.io.InputStreamReader(c.getInputStream(), "UTF-8"))) {
                    StringBuilder sb = new StringBuilder(); String line;
                    while ((line = r.readLine()) != null && sb.length() < 65536) sb.append(line);
                    JSONObject o = new JSONObject(sb.toString());
                    final boolean want = o.optBoolean("phone_pip_enabled", false) && isPipSupported(getApplicationContext());
                    runOnUiThread(new Runnable() { public void run() { setPipEnabledInternal(want); } });
                }
            } catch (Throwable ignored) {} finally { if (c != null) try { c.disconnect(); } catch (Throwable ignored) {} }
        } }, "qz-pip-config").start();
    }

    @Override
    protected void onPause() {
        foreground = false;
        // v39 review: do NOT reuse PiP's suppressPip for the overlay background decision. Internal
        // navigation (browser/settings/permission/file chooser) may keep suppressPip=true, but
        // overlay onAppForeground from our own Activities hides the ball again; system Settings
        // (SYSTEM_ALERT_WINDOW grant) followed directly by Home must still surface the ball.
        try { QzOverlay.onAppBackground(this); } catch (Throwable ignored) {}
        super.onPause();
    }

    @Override
    protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        currentActivity = this;
        setIntent(intent);
        handleLaunchIntent(intent);
        deliverPendingSession();
        handleCaptureIntent(intent);
    }

    private void handleCaptureIntent(Intent intent) {
        if (intent == null) return;
        boolean need = intent.getBooleanExtra("qz_request_capture", false);
        if (need) {
            intent.removeExtra("qz_request_capture");
            QzScreenCapture.onActivityReady(this);
        }
    }


    private void deliverPendingSession() {
        if (web == null || pendingSessionId == null) return;
        final String sid = pendingSessionId;
        final String ws = pendingWorkspaceId;
        pendingSessionId = null; pendingWorkspaceId = null;
        try {
            String js = "(function(){try{if(window.qzOpenSession)window.qzOpenSession(" + JSONObject.quote(sid) + "," + JSONObject.quote(ws == null ? "" : ws) + ");}catch(e){}})()";
            web.evaluateJavascript(js, null);
        } catch (Exception ignored) {}
    }

    private void showWeb(int port, String token) {
        mainFrameRetries = 0;
        this.corePort = port;
        this.coreToken = token;
        final int corePort = port;
        web = new WebView(this);
        WebSettings s = web.getSettings();
        s.setJavaScriptEnabled(true);
        s.setDomStorageEnabled(true);
        s.setAllowFileAccess(false);
        s.setAllowContentAccess(false);
        s.setAllowFileAccessFromFileURLs(false);
        s.setAllowUniversalAccessFromFileURLs(false);
        s.setBlockNetworkLoads(false);
        s.setMixedContentMode(WebSettings.MIXED_CONTENT_NEVER_ALLOW);
        s.setSaveFormData(false);
        s.setGeolocationEnabled(false);
        // v27: one narrow local bridge for opening downloaded workspace documents; all other system actions use qingzhou:// links.
        web.addJavascriptInterface(new QzFiles(this, "http://127.0.0.1:" + port, token), "QzFiles");
        if (!BuildConfigCompat.isDebuggable(this)) WebView.setWebContentsDebuggingEnabled(false);
        web.setWebViewClient(new WebViewClient() {
            @Override
            public boolean shouldOverrideUrlLoading(WebView view, WebResourceRequest request) {
                Uri u = request.getUrl();
                if (u == null) return true;
                if ("qingzhou".equals(u.getScheme())) { handleQzUri(u); return true; }
                String host = u.getHost();
                boolean loopback = "127.0.0.1".equals(host) || "localhost".equals(host);
                // v30: only the current core port is allowed; other loopback ports must not load in this WebView (no QzFiles bridge).
                return !(loopback && u.getPort() == corePort);
            }
            @Override

            public void onPageFinished(WebView view, String url) { deliverPendingSession(); }

            @Override

            public void onReceivedError(WebView view, WebResourceRequest request, WebResourceError error) {

                // If a core restarts just after the first load, recover automatically instead of

                // leaving the raw Chromium "网页无法打开" page on screen.

                if (request != null && request.isForMainFrame() && mainFrameRetries < 20 && !isFinishing()) {

                    mainFrameRetries++;

                    Log.w(TAG, "main frame load failed, retry " + mainFrameRetries + ": " + error.getDescription());

                    view.postDelayed(new Runnable() { public void run() { if (web != null && !isFinishing()) web.reload(); } }, 900);

                }

            }

        });
        web.setWebChromeClient(new WebChromeClient() {
            @Override
            public boolean onShowFileChooser(WebView view, ValueCallback<Uri[]> callback, FileChooserParams params) {
                if (fileCallback != null) { fileCallback.onReceiveValue(null); fileCallback = null; }
                fileCallback = callback;
                try {
                    Intent intent = new Intent(Intent.ACTION_GET_CONTENT);
                    intent.addCategory(Intent.CATEGORY_OPENABLE);
                    List<String> mimes = new ArrayList<>();
                    String[] accept = params.getAcceptTypes();
                    if (accept != null) {
                        for (String raw : accept) {
                            if (raw == null) continue;
                            for (String token : raw.split(",")) {
                                String t = token.trim().toLowerCase(Locale.ROOT);
                                if (t.isEmpty()) continue;
                                String mime = null;
                                if (t.startsWith(".")) {
                                    mime = MimeTypeMap.getSingleton().getMimeTypeFromExtension(t.substring(1));
                                    if (mime == null || mime.isEmpty()) mime = "text/plain";
                                } else if (t.contains("/")) mime = t;
                                if (mime != null && !mime.isEmpty() && !mimes.contains(mime)) mimes.add(mime);
                            }
                        }
                    }
                    if (mimes.size() == 1) intent.setType(mimes.get(0));
                    else if (mimes.size() > 1) { intent.setType("*/*"); intent.putExtra(Intent.EXTRA_MIME_TYPES, mimes.toArray(new String[0])); }
                    else intent.setType("*/*");
                    intent.putExtra(Intent.EXTRA_ALLOW_MULTIPLE, params.getMode() == FileChooserParams.MODE_OPEN_MULTIPLE);
                    startActivityForResult(Intent.createChooser(intent, "选择文件"), REQ_FILE);
                    return true;
                } catch (Exception e) {
                    Log.e(TAG, "file chooser failed: " + e);
                    if (fileCallback != null) { fileCallback.onReceiveValue(null); fileCallback = null; }
                    return false;
                }
            }
        });
        web.addOnLayoutChangeListener(new View.OnLayoutChangeListener() {
            @Override public void onLayoutChange(View v, int left, int top, int right, int bottom, int oldLeft, int oldTop, int oldRight, int oldBottom) {
                if (pipActive) updatePipBounds();
            }
        });
        setContentView(web, new ViewGroup.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));
        web.loadUrl("http://127.0.0.1:" + port + "/?token=" + token);
        updatePipParams();
        refreshPipConfigFromCore(port, token);
        deliverPipStateToWeb();
    }

    // ---- qingzhou:// system permission/settings bridge (no JS interface) ----
    private void handleQzUri(Uri u) {
        String host = u.getHost() == null ? "" : u.getHost();
        String path = u.getPath() == null ? "" : u.getPath();
        String action = (host + path).replace("//", "/");
        if ("pip/state".equals(action)) {
            String en = u.getQueryParameter("enabled");
            setPipEnabledInternal("1".equals(en) || "true".equals(en));
        }
        else if ("notifications/request".equals(action)) requestNotificationPermission();
        else if ("alarm/exact".equals(action)) openExactAlarmSettings();
        else if ("battery/ignore".equals(action)) requestBatteryUnrestricted();
        else if ("settings/app".equals(action)) openAppSettings();
        else if ("update/verify".equals(action)) handleUpdateNative(u, "verify");
        else if ("update/install".equals(action)) handleUpdateNative(u, "install");
        NativeStatus.write(this);
    }

    // ---- v21 manual update native bridge: qingzhou://update/verify?... and /install?... ----
    // No JS bridge object: the UI sends an explicit qingzhou:// link, the shell verifies in a background
    // thread with PackageManager, then calls window.qzUpdateNative(json) with the result. The shell never
    // installs silently: launchSystemInstaller only opens the Android system installer UI after user click.
    private void handleUpdateNative(Uri u, String action) {
        final String fileName = u.getQueryParameter("file");
        final String vcRaw = u.getQueryParameter("vc");
        final String sizeRaw = u.getQueryParameter("size");
        final String sha = u.getQueryParameter("sha256");
        String ridTmp = u.getQueryParameter("rid");
        final String rid = ridTmp == null ? "" : (ridTmp.length() > 64 ? ridTmp.substring(0, 64) : ridTmp);
        final String act = action;
        new Thread(new Runnable() { public void run() {
            JSONObject res;
            try {
                long vc = -1L, size = -1L;
                try { vc = Long.parseLong(vcRaw == null ? "" : vcRaw.trim()); } catch (Exception ignored) {}
                try { size = Long.parseLong(sizeRaw == null ? "" : sizeRaw.trim()); } catch (Exception ignored) {}
                res = UpdateNative.verify(MainActivity.this, fileName, vc, size, sha);
                res.put("action", act);
                res.put("rid", rid);
                res.put("file", fileName == null ? "" : fileName);
            } catch (Throwable t) {
                res = new JSONObject();
                try { res.put("ok", false); res.put("error", "更新校验异常"); res.put("action", act); res.put("rid", rid); } catch (Exception ignored) {}
            }
            if ("install".equals(act) && res.optBoolean("ok", false)) {
                final JSONObject verified = res;
                runOnUiThread(new Runnable() { public void run() { launchSystemInstaller(verified); } });
            } else {
                deliverUpdateResult(res);
            }
        } }, "qz-update-" + act).start();
    }

    private void launchSystemInstaller(JSONObject verified) {
        JSONObject res = verified;
        try {
            String fileName = res.optString("file", "");
            File apk = UpdateNative.safeUpdateFile(this, fileName);
            if (Build.VERSION.SDK_INT >= 26 && !getPackageManager().canRequestPackageInstalls()) {
                res.put("ok", false);
                res.put("needs_permission", true);
                res.put("error", "请先允许「安装未知应用」，授权后返回再点「安装」");
                try {
                    startActivity(new Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES, Uri.parse("package:" + getPackageName())));
                } catch (Exception e) { openAppSettings(); }
                deliverUpdateResult(res);
                return;
            }
            Uri content = FileProvider.getUriForFile(this, getPackageName() + ".fileprovider", apk);
            Intent intent = new Intent(Intent.ACTION_INSTALL_PACKAGE);
            intent.setDataAndType(content, "application/vnd.android.package-archive");
            intent.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION);
            try {
                startActivity(intent);
            } catch (ActivityNotFoundException e) {
                Intent fallback = new Intent(Intent.ACTION_VIEW);
                fallback.setDataAndType(content, "application/vnd.android.package-archive");
                fallback.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION);
                startActivity(fallback);
            }
            res.put("ok", true);
            res.put("launched", true);
            res.put("system_confirmation_required", true);
            deliverUpdateResult(res);
        } catch (Throwable t) {
            try { res.put("ok", false); res.put("error", "无法打开系统安装器（" + (t.getMessage() == null ? "未知错误" : t.getMessage()) + "）"); } catch (Throwable ignored) {}
            deliverUpdateResult(res);
        }
    }

    private void deliverUpdateResult(JSONObject res) {
        final String json = res == null ? "{}" : res.toString();
        runOnUiThread(new Runnable() { public void run() {
            if (web == null) return;
            try {
                String script = "(function(){try{if(window.qzUpdateNative)window.qzUpdateNative(" + JSONObject.quote(json) + ");}catch(e){}})()";
                web.evaluateJavascript(script, null);
            } catch (Exception ignored) {}
        } });
    }

    private void requestNotificationPermission() {
        suppressPipForInternalUi();
        if (Build.VERSION.SDK_INT >= 33 && !NativeStatus.notificationsGranted(this)) {
            requestPermissions(new String[]{ Manifest.permission.POST_NOTIFICATIONS }, REQ_NOTIF_PERMISSION);
            return;
        }
        try {
            if (Build.VERSION.SDK_INT >= 26) {
                Intent i = new Intent(Settings.ACTION_APP_NOTIFICATION_SETTINGS);
                i.putExtra(Settings.EXTRA_APP_PACKAGE, getPackageName());
                startActivity(i);
            } else openAppSettings();
        } catch (Exception e) { openAppSettings(); }
    }

    private void openExactAlarmSettings() {
        if (Build.VERSION.SDK_INT >= 31) {
            try {
                Intent i = new Intent(Settings.ACTION_REQUEST_SCHEDULE_EXACT_ALARM, Uri.parse("package:" + getPackageName()));
                startActivity(i);
                return;
            } catch (Exception ignored) {}
        }
        openAppSettings();
    }

    private void requestBatteryUnrestricted() {
        try {
            PowerManager pm = (PowerManager) getSystemService(POWER_SERVICE);
            if (pm != null && pm.isIgnoringBatteryOptimizations(getPackageName())) {
                startActivity(new Intent(Settings.ACTION_IGNORE_BATTERY_OPTIMIZATION_SETTINGS));
            } else {
                Intent i = new Intent(Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS, Uri.parse("package:" + getPackageName()));
                startActivity(i);
            }
        } catch (Exception e) {
            try { startActivity(new Intent(Settings.ACTION_IGNORE_BATTERY_OPTIMIZATION_SETTINGS)); } catch (Exception ignored) { openAppSettings(); }
        }
    }

    private void openAppSettings() {
        try { startActivity(new Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.parse("package:" + getPackageName()))); } catch (Exception ignored) {}
    }

    public void openAccessibilitySettings() {
        try { startActivity(new Intent(Settings.ACTION_ACCESSIBILITY_SETTINGS)); } catch (Exception e) { openAppSettings(); }
    }

    public void openAppDetailsSettings() { openAppSettings(); }

    public void requestScreenCapture() {
        QzScreenCapture.requestCapture(this, true, new QzScreenCapture.CaptureCallback() {
            @Override public void onCapture(final Bitmap bitmap, final String error) {
                if (bitmap != null) { try { bitmap.recycle(); } catch (Throwable ignored) {} }
                runOnUiThread(new Runnable() { @Override public void run() {
                    try {
                        Toast.makeText(MainActivity.this, error == null ? "截屏授权与测试成功（仅本次截图；Android 14+ 每次 MediaProjection 截图都会重新确认）" : error, Toast.LENGTH_LONG).show();
                    } catch (Throwable ignored) {}
                } });
            }
        });
    }

    /** Called by QzScreenCapture on the UI thread to launch the system consent dialog. */
    public void startScreenCaptureConsent() {
        if (consentDialogShowing) return;
        consentDialogShowing = true;
        runOnUiThread(new Runnable() { @Override public void run() {
            try {
                MediaProjectionManager mpm = (MediaProjectionManager) getSystemService(MEDIA_PROJECTION_SERVICE);
                if (mpm == null) { consentDialogShowing = false; QzScreenCapture.failPending("系统不支持 MediaProjection"); return; }
                startActivityForResult(mpm.createScreenCaptureIntent(), REQ_SCREEN_CAPTURE);
            } catch (Throwable t) {
                consentDialogShowing = false;
                QzScreenCapture.failPending("无法发起截屏授权：" + QzAccessibilityService.safeMsg(t));
            }
        } });
    }

    @Override
    protected void onActivityResult(int requestCode, int resultCode, Intent data) {
        if (requestCode == REQ_SCREEN_CAPTURE) {
            consentDialogShowing = false;
            // v30: synchronously switch FGS to mediaProjection type inside onConsentResult
            // before getMediaProjection(); one consent == one VirtualDisplay capture.
            QzScreenCapture.onConsentResult(resultCode, data);
            return;
        }
        if (requestCode != REQ_FILE) { super.onActivityResult(requestCode, resultCode, data); return; }
        ValueCallback<Uri[]> cb = fileCallback; fileCallback = null;
        if (cb == null) return;
        if (resultCode != RESULT_OK || data == null) { cb.onReceiveValue(null); return; }
        Uri[] uris = null;
        ClipData clip = data.getClipData();
        if (clip != null && clip.getItemCount() > 0) {
            uris = new Uri[clip.getItemCount()];
            for (int i = 0; i < clip.getItemCount(); i++) uris[i] = clip.getItemAt(i).getUri();
        } else if (data.getData() != null) uris = new Uri[]{ data.getData() };
        cb.onReceiveValue(uris);
    }

    @Override
    public void onRequestPermissionsResult(int requestCode, String[] permissions, int[] grantResults) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults);
        if (requestCode == REQ_NOTIF_PERMISSION) {
            NativeStatus.write(this);
            startCoreService();
            if (web != null) {
                try { web.evaluateJavascript("(function(){try{if(window.qzRefreshNative)window.qzRefreshNative();}catch(e){}})()", null); } catch (Exception ignored) {}
            }
        }
    }

    @Override
    public void onBackPressed() {
        if (web == null) { moveTaskToBack(true); return; }
        web.evaluateJavascript(
                "(function(){try{return window.qzHandleBack? window.qzHandleBack()===true : false;}catch(e){return false;}})()",
                new ValueCallback<String>() { @Override public void onReceiveValue(String value) {
                    if (value != null && value.contains("true")) return;
                    if (web != null && web.canGoBack()) web.goBack(); else moveTaskToBack(true);
                } });
    }

    @Override
    protected void onDestroy() {
        if (fileCallback != null) { fileCallback.onReceiveValue(null); fileCallback = null; }
        if (web != null) { web.destroy(); web = null; }
        if (currentActivity == this) { currentActivity = null; foreground = false; pipActive = false; pipBounds = null; }
        if (QzScreenCapture.isWaitingConsent()) {
            try { QzScreenCapture.cancelPending("授权界面已关闭，请重新发起截屏授权"); } catch (Throwable ignored) {}
        }
        // Do NOT destroy CoreService/core here: background reminders and scheduled tasks rely on them.
        super.onDestroy();
    }

    static final class BuildConfigCompat {
        static boolean isDebuggable(android.content.Context ctx) {
            return (ctx.getApplicationInfo().flags & android.content.pm.ApplicationInfo.FLAG_DEBUGGABLE) != 0;
        }
    }
}
