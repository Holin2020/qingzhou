package com.qingzhou.app;

import android.app.Activity;
import android.content.ActivityNotFoundException;
import android.content.Intent;
import android.net.Uri;
import android.os.Handler;
import android.os.Looper;
import android.provider.Settings;
import android.webkit.JavascriptInterface;
import android.widget.Toast;

import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.FileOutputStream;
import java.io.InputStream;
import java.net.HttpURLConnection;
import java.net.URL;
import java.net.URLEncoder;
import java.util.Locale;

/**
 * v27: narrow WebView bridge for opening workspace documents on Android.
 * JS can only ask the app to download a file from its own loopback core /api/workspace/download
 * (path is validated by core) and hand a read-only content:// URI to the system viewer chooser.
 * No arbitrary URLs, headers, token access, intents, file paths, or write/delete operations are exposed.
 */
public final class QzFiles {
    private static final long MAX_DOC_BYTES = 26L * 1024 * 1024;
    private final Activity act;
    private final String baseUrl;
    private final String token;

    public QzFiles(Activity act, String baseUrl, String token) { this.act = act; this.baseUrl = baseUrl; this.token = token; }

    @JavascriptInterface
    public void openWorkspaceFile(final String relPath, final String workspaceId, final String displayName) {
        if (relPath == null || relPath.trim().isEmpty() || relPath.indexOf(0) >= 0) return;
        Thread t = new Thread(new Runnable() { @Override public void run() {
            try { openNow(relPath, workspaceId == null ? "default" : workspaceId, displayName == null ? relPath : displayName); }
            catch (Throwable e) { toast("打开文档失败：" + clean(e.getMessage())); }
        } });
        t.setDaemon(true); t.start();
    }

    /** v30: narrow phone-control helpers. No arbitrary intents/URLs or token access are exposed. */
    /** v36: recent browser history (sanitized https URLs/titles only; max 20; no tokens). */
    @JavascriptInterface
    public String getBrowserHistory() {
        try { return BrowserHistory.list(act).toString(); } catch (Throwable t) { return "[]"; }
    }

    /** v35: narrow floating-overlay controls. No URL/token/JS bridge exposed. */
    @JavascriptInterface
    public void setOverlayEnabled(final boolean on) {
        act.runOnUiThread(new Runnable() { @Override public void run() {
            try { Toast.makeText(act, "旧悬浮小窗已退役，请在设置→对话→手机操控中开启系统画中画小窗", Toast.LENGTH_LONG).show(); } catch (Throwable ignored) {}
        } });
    }

    @JavascriptInterface
    public void requestOverlayPermission() {
        act.runOnUiThread(new Runnable() { @Override public void run() {
            try { QzOverlay.requestPermission(act); } catch (Throwable e) { Toast.makeText(act, "无法打开悬浮窗权限设置", Toast.LENGTH_LONG).show(); }
        } });
    }

    @JavascriptInterface
    public void openOverlayPanel() {
        act.runOnUiThread(new Runnable() { @Override public void run() {
            try { Toast.makeText(act, "旧悬浮小窗已退役，请开启系统画中画小窗", Toast.LENGTH_LONG).show(); } catch (Throwable ignored) {}
        } });
    }

    @JavascriptInterface
    public void closeOverlayPanel() {
        act.runOnUiThread(new Runnable() { @Override public void run() {
            try { QzOverlay.disable(act); } catch (Throwable ignored) {}
        } });
    }

    /** v37: narrow PiP preference toggle for the current MainActivity; no URL/token/JS config exposed. */
    @JavascriptInterface
    public void setPipEnabled(final boolean on) {
        act.runOnUiThread(new Runnable() { @Override public void run() {
            try { if (act instanceof MainActivity) ((MainActivity) act).setPipEnabledFromUi(on); } catch (Throwable ignored) {}
        } });
    }

