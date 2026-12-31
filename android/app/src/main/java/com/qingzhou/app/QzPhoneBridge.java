package com.qingzhou.app;

import android.accessibilityservice.AccessibilityServiceInfo;
import android.app.KeyguardManager;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.content.pm.ResolveInfo;
import android.graphics.Bitmap;
import android.graphics.Canvas;
import android.graphics.Color;
import android.graphics.Paint;
import android.os.Build;
import android.util.DisplayMetrics;
import android.view.Display;
import android.view.WindowManager;
import android.os.PowerManager;
import android.provider.Settings;
import android.util.Base64;
import android.view.accessibility.AccessibilityManager;

import org.json.JSONArray;
import org.json.JSONObject;

import java.io.BufferedInputStream;
import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.FileOutputStream;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.InetAddress;
import java.net.ServerSocket;
import java.net.Socket;
import java.nio.charset.StandardCharsets;
import java.text.Normalizer;
import java.security.SecureRandom;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;

/**
 * v30: token-protected loopback HTTP bridge between the Rust core and the
 * Android accessibility/MediaProjection implementation. Only 127.0.0.1 is
 * bound; every request needs the per-process random token written to the
 * app-private filesDir/phone_bridge.json. Not exposed to the WebView or any
 * third-party page.
 */
public final class QzPhoneBridge {
    private static final String TAG = "QzPhoneBridge";
    private static volatile boolean running = false;
    private static ServerSocket server;
    private static volatile int port = 0;
    private static volatile String token = null;
    private static Context app;

    static synchronized void start(Context ctx) {
        if (ctx == null) return;
        app = ctx.getApplicationContext();
        QzScreenCapture.init(app);
        if (running && server != null && !server.isClosed()) {
            writeInfo(app);
            return;
        }
        try {
            ServerSocket ss = new ServerSocket(0, 16, InetAddress.getByName("127.0.0.1"));
            server = ss;
            port = ss.getLocalPort();
            token = randomToken();
            running = true;
            writeInfo(app);
            Thread t = new Thread(new Runnable() {
                @Override public void run() { acceptLoop(); }
            }, "qz-phone-bridge");
            t.setDaemon(true);
            t.start();
        } catch (Throwable e) {
            running = false;
            server = null;
            token = null;
        }
    }

    static synchronized void stop(Context ctx) {
        running = false;
        try { if (server != null) server.close(); } catch (Throwable ignored) {}
        server = null;
        port = 0;
        token = null;
        if (ctx != null) {
            try { new File(ctx.getFilesDir(), "phone_bridge.json").delete(); } catch (Throwable ignored) {}
        }
    }

    static boolean isRunning() { return running && server != null && !server.isClosed(); }

    private static String randomToken() throws Exception {
        SecureRandom rnd = new SecureRandom();
        byte[] b = new byte[24];
        rnd.nextBytes(b);
        StringBuilder sb = new StringBuilder();
        for (byte x : b) sb.append(String.format(Locale.ROOT, "%02x", x & 0xff));
        return sb.toString();
    }

    private static void writeInfo(Context ctx) {
        try {
            File dir = ctx.getFilesDir();
            File tmp = new File(dir, "phone_bridge.json.tmp");
            File out = new File(dir, "phone_bridge.json");
            JSONObject o = new JSONObject();
            o.put("port", port);
            o.put("token", token);
            byte[] data = o.toString().getBytes(StandardCharsets.UTF_8);
            FileOutputStream fo = new FileOutputStream(tmp);
            try { fo.write(data); fo.getFD().sync(); } finally { fo.close(); }
            if (out.exists()) out.delete();
            if (!tmp.renameTo(out)) { tmp.delete(); }
        } catch (Throwable ignored) {}
    }

    private static void acceptLoop() {
        while (running) {
            try {
                final Socket sock = server.accept();
                Thread t = new Thread(new Runnable() {
                    @Override public void run() { handleSocket(sock); }
                }, "qz-phone-conn");
                t.setDaemon(true);
                t.start();
            } catch (Throwable e) {
                if (!running) break;
                try { Thread.sleep(20); } catch (InterruptedException ie) { break; }
            }
        }
    }

