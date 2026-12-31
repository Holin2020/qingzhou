package com.qingzhou.app;

import android.app.Activity;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.graphics.Bitmap;
import android.graphics.BitmapFactory;
import android.graphics.Canvas;
import android.graphics.Color;
import android.graphics.Paint;
import android.os.Build;
import android.os.Handler;
import android.os.IBinder;
import android.os.Looper;
import android.os.ParcelFileDescriptor;
import android.util.Base64;
import android.util.DisplayMetrics;
import android.view.Display;
import android.view.WindowManager;
import android.widget.Toast;

import org.json.JSONObject;

import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.InputStream;
import java.nio.charset.StandardCharsets;
import java.util.concurrent.atomic.AtomicBoolean;

import moe.shizuku.server.IRemoteProcess;
import moe.shizuku.server.IShizukuService;
import rikka.shizuku.Shizuku;

/**
 * v38: optional, default-off Shizuku client integration. Only the client SDK
 * (api/provider + aidl/shared classes) is bundled; the Shizuku app/service is
 * installed and started by the user separately. No shell is exposed: the only
 * remote command is the fixed, no-shell argv {"/system/bin/screencap", "-p"}.
 *
 * Lazy: when disabled no SDK method/listener is touched; setEnabled(false)
 * removes our listeners. While enabled, status queries register three SDK
 * listeners once (no polling thread); disabled again removes them.
 */
public final class QzShizuku {
    // Official SDK constant: ShizukuProvider.MANAGER_APPLICATION_ID == "moe.shizuku.privileged.api".
    public static final String PACKAGE = rikka.shizuku.ShizukuProvider.MANAGER_APPLICATION_ID;
    static {
        if (!PACKAGE.equals("moe.shizuku.privileged.api")) {
            throw new AssertionError("QzShizuku.PACKAGE must equal ShizukuProvider.MANAGER_APPLICATION_ID (moe.shizuku.privileged.api)");
        }
    }
    public static final int MAX_SCREENSHOT_BYTES = 4 * 1024 * 1024;
    private static final int MAX_DIM = 20000;
    private static final long SCREENCAP_TIMEOUT_MS = 15000L;
    private static final Handler MAIN = new Handler(Looper.getMainLooper());
    private static volatile boolean enabled = false;
    private static volatile boolean listenersRegistered = false;
    private static volatile String lastEvent = "";
    private static volatile String lastMessage = "";
    private static volatile boolean lastPermissionGranted = false;

    private QzShizuku() {}

    /** SDK listener objects live in a nested holder so disabled paths never initialize SDK listener types. */
    private static final class Holders {
        static final Shizuku.OnBinderReceivedListener RECEIVED = new Shizuku.OnBinderReceivedListener() {
            @Override public void onBinderReceived() {
                lastEvent = "binder_received";
                lastMessage = "Shizuku 服务已连接";
            }
        };
        static final Shizuku.OnBinderDeadListener DEAD = new Shizuku.OnBinderDeadListener() {
            @Override public void onBinderDead() {
                lastEvent = "binder_dead";
                lastMessage = "Shizuku 服务已断开（可能已停止或重启），请重新启动 Shizuku 并刷新状态";
            }
        };
        static final Shizuku.OnRequestPermissionResultListener PERM = new Shizuku.OnRequestPermissionResultListener() {
            @Override public void onRequestPermissionResult(int requestCode, int grantResult) {
                lastPermissionGranted = grantResult == PackageManager.PERMISSION_GRANTED;
                if (lastPermissionGranted) {
                    lastEvent = "permission_granted";
                    lastMessage = "Shizuku 授权已允许";
                } else {
                    lastEvent = "permission_denied";
                    lastMessage = "Shizuku 授权被拒绝，请重新点击请求授权";
                }
            }
        };
    }

    private static void ensureListeners() {
        if (!enabled || listenersRegistered) return;
        try {
            Shizuku.addBinderReceivedListenerSticky(Holders.RECEIVED);
            Shizuku.addBinderDeadListener(Holders.DEAD);
            Shizuku.addRequestPermissionResultListener(Holders.PERM);
            listenersRegistered = true;
        } catch (Throwable ignored) {}
    }