    /** v38: lazy Shizuku preference sync; false removes SDK listeners without loading SDK when never enabled. */
    @JavascriptInterface
    public void setShizukuEnabled(final boolean on) {
        act.runOnUiThread(new Runnable() { @Override public void run() {
            try { QzShizuku.setEnabled(act.getApplicationContext(), on); } catch (Throwable ignored) {}
        } });
    }

    /** v38: narrow Shizuku authorization request (official SDK requestPermission, main thread). */
    @JavascriptInterface
    public void requestShizukuPermission() {
        act.runOnUiThread(new Runnable() { @Override public void run() {
            try { QzShizuku.requestPermissionFromUi(act, QzShizuku.isEnabled()); } catch (Throwable ignored) {}
        } });
    }

    /** v38: open user-installed Shizuku app; never downloads/installs/bundles it. */
    @JavascriptInterface
    public void openShizukuApp() {
        act.runOnUiThread(new Runnable() { @Override public void run() {
            try { QzShizuku.openShizukuApp(act); } catch (Throwable ignored) {}
        } });
    }

    /** v33: open the visible in-app browser panel (no URL/token/JS bridge exposed). */
    @JavascriptInterface
    public void openBrowser() {
        act.runOnUiThread(new Runnable() { @Override public void run() {
            try { if (act instanceof MainActivity) MainActivity.suppressPipForInternalNavigation(); BrowserActivity.launchFromMain(act); }
            catch (Throwable e) { Toast.makeText(act, "无法打开浏览面板", Toast.LENGTH_LONG).show(); }
        } });
    }

    @JavascriptInterface
    public void openAccessibilitySettings() {
        act.runOnUiThread(new Runnable() { @Override public void run() {
            try {
                if (act instanceof MainActivity) ((MainActivity) act).openAccessibilitySettings();
                else act.startActivity(new Intent(Settings.ACTION_ACCESSIBILITY_SETTINGS));
            } catch (Throwable e) { Toast.makeText(act, "无法打开无障碍设置", Toast.LENGTH_LONG).show(); }
        } });
    }