    private static String readLine(InputStream in, int[] budget) throws Exception {
        ByteArrayOutputStream bos = new ByteArrayOutputStream();
        while (budget[0] > 0) {
            int c = in.read();
            if (c < 0) break;
            budget[0]--;
            if (c == '\n') break;
            if (c != '\r') bos.write(c);
            if (bos.size() > 8192) break;
        }
        return bos.toString("UTF-8");
    }

    private static void handleSocket(Socket sock) {
        try {
            sock.setSoTimeout(8000);
            InputStream in = new BufferedInputStream(sock.getInputStream());
            OutputStream out = sock.getOutputStream();
            int[] budget = new int[]{ 64 * 1024 };
            String requestLine = readLine(in, budget);
            if (requestLine == null || requestLine.length() == 0) { sock.close(); return; }
            String[] parts = requestLine.split(" ");
            String method = parts.length > 0 ? parts[0] : "";
            String path = parts.length > 1 ? parts[1] : "/";
            int q = path.indexOf('?');
            if (q >= 0) path = path.substring(0, q);
            Map<String, String> headers = new HashMap<String, String>();
            while (true) {
                String line = readLine(in, budget);
                if (line == null || line.length() == 0) break;
                int idx = line.indexOf(':');
                if (idx > 0) headers.put(line.substring(0, idx).trim().toLowerCase(Locale.ROOT), line.substring(idx + 1).trim());
            }
            int cl = 0;
            try { String s = headers.get("content-length"); if (s != null) cl = Integer.parseInt(s); } catch (Throwable ignored) {}
            if (cl < 0 || cl > 256 * 1024) { respond(out, 400, jsonError("请求体过大").toString()); sock.close(); return; }
            byte[] body = new byte[cl];
            int off = 0;
            while (off < cl) {
                int n = in.read(body, off, cl - off);
                if (n <= 0) break;
                off += n;
            }
            String provided = headers.get("x-qz-bridge-token");
            String expected = token;
            if (expected == null || provided == null || !constantTimeEquals(provided, expected)) {
                respond(out, 401, jsonError("bad token").toString());
                sock.close();
                return;
            }
            JSONObject bodyJson = new JSONObject();
            if (cl > 0) {
                try { bodyJson = new JSONObject(new String(body, 0, off, StandardCharsets.UTF_8)); } catch (Throwable ignored) {}
            }
            JSONObject result;
            try {
                result = route(method, path, bodyJson);
            } catch (Throwable t) {
                result = jsonError("手机端处理失败：" + QzAccessibilityService.safeMsg(t));
            }
            respond(out, 200, result.toString());
        } catch (Throwable ignored) {
        } finally {
            try { sock.close(); } catch (Throwable ignored) {}
        }
    }

    private static boolean constantTimeEquals(String a, String b) {
        if (a == null || b == null) return false;
        byte[] x = a.getBytes(StandardCharsets.UTF_8);
        byte[] y = b.getBytes(StandardCharsets.UTF_8);
        int diff = x.length ^ y.length;
        for (int i = 0; i < Math.max(x.length, y.length); i++) {
            int xv = i < x.length ? x[i] : 0;
            int yv = i < y.length ? y[i] : 0;
            diff |= xv ^ yv;
        }
        return diff == 0;
    }

    private static JSONObject jsonError(String msg) {
        JSONObject o = new JSONObject();
        try { o.put("ok", false); o.put("error", msg); } catch (Throwable ignored) {}
        return o;
    }

    private static void respond(OutputStream out, int status, String body) throws Exception {
        byte[] b = body.getBytes(StandardCharsets.UTF_8);
        String head = "HTTP/1.1 " + status + (status == 200 ? " OK" : " Error") + "\r\n"
                + "Content-Type: application/json; charset=utf-8\r\n"
                + "Content-Length: " + b.length + "\r\n"
                + "Cache-Control: no-store\r\n"
                + "Connection: close\r\n\r\n";
        out.write(head.getBytes(StandardCharsets.UTF_8));
        out.write(b);
        out.flush();
    }