    private static void removeListenersIfAny() {
        if (!listenersRegistered) return;
        listenersRegistered = false;
        try { Shizuku.removeBinderReceivedListener(Holders.RECEIVED); } catch (Throwable ignored) {}
        try { Shizuku.removeBinderDeadListener(Holders.DEAD); } catch (Throwable ignored) {}
        try { Shizuku.removeRequestPermissionResultListener(Holders.PERM); } catch (Throwable ignored) {}
    }

    /** Called from UI config sync / backup import. false removes listeners without touching SDK when never enabled. */
    static void setEnabled(Context ctx, boolean on) {
        enabled = on;
        if (!on) {
            removeListenersIfAny();
            lastEvent = "";
            lastMessage = "";
        }
    }

    static boolean isEnabled() { return enabled; }

    static boolean isInstalled(Context ctx) {
        try {
            if (ctx == null) return false;
            ctx.getPackageManager().getPackageInfo(PACKAGE, 0);
            return true;
        } catch (Throwable t) { return false; }
    }

    private static JSONObject err(String msg) {
        JSONObject o = new JSONObject();
        try { o.put("ok", false); o.put("error", msg); } catch (Throwable ignored) {}
        return o;
    }

    /** Status: disabled / not_installed / not_running / not_authorized / authorized (+ error). */
    static JSONObject statusJson(Context ctx, boolean enabledFromCore) {
        JSONObject o = new JSONObject();
        try {
            Context app = ctx.getApplicationContext();
            if (!enabledFromCore) {
                setEnabled(app, false);
                o.put("ok", true);
                o.put("supported", true);
                o.put("enabled", false);
                o.put("installed", isInstalled(app));
                o.put("running", false);
                o.put("authorized", false);
                o.put("state", "disabled");
                o.put("label", "未启用");
                o.put("version", 0);
                return o;
            }
            enabled = true;
            ensureListeners();
            boolean installed = isInstalled(app);
            boolean running = false;
            boolean authorized = false;
            int version = 0;
            String error = "";
            if (installed) {
                try { running = Shizuku.pingBinder(); } catch (Throwable t) { error = QzAccessibilityService.safeMsg(t); }
                if (running) {
                    try { version = Shizuku.getVersion(); } catch (Throwable ignored) {}
                    try { authorized = Shizuku.checkSelfPermission() == PackageManager.PERMISSION_GRANTED; }
                    catch (Throwable t) { authorized = false; error = QzAccessibilityService.safeMsg(t); }
                }
            }
            String state;
            String label;
            String message = lastMessage;
            if (!installed) {
                state = "not_installed"; label = "未安装";
                if (message == null || message.isEmpty()) message = "未检测到 Shizuku App；请自行安装官方 Shizuku 后重试（本应用不下载/不捆绑）";
            } else if (!running) {
                state = "not_running"; label = "已安装未运行";
                if (message == null || message.isEmpty()) message = "Shizuku 服务未运行；请通过无线调试或电脑 ADB 启动 Shizuku（每次重启手机需重新激活）";
            } else if (!authorized) {
                state = "not_authorized"; label = "未授权";
                if (message == null || message.isEmpty()) message = "Shizuku 未授权；请点击「请求授权」并在系统弹窗中允许";
            } else {
                state = "authorized"; label = "已授权";
            }
            o.put("ok", true);
            o.put("supported", true);
            o.put("enabled", true);
            o.put("installed", installed);
            o.put("running", running);
            o.put("authorized", authorized);
            o.put("state", state);
            o.put("label", label);
            o.put("version", version);
            if (message != null && !message.isEmpty()) o.put("message", message);
            if (lastEvent != null && !lastEvent.isEmpty()) o.put("event", lastEvent);
            if (!error.isEmpty()) o.put("error", error);
            return o;
        } catch (Throwable t) {
            return err("读取 Shizuku 状态失败：" + QzAccessibilityService.safeMsg(t));
        }
    }