    @JavascriptInterface
    public void openAppDetailsSettings() {
        act.runOnUiThread(new Runnable() { @Override public void run() {
            try {
                if (act instanceof MainActivity) ((MainActivity) act).openAppDetailsSettings();
                else act.startActivity(new Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.parse("package:" + act.getPackageName())));
            } catch (Throwable ignored) {}
        } });
    }

    @JavascriptInterface
    public void requestScreenCapture() {
        act.runOnUiThread(new Runnable() { @Override public void run() {
            try {
                if (act instanceof MainActivity) ((MainActivity) act).requestScreenCapture();
            } catch (Throwable e) { Toast.makeText(act, "无法发起截屏授权", Toast.LENGTH_LONG).show(); }
        } });
    }

    @JavascriptInterface
    public void stopScreenCapture() {
        try { QzScreenCapture.stop(act.getApplicationContext()); toast("已停止截屏授权"); } catch (Throwable ignored) {}
    }

    private void openNow(String relPath, String ws, String displayName) throws Exception {
        String u = baseUrl + "/api/workspace/download?token=" + URLEncoder.encode(token, "UTF-8")
                + "&path=" + URLEncoder.encode(relPath, "UTF-8")
                + "&workspace_id=" + URLEncoder.encode(ws, "UTF-8");
        HttpURLConnection conn = (HttpURLConnection) new URL(u).openConnection();
        conn.setConnectTimeout(12000); conn.setReadTimeout(60000); conn.setRequestMethod("GET"); conn.setInstanceFollowRedirects(false);
        try {
            int code = conn.getResponseCode();
            if (code != 200) throw new IllegalStateException("服务返回 " + code);
            String mime = conn.getContentType(); if (mime == null) mime = ""; int semi = mime.indexOf(';'); if (semi >= 0) mime = mime.substring(0, semi);
            InputStream in = conn.getInputStream(); ByteArrayOutputStream bos = new ByteArrayOutputStream();
            byte[] buf = new byte[16384]; long total = 0; int n;
            while ((n = in.read(buf)) > 0) { total += n; if (total > MAX_DOC_BYTES) throw new IllegalStateException("文件超过 26MB"); bos.write(buf, 0, n); }
            in.close();
            byte[] data = bos.toByteArray();
            String rawBase = new File(relPath.replace('\\', '/')).getName(); final String baseName = rawBase.isEmpty() ? "document" : rawBase;
            String ext = extOf(baseName); if (mime.isEmpty()) mime = mimeFor(ext, relPath);
            String safe = baseName.replaceAll("[\\\\/:*?\"<>|\\p{Cntrl}]", "_").replace("..", "_");
            if (safe.length() > 64) safe = safe.substring(0, 64);
            String outName = "qz_" + System.currentTimeMillis() + "_" + safe;
            File dir = new File(act.getFilesDir(), "documents"); if (!dir.exists()) dir.mkdirs();
            File tmp = new File(dir, outName + ".part"); File out = new File(dir, outName);
            FileOutputStream fo = new FileOutputStream(tmp); try { fo.write(data); fo.getFD().sync(); } finally { fo.close(); }
            if (out.exists()) out.delete(); if (!tmp.renameTo(out)) { tmp.delete(); throw new IllegalStateException("保存文档失败"); }
            Uri uri = DocumentProvider.getUriForFile(act, act.getPackageName() + ".docfileprovider", out);
            final Intent view = new Intent(Intent.ACTION_VIEW); view.setDataAndType(uri, mime); view.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION);
            final Intent send = new Intent(Intent.ACTION_SEND); send.setType(mime); send.putExtra(Intent.EXTRA_STREAM, uri); send.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION);
            final Intent chooser = Intent.createChooser(view, "用其他应用打开 · " + baseName);
            act.runOnUiThread(new Runnable() { @Override public void run() {
                try { act.startActivity(chooser); }
                catch (ActivityNotFoundException e1) {
                    try { act.startActivity(Intent.createChooser(send, "用其他应用打开 · " + baseName)); }
                    catch (Throwable e2) { Toast.makeText(act, "没有可用于打开该文档的应用，请先安装 WPS 或 Office", Toast.LENGTH_LONG).show(); }
                } catch (Throwable e) { Toast.makeText(act, "打开文档失败：" + clean(e.getMessage()), Toast.LENGTH_LONG).show(); }
            } });
        } finally { conn.disconnect(); }
    }

    private static String extOf(String name) { int i = name.lastIndexOf('.'); return i >= 0 ? name.substring(i + 1).toLowerCase(Locale.ROOT) : ""; }
    private static String mimeFor(String ext, String fallbackName) {
        if ("docx".equals(ext)) return "application/vnd.openxmlformats-officedocument.wordprocessingml.document";
        if ("xlsx".equals(ext)) return "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet";
        if ("pptx".equals(ext)) return "application/vnd.openxmlformats-officedocument.presentationml.presentation";
        if ("pdf".equals(ext)) return "application/pdf";
        if ("png".equals(ext)) return "image/png"; if ("jpg".equals(ext) || "jpeg".equals(ext)) return "image/jpeg"; if ("webp".equals(ext)) return "image/webp"; if ("gif".equals(ext)) return "image/gif";
        if ("txt".equals(ext) || "md".equals(ext) || "csv".equals(ext) || "json".equals(ext) || "log".equals(ext)) return "text/plain";
        return "application/octet-stream";
    }
    private static String clean(String s){ return s == null ? "未知错误" : s.replace("\n", " "); }
    private void toast(final String message) { new Handler(Looper.getMainLooper()).post(new Runnable() { @Override public void run() { if (act != null && !act.isFinishing()) Toast.makeText(act, message, Toast.LENGTH_LONG).show(); } }); }
}