    private static JSONObject route(String method, String path, JSONObject body) throws Exception {
        if ("GET".equals(method) && "/status".equals(path)) return statusJson();
        if ("POST".equals(method) && "/snapshot".equals(path)) return snapshotJson();
        if ("POST".equals(method) && "/action".equals(path)) return actionJson(body);
        if ("POST".equals(method) && "/screenshot".equals(path)) return screenshotJson();
        if ("POST".equals(method) && "/stop".equals(path)) {
            QzScreenCapture.stop(app);
            JSONObject o = new JSONObject();
            o.put("ok", true);
            return o;
        }
        if ("POST".equals(method) && "/overlay/hide".equals(path)) return QzOverlay.bridgeHide(app);
        if ("POST".equals(method) && "/overlay/restore".equals(path)) return QzOverlay.bridgeRestore(app);
        if ("POST".equals(method) && "/overlay/status".equals(path)) return QzOverlay.status(app);
        if (path != null && path.startsWith("/shizuku/")) {
            return QzShizuku.route(app, path, body);
        }
        if (path != null && path.startsWith("/browser/")) {
            return BrowserActivity.bridgeRoute(app, path, body);
        }
        return jsonError("未知接口");
    }

    private static boolean accessibilityEnabled() {
        try {
            if (app == null) return false;
            AccessibilityManager am = (AccessibilityManager) app.getSystemService(Context.ACCESSIBILITY_SERVICE);
            if (am == null || !am.isEnabled()) return false;
            String enabled = Settings.Secure.getString(app.getContentResolver(), Settings.Secure.ENABLED_ACCESSIBILITY_SERVICES);
            if (enabled == null) return false;
            String pkg = app.getPackageName();
            return enabled.contains(pkg + "/" + QzAccessibilityService.class.getName())
                    || enabled.contains(pkg + "/." + QzAccessibilityService.class.getSimpleName());
        } catch (Throwable t) {
            return false;
        }
    }

    private static JSONObject statusJson() throws Exception {
        JSONObject o = new JSONObject();
        o.put("ok", true);
        o.put("available", true);
        o.put("accessibility_enabled", accessibilityEnabled());
        o.put("accessibility_connected", QzAccessibilityService.isConnected());
        o.put("media_projection_active", QzScreenCapture.isActive());
        o.put("media_projection_per_capture", true);
        o.put("media_projection_error", QzScreenCapture.lastError());
        o.put("shizuku_available", false);
        o.put("shizuku_running", false);
        o.put("shizuku_authorized", false);
        o.put("foreground_package", QzAccessibilityService.getLastPackage());
        o.put("foreground_activity", QzAccessibilityService.getLastActivity());
        o.put("window_title", QzAccessibilityService.getLastTitle());
        boolean locked = false;
        try {
            if (app != null) {
                KeyguardManager km = (KeyguardManager) app.getSystemService(Context.KEYGUARD_SERVICE);
                locked = km != null && km.isKeyguardLocked();
            }
        } catch (Throwable ignored) {}
        o.put("screen_locked", locked);
        if (app != null) {
            o.put("pip_supported", MainActivity.isPipSupported(app));
            o.put("pip_active", MainActivity.isPipActive());
            int[] pb = MainActivity.refreshPipBounds(app);
            if (pb != null) {
                JSONArray pa = new JSONArray(); pa.put(pb[0]); pa.put(pb[1]); pa.put(pb[2]); pa.put(pb[3]);
                o.put("pip_bounds", pa);
            }
            JSONObject ov = QzOverlay.status(app);
            o.put("overlay_permission", ov.optBoolean("permission", false));
            o.put("overlay_enabled", ov.optBoolean("enabled", false));
            o.put("overlay_visible", ov.optBoolean("visible", false));
            o.put("overlay_panel_open", ov.optBoolean("panel_open", false));
            o.put("overlay_paused", ov.optBoolean("paused", false));
        }
        return o;
    }

    private static JSONObject snapshotJson() throws Exception {
        QzAccessibilityService svc = QzAccessibilityService.get();
        if (svc == null) return jsonError("无障碍服务未连接，请先在系统设置中开启轻舟无障碍服务");
        return svc.buildSnapshot();
    }

    private static int intArg(JSONObject o, String key, int def) {
        try { return o.has(key) ? o.getInt(key) : def; } catch (Throwable t) { return def; }
    }

    private static String strArg(JSONObject o, String key) {
        try { return o.optString(key, ""); } catch (Throwable t) { return ""; }
    }