    /** Official SDK permission request; called on UI thread via MAIN (from bridge/UI helper). */
    static JSONObject requestJson(Context ctx, boolean enabledFromCore) {
        try {
            JSONObject st = statusJson(ctx, enabledFromCore);
            if (!enabledFromCore) return err("请先开启 Shizuku 增强开关，再请求授权");
            String state = st.optString("state", "");
            if ("not_installed".equals(state)) return err("未安装 Shizuku：请自行安装官方 Shizuku App 后重试（本应用不下载/不捆绑）");
            if ("not_running".equals(state)) return err("Shizuku 服务未运行：请先通过无线调试/ADB 启动 Shizuku（每次重启需重新激活）后重试");
            if ("authorized".equals(state)) {
                JSONObject o = new JSONObject();
                o.put("ok", true); o.put("already_granted", true); o.put("message", "Shizuku 已授权");
                return o;
            }
            final Context app = ctx.getApplicationContext();
            Runnable r = new Runnable() { @Override public void run() {
                try {
                    Shizuku.requestPermission(0);
                } catch (Throwable t) {
                    lastEvent = "request_error";
                    lastMessage = "发起 Shizuku 授权请求失败：" + QzAccessibilityService.safeMsg(t);
                }
            } };
            if (Looper.myLooper() == Looper.getMainLooper()) r.run(); else MAIN.post(r);
            JSONObject o = new JSONObject();
            o.put("ok", true); o.put("requested", true); o.put("message", "已发起 Shizuku 授权请求，请在系统弹窗中允许");
            return o;
        } catch (Throwable t) {
            return err("请求 Shizuku 授权失败：" + QzAccessibilityService.safeMsg(t));
        }
    }

    private static int[] realScreenSize(Context ctx, int fallbackW, int fallbackH) {
        int w = fallbackW, h = fallbackH;
        try {
            WindowManager wm = (WindowManager) ctx.getSystemService(Context.WINDOW_SERVICE);
            if (wm != null) {
                if (Build.VERSION.SDK_INT >= 30) {
                    android.graphics.Rect full = wm.getMaximumWindowMetrics().getBounds();
                    if (full.width() > 0 && full.height() > 0) { w = full.width(); h = full.height(); }
                } else {
                    Display dd = wm.getDefaultDisplay();
                    DisplayMetrics rdm = new DisplayMetrics();
                    dd.getRealMetrics(rdm);
                    if (rdm.widthPixels > 0 && rdm.heightPixels > 0) { w = rdm.widthPixels; h = rdm.heightPixels; }
                }
            }
        } catch (Throwable ignored) {}
        return new int[]{w, h};
    }

    /** Decode PNG bounds/validate and (if PiP is active) black-mask the fresh PiP area. */
    private static JSONObject maskAndValidate(Context ctx, byte[] raw) {
        try {
            if (raw == null || raw.length < 8 || raw.length > MAX_SCREENSHOT_BYTES) {
                return err("Shizuku 截图大小无效（空/超过 4MB 上限）");
            }
            byte[] pngMagic = new byte[]{(byte)0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A};
            for (int i = 0; i < 8; i++) if (raw[i] != pngMagic[i]) return err("Shizuku 截图不是有效 PNG");
            int width = ((raw[16] & 0xff) << 24) | ((raw[17] & 0xff) << 16) | ((raw[18] & 0xff) << 8) | (raw[19] & 0xff);
            int height = ((raw[20] & 0xff) << 24) | ((raw[21] & 0xff) << 16) | ((raw[22] & 0xff) << 8) | (raw[23] & 0xff);
            if (width <= 0 || height <= 0 || width > MAX_DIM || height > MAX_DIM) return err("Shizuku 截图宽高无效或超过上限");
            boolean masked = false;
            if (MainActivity.isPipActive()) {
                int[] pb = MainActivity.refreshPipBounds(ctx);
                if (pb == null || pb[2] <= pb[0] || pb[3] <= pb[1]) {
                    return err("画中画小窗显示中，无法保证截图不含小窗（未取得小窗区域）；请先展开或关闭画中画后重试");
                }
                Bitmap decoded = BitmapFactory.decodeByteArray(raw, 0, raw.length);
                if (decoded == null) return err("Shizuku 截图解码失败，无法遮罩画中画区域");
                Bitmap mutable = decoded.copy(Bitmap.Config.ARGB_8888, true);
                decoded.recycle();
                if (mutable == null) return err("画中画遮罩失败：无法复制截图");
                int[] screen = realScreenSize(ctx, width, height);
                float sx = width / (float) Math.max(1, screen[0]);
                float sy = height / (float) Math.max(1, screen[1]);
                float l = Math.max(0f, pb[0] * sx);
                float t = Math.max(0f, pb[1] * sy);
                float r = Math.min(width, pb[2] * sx);
                float b = Math.min(height, pb[3] * sy);
                if (r <= l || b <= t) { mutable.recycle(); return err("画中画遮罩失败：小窗区域无效"); }
                Canvas cv = new Canvas(mutable);
                Paint paint = new Paint();
                paint.setColor(Color.BLACK);
                paint.setStyle(Paint.Style.FILL);
                cv.drawRect(l, t, r, b, paint);
                ByteArrayOutputStream bos = new ByteArrayOutputStream();
                boolean compressed = mutable.compress(Bitmap.CompressFormat.PNG, 100, bos);
                mutable.recycle();
                if (!compressed) return err("Shizuku 截图重新编码失败");
                raw = bos.toByteArray();
                if (raw.length > MAX_SCREENSHOT_BYTES) return err("Shizuku 截图遮罩后超过 4MB 上限");
                masked = true;
            }
            JSONObject o = new JSONObject();
            o.put("ok", true);
            o.put("base64", Base64.encodeToString(raw, Base64.NO_WRAP));
            o.put("width", width);
            o.put("height", height);
            o.put("bytes", raw.length);
            o.put("source", "shizuku");
            if (masked) { o.put("masked", true); o.put("masked_note", "已遮罩画中画区域（黑色矩形）"); }
            return o;
        } catch (Throwable t) {
            return err("Shizuku 截图校验失败：" + QzAccessibilityService.safeMsg(t));
        }
    }

