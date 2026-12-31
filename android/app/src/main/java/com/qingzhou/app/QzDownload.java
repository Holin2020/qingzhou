package com.qingzhou.app;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.content.Context;
import android.content.Intent;
import android.net.Uri;
import android.os.Build;
import android.os.Environment;
import android.os.Handler;
import android.os.Looper;
import android.widget.Toast;

import org.json.JSONObject;

import java.io.BufferedReader;
import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.FileReader;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.HttpURLConnection;
import java.net.Proxy;
import java.net.URL;
import java.nio.charset.StandardCharsets;
import java.util.Locale;

/**
 * v36: controlled manual browser downloads via the app's own Rust core (loopback
 * /api/browser-download, token-authenticated, 127.0.0.1 only). No system download manager:
 * the core enforces public-https + SSRF, per-hop redirect validation, full-DNS checks and
 * pinning, no proxy/cookie/auth, hard streaming byte cap (also chunked/unknown length),
 * CSPRNG temp files with cleanup, and atomic no-replace commit. Destination is strictly
 * the app-specific external Download directory (validated again by the core).
 * The file is never opened/executed/installed automatically.
 */
public final class QzDownload {
    public static final long MAX_BYTES = 200L * 1024 * 1024;
    private static final String CHANNEL_ID = "qz_download";
    private static final int NOTIF_ID = 1003;
    private QzDownload() {}

    private static String cleanFilename(String raw) {
        if (raw == null) return "";
        String name = raw.trim().replace("\"", "");
        int slash = Math.max(name.lastIndexOf('/'), name.lastIndexOf('\\'));
        if (slash >= 0) name = name.substring(slash + 1);
        StringBuilder sb = new StringBuilder();
        for (int i = 0; i < name.length(); i++) {
            char c = name.charAt(i);
            if (c < 32 || c == 127 || "<>:\"/\\|?*".indexOf(c) >= 0) sb.append('_');
            else sb.append(c);
        }
        String s = sb.toString().trim();
        while (s.endsWith(".") || s.endsWith(" ")) s = s.substring(0, s.length() - 1);
        while (s.startsWith(".")) s = s.substring(1);
        if (s.isEmpty() || ".".equals(s) || "..".equals(s)) return "";
        String stem = s.contains(".") ? s.substring(0, s.indexOf('.')) : s;
        String up = stem.toUpperCase(Locale.ROOT);
        if (up.equals("CON") || up.equals("PRN") || up.equals("AUX") || up.equals("NUL")
                || up.matches("COM[1-9]") || up.matches("LPT[1-9]")) {
            s = "_" + s;
        }
        if (s.length() > 120) {
            String ext = "";
            int dot = s.lastIndexOf('.');
            if (dot > 0 && s.length() - dot <= 16) ext = s.substring(dot);
            s = s.substring(0, Math.max(1, 120 - ext.length())) + ext;
        }
        return s.trim();
    }

    private static String filenameFromDisposition(String cd) {
        if (cd == null || cd.isEmpty()) return "";
        String[] parts = cd.split(";");
        for (int i = 1; i < parts.length; i++) {
            String p = parts[i].trim();
            String low = p.toLowerCase(Locale.ROOT);
            if (low.startsWith("filename*=")) {
                String v = p.substring(10).trim();
                int q1 = v.indexOf('\'');
                if (q1 >= 0) {
                    int q2 = v.indexOf('\'', q1 + 1);
                    if (q2 >= 0) v = v.substring(q2 + 1);
                }
                try { v = Uri.decode(v); } catch (Throwable ignored) {}
                String n = cleanFilename(v);
                if (!n.isEmpty()) return n;
            }
        }
        for (int i = 1; i < parts.length; i++) {
            String p = parts[i].trim();
            if (p.length() >= 9 && p.substring(0, 9).equalsIgnoreCase("filename=")) {
                String v = p.substring(9).trim();
                try { v = Uri.decode(v); } catch (Throwable ignored) {}
                String n = cleanFilename(v);
                if (!n.isEmpty()) return n;
            }
        }
        return "";
    }

    private static String filenameFromUrl(Uri u) {
        try {
            String path = u.getPath();
            if (path == null) return "";
            while (path.endsWith("/")) path = path.substring(0, path.length() - 1);
            int idx = path.lastIndexOf('/');
            String seg = idx >= 0 ? path.substring(idx + 1) : path;
            return cleanFilename(Uri.decode(seg));
        } catch (Throwable t) { return ""; }
    }