    private static JSONObject actionJson(JSONObject body) throws Exception {
        QzAccessibilityService svc = QzAccessibilityService.get();
        if (svc == null) return jsonError("无障碍服务未连接，请先在系统设置中开启轻舟无障碍服务");
        String action = strArg(body, "action");
        JSONObject o = new JSONObject();
        if ("tap".equals(action)) {
            boolean ok = svc.tapAt(intArg(body, "x", 0), intArg(body, "y", 0), 60);
            if (!ok) return jsonError("点击手势发送失败（无障碍服务未就绪或系统拒绝）");
            o.put("ok", true);
            o.put("message", "tap 已发送");
            return o;
        }
        if ("long_press".equals(action)) {
            long duration = intArg(body, "duration_ms", 600);
            boolean ok = svc.tapAt(intArg(body, "x", 0), intArg(body, "y", 0), Math.max(200, Math.min(3000, duration)));
            if (!ok) return jsonError("长按手势发送失败（无障碍服务未就绪或系统拒绝）");
            o.put("ok", true);
            o.put("message", "long_press 已发送");
            return o;
        }
        if ("swipe".equals(action)) {
            long duration = intArg(body, "duration_ms", 300);
            boolean ok = svc.swipe(intArg(body, "x1", 0), intArg(body, "y1", 0), intArg(body, "x2", 0), intArg(body, "y2", 0), Math.max(50, Math.min(3000, duration)));
            if (!ok) return jsonError("滑动手势发送失败（无障碍服务未就绪或系统拒绝）");
            o.put("ok", true);
            o.put("message", "swipe 已发送");
            return o;
        }
        if ("input".equals(action)) {
            String text = strArg(body, "text");
            boolean clear = false;
            try { clear = body.optBoolean("clear", false); } catch (Throwable ignored) {}
            boolean ok = svc.inputAt(intArg(body, "x", 0), intArg(body, "y", 0), text, clear);
            if (!ok) return jsonError("输入失败：未找到可编辑输入框或设置文字被系统拒绝（请重新 phone_snapshot）");
            o.put("ok", true);
            o.put("message", "input 已完成");
            return o;
        }
        if ("key".equals(action)) {
            String key = strArg(body, "key");
            if (!svc.performKey(key)) return jsonError("系统按键发送失败或不受支持：" + key);
            o.put("ok", true);
            o.put("message", "key 已发送");
            return o;
        }
        if ("resolve_app".equals(action)) {
            return resolveAppTarget(strArg(body, "package"), strArg(body, "app_name"));
        }
        if ("open_app".equals(action)) {
            return openAppJson(strArg(body, "package"), strArg(body, "app_name"));
        }
        return jsonError("不支持的动作：" + action);
    }

    /** v37: normalized app-name matching (NFKC full/half-width, trim, whitespace, case, exact-first, multi-candidate list). */
    private static String normAppName(String s) {
        if (s == null) return "";
        try {
            String n = Normalizer.normalize(s, Normalizer.Form.NFKC);
            return n.replaceAll("[\\s\\u3000]+", "").trim().toLowerCase(Locale.ROOT);
        } catch (Throwable t) {
            return s.replaceAll("[\\s\\u3000]+", "").trim().toLowerCase(Locale.ROOT);
        }
    }

    private static JSONObject multiCandidateError(String prefix, List<String[]> cands) {
        StringBuilder sb = new StringBuilder(prefix).append("：");
        JSONArray arr = new JSONArray();
        for (int i = 0; i < cands.size(); i++) {
            if (i > 0) sb.append("、");
            String p = cands.get(i)[0];
            String l = cands.get(i)[1];
            sb.append(l).append("（").append(p).append("）");
            try { JSONObject c = new JSONObject(); c.put("package", p); c.put("label", l); arr.put(c); } catch (Throwable ignored) {}
        }
        sb.append("；请改用 package 包名");
        JSONObject o = new JSONObject();
        try { o.put("ok", false); o.put("error", sb.toString()); o.put("candidates", arr); } catch (Throwable ignored) {}
        return o;
    }