    private static String readErrorStream(IRemoteProcess proc) {
        try {
            ParcelFileDescriptor pfd = proc.getErrorStream();
            if (pfd == null) return "";
            try (InputStream in = new ParcelFileDescriptor.AutoCloseInputStream(pfd)) {
                ByteArrayOutputStream bos = new ByteArrayOutputStream();
                byte[] buf = new byte[512];
                int n;
                while ((n = in.read(buf)) >= 0 && bos.size() < 512) bos.write(buf, 0, Math.min(n, 512 - bos.size()));
                return new String(bos.toByteArray(), StandardCharsets.UTF_8).trim();
            }
        } catch (Throwable ignored) { return ""; }
    }

    /** Fallback screenshot via official Shizuku service + fixed no-shell argv screencap -p. */
    static JSONObject screencapJson(Context ctx, boolean enabledFromCore) {
        if (!enabledFromCore) return err("Shizuku 未启用");
        JSONObject st = statusJson(ctx, true);
        String state = st.optString("state", "");
        if (!"authorized".equals(state)) {
            String label = st.optString("label", state);
            String msg = st.optString("message", "");
            return err("Shizuku 不可用（" + label + "）" + (msg.isEmpty() ? "" : "：" + msg));
        }
        IRemoteProcess proc = null;
        Thread watchdog = null;
        File tmp = null;
        try {
            IBinder binder = Shizuku.getBinder();
            if (binder == null || !Shizuku.pingBinder()) return err("Shizuku 服务未运行或 binder 已断开");
            IShizukuService svc = IShizukuService.Stub.asInterface(binder);
            if (svc == null) return err("Shizuku 服务接口不可用");
            // Fixed argv only: no shell, no user input, no arbitrary command/arguments.
            proc = svc.newProcess(new String[]{"/system/bin/screencap", "-p"}, null, null);
            if (proc == null) return err("Shizuku 无法启动截图进程");
            final IRemoteProcess fp = proc;
            final AtomicBoolean timedOut = new AtomicBoolean(false);
            watchdog = new Thread(new Runnable() { @Override public void run() {
                try {
                    Thread.sleep(SCREENCAP_TIMEOUT_MS);
                    if (fp.alive()) {
                        timedOut.set(true);
                        try { fp.destroy(); } catch (Throwable ignored) {}
                    }
                } catch (InterruptedException ignored) {} catch (Throwable ignored) {}
            } }, "qz-shizuku-shot-watchdog");
            watchdog.setDaemon(true);
            watchdog.start();
            ByteArrayOutputStream bos = new ByteArrayOutputStream();
            ParcelFileDescriptor pfd = proc.getInputStream();
            if (pfd == null) return err("Shizuku 截图输出流不可用");
            try (InputStream in = new ParcelFileDescriptor.AutoCloseInputStream(pfd)) {
                byte[] buf = new byte[16 * 1024];
                int n;
                while ((n = in.read(buf)) >= 0) {
                    if (bos.size() + n > MAX_SCREENSHOT_BYTES) {
                        try { proc.destroy(); } catch (Throwable ignored) {}
                        return err("Shizuku 截图超过 4MB 上限，已终止并清理");
                    }
                    bos.write(buf, 0, n);
                }
            }
            if (timedOut.get()) return err("Shizuku 截图超时（15 秒），已终止 screencap 进程");
            try { proc.waitForTimeout(3, "SECONDS"); } catch (Throwable ignored) {}
            int exit = -1;
            try { exit = proc.exitValue(); } catch (Throwable ignored) {}
            if (exit != 0) {
                String se = readErrorStream(proc);
                return err("Shizuku screencap 失败（exit=" + exit + "）" + (se.isEmpty() ? "" : "：" + se));
            }
            byte[] data = bos.toByteArray();
            // Write to app-private cache temp file, read back under 4MB/PNG validation, always delete.
            tmp = new File(ctx.getCacheDir(), "qz-shizuku-" + System.nanoTime() + ".png");
            try (FileOutputStream fos = new FileOutputStream(tmp)) { fos.write(data); fos.flush(); }
            try (FileInputStream fis = new FileInputStream(tmp)) {
                ByteArrayOutputStream rb = new ByteArrayOutputStream();
                byte[] buf = new byte[16 * 1024];
                int n;
                while ((n = fis.read(buf)) >= 0) {
                    if (rb.size() + n > MAX_SCREENSHOT_BYTES) return err("Shizuku 截图超过 4MB 上限");
                    rb.write(buf, 0, n);
                }
                data = rb.toByteArray();
            }
            return maskAndValidate(ctx, data);
        } catch (SecurityException se) {
            return err("Shizuku 权限被拒绝或服务不可用：" + QzAccessibilityService.safeMsg(se));
        } catch (Throwable t) {
            return err("Shizuku 截图失败：" + QzAccessibilityService.safeMsg(t));
        } finally {
            if (watchdog != null) { try { watchdog.interrupt(); } catch (Throwable ignored) {} }
            if (proc != null) { try { if (proc.alive()) proc.destroy(); } catch (Throwable ignored) {} }
            if (tmp != null) { try { if (tmp.exists()) tmp.delete(); } catch (Throwable ignored) {} }
        }
    }