    private static void ensureChannel(Context ctx) {
        if (Build.VERSION.SDK_INT < 26) return;
        NotificationManager nm = (NotificationManager) ctx.getSystemService(Context.NOTIFICATION_SERVICE);
        if (nm == null) return;
        if (nm.getNotificationChannel(CHANNEL_ID) == null) {
            NotificationChannel ch = new NotificationChannel(CHANNEL_ID, "轻舟下载", NotificationManager.IMPORTANCE_DEFAULT);
            ch.setDescription("浏览器手动下载的完成与失败提示");
            nm.createNotificationChannel(ch);
        }
    }

    private static void notifyResult(Context ctx, boolean ok, String filename, long bytes, String sha, String detail) {
        try {
            ensureChannel(ctx);
            NotificationManager nm = (NotificationManager) ctx.getSystemService(Context.NOTIFICATION_SERVICE);
            if (nm == null) return;
            String title = ok ? ("下载完成：" + filename) : "轻舟下载失败";
            String text;
            if (ok) {
                text = "已保存到 App 下载目录（" + bytes + " 字节" + (sha == null || sha.isEmpty() ? "" : "，SHA-256 " + sha.substring(0, Math.min(16, sha.length())) + "…") + "）";
            } else {
                text = detail == null || detail.isEmpty() ? "下载失败" : detail;
            }
            if (text.length() > 160) text = text.substring(0, 160) + "…";
            Intent view = new Intent(ctx, BrowserActivity.class);
            view.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK | Intent.FLAG_ACTIVITY_SINGLE_TOP | Intent.FLAG_ACTIVITY_REORDER_TO_FRONT);
            int piFlags = PendingIntent.FLAG_UPDATE_CURRENT | (Build.VERSION.SDK_INT >= 23 ? PendingIntent.FLAG_IMMUTABLE : 0);
            PendingIntent pi = PendingIntent.getActivity(ctx, 3, view, piFlags);
            Notification.Builder b = Build.VERSION.SDK_INT >= 26 ? new Notification.Builder(ctx, CHANNEL_ID) : new Notification.Builder(ctx);
            b.setContentTitle(title).setContentText(text).setSmallIcon(R.mipmap.ic_launcher)
                    .setAutoCancel(true).setContentIntent(pi).setCategory(Notification.CATEGORY_STATUS);
            nm.notify(NOTIF_ID, b.build());
            final String toast = ok ? ("已下载：" + filename + "（" + bytes + " 字节，保存到 App 下载目录）") : text;
            postToast(ctx, toast);
        } catch (Throwable ignored) {}
    }

    private static void postToast(final Context ctx, final String msg) {
        try {
            new Handler(Looper.getMainLooper()).post(new Runnable() { @Override public void run() {
                try { Toast.makeText(ctx, msg, Toast.LENGTH_LONG).show(); } catch (Throwable ignored) {}
            } });
        } catch (Throwable ignored) {}
    }

    private static int readAnnouncePort(File f) {
        try (BufferedReader r = new BufferedReader(new FileReader(f))) {
            String line;
            while ((line = r.readLine()) != null) {
                if (line.startsWith("QZ_PORT=")) {
                    try { return Integer.parseInt(line.substring(8).trim()); } catch (Exception ignored) {}
                }
            }
        } catch (Exception ignored) {}
        return 0;
    }

    private static String readAnnounceToken(File f) {
        try (BufferedReader r = new BufferedReader(new FileReader(f))) {
            String line;
            while ((line = r.readLine()) != null) {
                if (line.startsWith("QZ_TOKEN=")) return line.substring(9).trim();
            }
        } catch (Exception ignored) {}
        return null;
    }

    private static String readLimitedUtf8(InputStream in) throws IOException {
        if (in == null) return "";
        ByteArrayOutputStream out = new ByteArrayOutputStream();
        byte[] buf = new byte[4096];
        int n;
        while ((n = in.read(buf)) >= 0) {
            if (out.size() + n > 256 * 1024) throw new IOException("核心响应过大");
            out.write(buf, 0, n);
        }
        return new String(out.toByteArray(), StandardCharsets.UTF_8);
    }

    /** Strictly call the app's own loopback core endpoint; never any external URL or redirect. */
    private static JSONObject coreDownload(Context ctx, String url) throws Exception {
        File announce = new File(ctx.getFilesDir(), "announce.txt");
        int port = readAnnouncePort(announce);
        String token = readAnnounceToken(announce);
        if (port <= 0 || token == null || token.isEmpty()) throw new IOException("核心服务未就绪，请稍后重试");
        File dir = ctx.getExternalFilesDir(Environment.DIRECTORY_DOWNLOADS);
        if (dir == null) throw new IOException("App 下载目录不可用");
        if (!dir.exists() && !dir.mkdirs()) throw new IOException("无法创建 App 下载目录");
        String destDir = dir.getCanonicalPath();
        JSONObject body = new JSONObject();
        body.put("url", url);
        body.put("dest_dir", destDir);
        body.put("max_bytes", MAX_BYTES);
        body.put("timeout_ms", 120000);
        byte[] payload = body.toString().getBytes(StandardCharsets.UTF_8);
        HttpURLConnection c = null;
        try {
            URL u = new URL("http://127.0.0.1:" + port + "/api/browser-download");
            c = (HttpURLConnection) u.openConnection(Proxy.NO_PROXY);
            c.setConnectTimeout(8000);
            c.setReadTimeout(135000);
            c.setUseCaches(false);
            c.setInstanceFollowRedirects(false);
            c.setRequestMethod("POST");
            c.setDoOutput(true);
            c.setRequestProperty("Content-Type", "application/json; charset=utf-8");
            c.setRequestProperty("x-qz-token", token);
            c.setFixedLengthStreamingMode(payload.length);
            OutputStream os = c.getOutputStream();
            try { os.write(payload); } finally { os.close(); }
            int code = c.getResponseCode();
            String text = readLimitedUtf8(code >= 200 && code < 300 ? c.getInputStream() : c.getErrorStream());
            JSONObject r;
            try { r = new JSONObject(text); } catch (Throwable t) { r = new JSONObject(); }
            if (code < 200 || code >= 300) {
                String e = r.optString("error", "");
                if (e.isEmpty()) e = "下载失败（核心返回 HTTP " + code + "）";
                throw new IOException(e);
            }
            if (!r.optBoolean("ok", false)) throw new IOException(r.optString("error", "下载失败"));
            return r;
        } finally {
            if (c != null) try { c.disconnect(); } catch (Throwable ignored) {}
        }
    }

    private static void downloadInBackground(final Context ctx, final String url) {
        try {
            JSONObject r = coreDownload(ctx, url);
            String filename = r.optString("filename", "download.bin");
            long bytes = r.optLong("bytes", 0);
            String sha = r.optString("sha256", "");
            String mime = r.optString("mime", "");
            notifyResult(ctx, true, filename, bytes, sha, mime);
        } catch (Throwable t) {
            String msg = QzAccessibilityService.safeMsg(t);
            if (msg == null || msg.isEmpty()) msg = "下载失败";
            if (!msg.startsWith("下载") && !msg.contains("上限") && !msg.contains("不允许") && !msg.contains("超时")) msg = "下载失败：" + msg;
            notifyResult(ctx, false, "", 0, "", msg);
        }
    }

    /** Validate locally + start the authenticated core download; returns immediate {ok, message} or {ok:false,error}. */
    public static JSONObject start(final Context ctx, String url, String userAgent, String contentDisposition, String mimetype, long contentLength) {
        JSONObject o = new JSONObject();
        try {
            if (url == null || url.trim().isEmpty()) return err("下载失败：链接为空");
            Uri u = Uri.parse(url.trim());
            String scheme = u.getScheme() == null ? "" : u.getScheme().toLowerCase(Locale.ROOT);
            if (!"https".equals(scheme)) return err("下载失败：仅支持公网 https 链接（不支持 http/blob/data 下载）");
            if (!BrowserActivity.isAllowedTopLevel(u)) return err("下载失败：链接不允许（仅公网 https，禁止回环/私网/本地域名/凭据）");
            if (contentLength > MAX_BYTES) {
                return err("下载失败：文件过大（" + contentLength + " 字节，上限 200MB）");
            }
            if (!new File(ctx.getFilesDir(), "announce.txt").exists()) return err("下载失败：核心服务未就绪，请稍后重试");
            String filename = filenameFromDisposition(contentDisposition);
            if (filename.isEmpty()) filename = filenameFromUrl(u);
            if (filename.isEmpty()) filename = "download.bin";
            final Context app = ctx.getApplicationContext();
            final String targetUrl = url.trim();
            Thread t = new Thread(new Runnable() { @Override public void run() { downloadInBackground(app, targetUrl); } }, "qz-browser-download");
            t.setDaemon(true);
            t.start();
            o.put("ok", true);
            o.put("started", true);
            o.put("filename", filename);
            o.put("message", "已开始下载：" + filename + "（轻舟核心安全下载到 App 下载目录，完成后通知；最大 200MB）");
            return o;
        } catch (Throwable t) {
            return err("下载失败：" + QzAccessibilityService.safeMsg(t));
        }
    }

    private static JSONObject err(String msg) {
        JSONObject o = new JSONObject();
        try { o.put("ok", false); o.put("error", msg); } catch (Throwable ignored) {}
        return o;
    }
}