    /** v35 review: resolve app_name/package WITHOUT launching; Rust checks resolved package first. */
    private static JSONObject resolveAppTarget(String pkg, String appName) throws Exception {
        if (app == null) return jsonError("应用上下文不可用");
        PackageManager pm = app.getPackageManager();
        String target = pkg == null ? "" : pkg.trim();
        if (target.isEmpty() && appName != null && appName.trim().length() > 0) {
            String wantNorm = normAppName(appName);
            if (wantNorm.isEmpty()) return jsonError("应用名不能为空");
            Intent main = new Intent(Intent.ACTION_MAIN);
            main.addCategory(Intent.CATEGORY_LAUNCHER);
            List<ResolveInfo> list = pm.queryIntentActivities(main, 0);
            List<String[]> exact = new ArrayList<>();
            List<String[]> partial = new ArrayList<>();
            HashMap<String, Boolean> seenExact = new HashMap<>();
            HashMap<String, Boolean> seenPartial = new HashMap<>();
            for (ResolveInfo ri : list) {
                if (ri == null || ri.activityInfo == null) continue;
                String p = ri.activityInfo.packageName;
                if (p == null || p.isEmpty()) continue;
                CharSequence labelSeq = null;
                try { labelSeq = ri.loadLabel(pm); } catch (Throwable ignored) {}
                String l = labelSeq == null ? "" : labelSeq.toString();
                String ln = normAppName(l);
                String pn = normAppName(p);
                if (ln.equals(wantNorm) || pn.equals(wantNorm) || p.equalsIgnoreCase(appName.trim())) {
                    if (!seenExact.containsKey(p)) {
                        seenExact.put(p, true);
                        exact.add(new String[]{p, l.isEmpty() ? p : l});
                    }
                } else if (ln.contains(wantNorm)) {
                    if (!seenPartial.containsKey(p)) {
                        seenPartial.put(p, true);
                        partial.add(new String[]{p, l.isEmpty() ? p : l});
                    }
                }
            }
            if (exact.size() == 1) target = exact.get(0)[0];
            else if (exact.size() > 1) return multiCandidateError("匹配到多个同名应用", exact);
            else if (partial.size() == 1) target = partial.get(0)[0];
            else if (partial.size() > 1) return multiCandidateError("匹配到多个名称相近的应用", partial);
        }
        if (target.isEmpty()) return jsonError("未找到匹配的应用：" + appName);
        JSONObject o = new JSONObject();
        o.put("ok", true);
        o.put("package", target);
        return o;
    }

    private static JSONObject openAppJson(String pkg, String appName) throws Exception {
        JSONObject resolved = resolveAppTarget(pkg, appName);
        if (!resolved.optBoolean("ok", false)) return resolved;
        String target = resolved.optString("package", "");
        if (app == null) return jsonError("应用上下文不可用");
        PackageManager pm = app.getPackageManager();
        Intent launch = pm.getLaunchIntentForPackage(target);
        if (launch == null) return jsonError("应用没有可启动的界面或尚未安装：" + target);
        launch.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
        try {
            MainActivity.enterPipBeforeExternalLaunch(app);
            app.startActivity(launch);
        } catch (Throwable t) {
            return jsonError("打开应用失败（系统可能限制后台启动）：" + QzAccessibilityService.safeMsg(t));
        }
        JSONObject o = new JSONObject();
        o.put("ok", true);
        o.put("package", target);
        o.put("message", "已打开 " + target);
        return o;
    }