    static JSONObject route(Context ctx, String path, JSONObject body) {
        boolean en = body != null && body.optBoolean("enabled", false);
        if ("/shizuku/status".equals(path)) return statusJson(ctx, en);
        if ("/shizuku/request".equals(path)) return requestJson(ctx, en);
        if ("/shizuku/screencap".equals(path)) return screencapJson(ctx, en);
        return err("未知 Shizuku 接口");
    }

    /** UI narrow bridge: request permission only when enabled; must run from UI. */
    static void requestPermissionFromUi(Activity act, boolean enabledFromCore) {
        if (act == null) return;
        try {
            JSONObject r = requestJson(act, enabledFromCore);
            final String msg = r.optBoolean("ok", false) ? r.optString("message", "已发起 Shizuku 授权请求") : r.optString("error", "请求 Shizuku 授权失败");
            Toast.makeText(act.getApplicationContext(), msg, Toast.LENGTH_LONG).show();
        } catch (Throwable ignored) {}
    }

    /** UI narrow bridge: open the user-installed Shizuku app; never downloads/installs/bundles it. */
    static void openShizukuApp(Activity act) {
        if (act == null) return;
        try {
            Intent i = act.getPackageManager().getLaunchIntentForPackage(PACKAGE);
            if (i == null) {
                Toast.makeText(act.getApplicationContext(), "未检测到 Shizuku App；请通过官方渠道自行安装（本应用不下载/不捆绑）", Toast.LENGTH_LONG).show();
                return;
            }
            if (act instanceof MainActivity) MainActivity.suppressPipForInternalNavigation();
            i.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
            act.startActivity(i);
        } catch (Throwable t) {
            try { Toast.makeText(act.getApplicationContext(), "无法打开 Shizuku App：" + QzAccessibilityService.safeMsg(t), Toast.LENGTH_LONG).show(); } catch (Throwable ignored) {}
        }
    }
}