    private static JSONObject screenshotJson() throws Exception {
        Bitmap bmp = null;
        String lastErr = null;
        QzAccessibilityService svc = QzAccessibilityService.get();
        if (svc != null && Build.VERSION.SDK_INT >= 30) {
            final CountDownLatch latch = new CountDownLatch(1);
            final Bitmap[] holder = new Bitmap[1];
            final String[] err = new String[1];
            svc.takeShotAsync(new QzAccessibilityService.ShotCallback() {
                @Override public void onShot(Bitmap bitmap, String error) {
                    holder[0] = bitmap;
                    err[0] = error;
                    latch.countDown();
                }
            });
            try { latch.await(4, TimeUnit.SECONDS); } catch (InterruptedException ignored) {}
            bmp = holder[0];
            lastErr = err[0];
        }
        if (bmp == null) {
            // v30: fresh consent + one VirtualDisplay per MediaProjection capture
            // (Android 14+ consent is single-session/single-use).
            try { bmp = QzScreenCapture.captureWithFreshConsent(app, 60000); }
            catch (Throwable t) {
                String mpErr = QzAccessibilityService.safeMsg(t);
                String base = (lastErr != null && lastErr.length() > 0) ? lastErr : "";
                lastErr = base.length() > 0 ? (base + "；MediaProjection：" + mpErr) : mpErr;
            }
        }
        if (bmp == null) {
            String msg = lastErr != null && lastErr.length() > 0 ? lastErr : "截图失败：无障碍截图不可用，且 MediaProjection 未授权/被拒绝";
            return jsonError(msg);
        }
        try {
            int width = bmp.getWidth();
            int height = bmp.getHeight();
            if (width <= 0 || height <= 0) return jsonError("截图失败：空图像");
            boolean allBlack = true;
            int stepX = Math.max(1, width / 24);
            int stepY = Math.max(1, height / 24);
            outer:
            for (int y = 0; y < height; y += stepY) {
                for (int x = 0; x < width; x += stepX) {
                    int px = bmp.getPixel(x, y);
                    int rgb = px & 0x00FFFFFF;
                    if (rgb != 0) { allBlack = false; break outer; }
                }
            }
            if (allBlack) {
                return jsonError("截图全黑：可能受 FLAG_SECURE 保护、屏幕关闭或系统限制，无法获取屏幕内容");
            }
            boolean maskedPip = false;
            if (MainActivity.isPipActive()) {
                int[] pb = MainActivity.refreshPipBounds(app);
                if (pb == null || pb[2] <= pb[0] || pb[3] <= pb[1]) {
                    return jsonError("画中画小窗显示中，无法保证截图不含小窗（未取得小窗区域）；请先展开或关闭画中画后重试");
                }
                Bitmap mutable = bmp;
                if (!mutable.isMutable()) {
                    mutable = bmp.copy(Bitmap.Config.ARGB_8888, true);
                    if (mutable == null) return jsonError("画中画遮罩失败：无法复制截图");
                    bmp.recycle();
                    bmp = mutable;
                }
                // v37 fix: use the REAL display size, not app Resources (which shrink to the PiP window).
                int screenW = width, screenH = height;
                try {
                    WindowManager wm = (WindowManager) app.getSystemService(Context.WINDOW_SERVICE);
                    if (wm != null) {
                        if (Build.VERSION.SDK_INT >= 30) {
                            android.graphics.Rect full = wm.getMaximumWindowMetrics().getBounds();
                            if (full.width() > 0 && full.height() > 0) { screenW = full.width(); screenH = full.height(); }
                        } else {
                            Display dd = wm.getDefaultDisplay();
                            DisplayMetrics rdm = new DisplayMetrics();
                            dd.getRealMetrics(rdm);
                            if (rdm.widthPixels > 0 && rdm.heightPixels > 0) { screenW = rdm.widthPixels; screenH = rdm.heightPixels; }
                        }
                    }
                } catch (Throwable ignored) {}
                float sx = width / (float) Math.max(1, screenW);
                float sy = height / (float) Math.max(1, screenH);
                float l = Math.max(0f, pb[0] * sx);
                float t = Math.max(0f, pb[1] * sy);
                float r = Math.min(width, pb[2] * sx);
                float btm = Math.min(height, pb[3] * sy);
                if (r <= l || btm <= t) return jsonError("画中画遮罩失败：小窗区域无效；请先展开或关闭画中画后重试");
                Canvas cv = new Canvas(bmp);
                Paint paint = new Paint();
                paint.setColor(Color.BLACK);
                paint.setStyle(Paint.Style.FILL);
                cv.drawRect(l, t, r, btm, paint);
                maskedPip = true;
            }
            ByteArrayOutputStream bos = new ByteArrayOutputStream();
            bmp.compress(Bitmap.CompressFormat.PNG, 100, bos);
            byte[] png = bos.toByteArray();
            if (png.length > 4 * 1024 * 1024) return jsonError("截图过大（超过 4MB）");
            String b64 = Base64.encodeToString(png, Base64.NO_WRAP);
            JSONObject o = new JSONObject();
            o.put("ok", true);
            o.put("base64", b64);
            o.put("width", width);
            o.put("height", height);
            if (maskedPip) {
                o.put("masked", true);
                o.put("masked_note", "已遮罩画中画区域（黑色矩形）");
            }
            return o;
        } finally {
            try { bmp.recycle(); } catch (Throwable ignored) {}
        }
    }
}
