package com.qingzhou.app;

import android.app.AlarmManager;
import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.Service;
import android.content.Context;
import android.content.Intent;
import android.content.pm.ServiceInfo;
import android.os.Build;
import android.os.Handler;
import android.os.IBinder;
import android.os.Looper;
import android.util.Log;

import org.json.JSONArray;
import org.json.JSONObject;

import java.io.BufferedReader;
import java.io.File;
import java.io.FileReader;
import java.io.InputStream;
import java.io.InputStreamReader;
import java.io.OutputStream;
import java.net.HttpURLConnection;
import java.net.URL;
import java.nio.charset.StandardCharsets;

/**
 * Owns the Rust core process and keeps the local scheduler alive as a foreground
 * service. It polls the loopback tick endpoint, posts queued local notifications and
 * arms AlarmManager for the next reminder/task. No external server is involved.
 */
public class CoreService extends Service {
    static final String CHANNEL_BACKGROUND = "qz_background";
    static final String CHANNEL_REMINDERS = "qz_reminders";
    static final int FG_ID = 1001;
    static final String ACTION_STOP_PHONE = "com.qingzhou.app.STOP_PHONE";
    static final String ACTION_REFRESH_PHONE = "com.qingzhou.app.REFRESH_PHONE";
    private static final String TAG = "QingzhouSvc";
    private static volatile boolean running = false;
    private static volatile CoreService instance = null;
    private static volatile boolean phoneActive = false;
    private volatile boolean projectionForeground = false;
    private static final Handler mainHandler = new Handler(Looper.getMainLooper());

    private volatile boolean alive = true;
    private final Object coreLock = new Object();
    private Process core;
    private volatile int port = 0;
    private volatile String token = null;

    static boolean isRunning() { return running; }
    static boolean isPhoneActive() { return phoneActive; }

    @Override
    public void onCreate() {
        super.onCreate();
        running = true;
        instance = this;
        createChannels();
        startForegroundCompat();
        try { QzPhoneBridge.start(this); } catch (Throwable ignored) {}
        NativeStatus.write(this);
        Thread t = new Thread(new Runnable() { public void run() { loop(); } }, "qz-scheduler");
        t.setDaemon(true);
        t.start();
        Thread pw = new Thread(new Runnable() { public void run() { phoneWatch(); } }, "qz-phone-watch");
        pw.setDaemon(true);
        pw.start();
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        if (intent != null) {
            String action = intent.getAction();
            if (ACTION_STOP_PHONE.equals(action)) {
                Thread t = new Thread(new Runnable() {
                    @Override public void run() {
                        try { http("POST", "/api/phone/stop", "{}", 10000); } catch (Throwable ignored) {}
                        phoneActive = false;
                        updateForegroundNow();
                    }
                }, "qz-phone-stop");
                t.setDaemon(true);
                t.start();
            } else if (ACTION_REFRESH_PHONE.equals(action)) {
                phoneActive = true;
                updateForegroundNow();
            }
        }
        return START_STICKY;
    }

    @Override
    public IBinder onBind(Intent intent) { return null; }

    @Override
    public void onDestroy() {
        alive = false;
        running = false;
        projectionForeground = false;
        try { QzScreenCapture.stop(this); } catch (Throwable ignored) {}
        if (instance == this) instance = null;
        try { QzPhoneBridge.stop(this); } catch (Throwable ignored) {}
        synchronized (coreLock) {
            if (core != null) { try { core.destroy(); } catch (Exception ignored) {} core = null; }
        }
        try { NativeStatus.write(this); } catch (Exception ignored) {}
        super.onDestroy();
    }

    private void createChannels() {
        NotificationManager nm = (NotificationManager) getSystemService(Context.NOTIFICATION_SERVICE);
        if (nm == null) return;
        NotificationChannel bg = new NotificationChannel(CHANNEL_BACKGROUND, "轻舟后台任务", NotificationManager.IMPORTANCE_LOW);
        bg.setDescription("保持定时任务与待办提醒按时触发");
        bg.setShowBadge(false);
        nm.createNotificationChannel(bg);
        NotificationChannel rem = new NotificationChannel(CHANNEL_REMINDERS, "轻舟提醒与结果", NotificationManager.IMPORTANCE_HIGH);
        rem.setDescription("待办提醒与定时 Agent 任务结果通知");
        nm.createNotificationChannel(rem);
    }

    // v13: resolve the packaged monochrome notification icon by name. The no-Gradle
    // build runs javac before aapt2, so there is no generated app R class at compile time.
    private int notificationSmallIcon() {
        int id = getResources().getIdentifier("ic_stat_qingzhou", "drawable", getPackageName());
        return id != 0 ? id : android.R.drawable.ic_dialog_info;
    }

    private Notification foregroundNotification() {
        Intent open = new Intent(this, MainActivity.class);
        open.setFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP | Intent.FLAG_ACTIVITY_CLEAR_TOP);
        PendingIntent pi = PendingIntent.getActivity(this, 1000, open, PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE);
        Notification.Builder b = new Notification.Builder(this, CHANNEL_BACKGROUND)
                .setSmallIcon(notificationSmallIcon())
                .setContentIntent(pi)
                .setOngoing(true)
                .setCategory(Notification.CATEGORY_SERVICE);
        if (phoneActive) {
            b.setContentTitle("轻舟正在操控手机")
                    .setContentText("模型可查看屏幕/模拟操作；点「停止操控」立即停用")
                    .setStyle(new Notification.BigTextStyle().bigText("轻舟正在操控手机：模型可查看当前屏幕并模拟点击/输入等操作。点「停止操控」立即关闭手机操控总开关并停止截屏/操控。"));
            Intent stop = new Intent(this, CoreService.class);
            stop.setAction(ACTION_STOP_PHONE);
            PendingIntent stopPi = PendingIntent.getService(this, 1002, stop, PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE);
            b.addAction(android.R.drawable.ic_menu_close_clear_cancel, "停止操控", stopPi);
        } else {
            b.setContentTitle("轻舟后台任务运行中")
                    .setContentText("保持待办提醒/定时 Agent 任务按时触发");
        }
        return b.build();
    }

    private boolean startForegroundCompat() {
        Notification n = foregroundNotification();
        if (Build.VERSION.SDK_INT >= 34) {
            int types = ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE;
            if (projectionForeground) types |= ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PROJECTION;
            try {
                startForeground(FG_ID, n, types);
                return true;
            } catch (Throwable ignored) {
                if (projectionForeground) {
                    projectionForeground = false;
                    try { startForeground(FG_ID, n, ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE); }
                    catch (Throwable ignored2) { try { startForeground(FG_ID, n); } catch (Throwable ignored3) {} }
                    return false;
                }
            }
        }
        try { startForeground(FG_ID, n); } catch (Throwable ignored) {}
        return true;
    }

    /** v30: called synchronously from the MediaProjection consent callback BEFORE getMediaProjection(). */
    static boolean ensureProjectionForeground(Context ctx) {
        CoreService svc = instance;
        if (svc == null) return false;
        svc.projectionForeground = true;
        boolean ok = svc.startForegroundCompat();
        if (!ok) svc.projectionForeground = false;
        return ok;
    }

    /** v30: restore normal foreground notification/types after a single-shot capture or on stop. */
    static void restoreNormalForeground(Context ctx) {
        CoreService svc = instance;
        if (svc == null) return;
        svc.projectionForeground = false;
        try { svc.startForegroundCompat(); } catch (Throwable ignored) {}
    }

    private void updateForegroundNow() {
        if (!running || !alive) return;
        try { startForegroundCompat(); } catch (Throwable ignored) {}
    }

    static void updateForegroundNotification(final Context ctx) {
        final CoreService svc = instance;
        if (svc != null) {
            mainHandler.post(new Runnable() { @Override public void run() { svc.updateForegroundNow(); } });
        } else if (ctx != null) {
            try {
                Intent i = new Intent(ctx, CoreService.class);
                i.setAction(ACTION_REFRESH_PHONE);
                ctx.startService(i);
            } catch (Throwable ignored) {}
        }
    }

    private void phoneWatch() {
        while (alive) {
            try {
                if (port > 0 && token != null) {
                    String st = http("GET", "/api/phone/state", null, 4000);
                    if (st != null) {
                        try {
                            JSONObject o = new JSONObject(st);
                            boolean on = o.optBoolean("phone_control_enabled", false);
                            if (on != phoneActive) {
                                phoneActive = on;
                                updateForegroundNow();
                            }
                        } catch (Throwable ignored) {}
                    }
                }
            } catch (Throwable ignored) {}
            try { Thread.sleep(1500); } catch (InterruptedException e) { if (!alive) break; }
        }
    }

    private void loop() {
        while (alive) {
            try {
                ensureCore();
                if (port > 0 && token != null) {
                    String tick = http("POST", "/api/scheduler/tick", null, 240000);
                    if (tick != null) {
                        try {
                            JSONObject result = new JSONObject(tick);
                            if (result.has("next_alarm_at") && !result.isNull("next_alarm_at")) {
                                scheduleAlarm(result.optLong("next_alarm_at"));
                            } else {
                                cancelAlarm();
                            }
                        } catch (Exception ignored) {}
                    }
                    String pending = http("GET", "/api/notifications?pending=1", null, 30000);
                    if (pending != null) deliverAndAck(pending);
                }
                NativeStatus.write(this);
            } catch (Throwable t) {
                Log.w(TAG, "scheduler loop: " + t);
            }
            try { Thread.sleep(4000); } catch (InterruptedException e) { if (!alive) break; }
        }
    }

    private static int[] readAnnounce(File f) {
        int p = 0;
        String tok = null;
        try (BufferedReader r = new BufferedReader(new FileReader(f))) {
            String line;
            while ((line = r.readLine()) != null) {
                if (line.startsWith("QZ_PORT=")) { try { p = Integer.parseInt(line.substring(8).trim()); } catch (Exception ignored) {} }
                else if (line.startsWith("QZ_TOKEN=")) tok = line.substring(9).trim();
            }
        } catch (Exception ignored) {}
        return new int[]{ p, tok == null ? 0 : 1 };
    }

    private String readAnnounceToken(File f) {
        try (BufferedReader r = new BufferedReader(new FileReader(f))) {
            String line;
            while ((line = r.readLine()) != null) {
                if (line.startsWith("QZ_TOKEN=")) return line.substring(9).trim();
            }
        } catch (Exception ignored) {}
        return null;
    }

    private void ensureCore() {
        synchronized (coreLock) {
            if (!alive) return;
            if (core != null && core.isAlive() && port > 0 && token != null) return;
            File announce = new File(getFilesDir(), "announce.txt");
            // Reuse a healthy previously started core (for example after service restart).
            if (announce.exists()) {
                int[] a = readAnnounce(announce);
                String tok = readAnnounceToken(announce);
                if (a[0] > 0 && tok != null) {
                    port = a[0]; token = tok;
                    if (http("GET", "/api/state", null, 2000) != null) return;
                    port = 0; token = null;
                }
            }
            if (announce.exists()) announce.delete();
            File bin = new File(getApplicationInfo().nativeLibraryDir, "libqingzhou.so");
            if (!bin.exists()) { Log.e(TAG, "core binary missing"); return; }
            try {
                ProcessBuilder pb = new ProcessBuilder(bin.getAbsolutePath(),
                        "--data-dir", getFilesDir().getAbsolutePath(),
                        "--port", "0",
                        "--announce", announce.getAbsolutePath());
                pb.redirectErrorStream(true);
                core = pb.start();
                final InputStream drain = core.getInputStream();
                Thread dt = new Thread(new Runnable() { public void run() { try { byte[] b = new byte[1024]; while (drain.read(b) >= 0) {} } catch (Exception ignored) {} } }, "qz-core-drain");
                dt.setDaemon(true); dt.start();
                long deadline = System.currentTimeMillis() + 20000L;
                while (System.currentTimeMillis() < deadline && alive) {
                    if (!core.isAlive()) break;
                    if (announce.exists()) {
                        int[] a = readAnnounce(announce);
                        String tok = readAnnounceToken(announce);
                        if (a[0] > 0 && tok != null) { port = a[0]; token = tok; return; }
                    }
                    try { Thread.sleep(150); } catch (InterruptedException e) { return; }
                }
                Log.e(TAG, "core did not announce in time");
                try { core.destroy(); } catch (Exception ignored) {}
                core = null;
            } catch (Exception e) {
                Log.e(TAG, "start core failed: " + e);
            }
        }
    }

    private String http(String method, String path, String body, int readTimeoutMs) {
        if (port <= 0 || token == null) return null;
        HttpURLConnection c = null;
        try {
            String sep = path.contains("?") ? "&" : "?";
            URL u = new URL("http://127.0.0.1:" + port + path + sep + "token=" + token);
            c = (HttpURLConnection) u.openConnection();
            c.setConnectTimeout(8000);
            c.setReadTimeout(readTimeoutMs);
            c.setRequestMethod(method);
            if (body != null) {
                byte[] bytes = body.getBytes(StandardCharsets.UTF_8);
                c.setDoOutput(true);
                c.setRequestProperty("Content-Type", "application/json");
                c.setFixedLengthStreamingMode(bytes.length);
                OutputStream out = c.getOutputStream();
                try { out.write(bytes); } finally { out.close(); }
            }
            int code = c.getResponseCode();
            InputStream in = code >= 200 && code < 300 ? c.getInputStream() : c.getErrorStream();
            if (in == null) return null;
            StringBuilder sb = new StringBuilder();
            try (BufferedReader r = new BufferedReader(new InputStreamReader(in, StandardCharsets.UTF_8))) {
                String line; while ((line = r.readLine()) != null) sb.append(line);
            }
            return code >= 200 && code < 300 ? sb.toString() : null;
        } catch (Exception e) {
            return null;
        } finally { if (c != null) c.disconnect(); }
    }

    private void scheduleAlarm(long atMs) {
        AlarmManager am = (AlarmManager) getSystemService(Context.ALARM_SERVICE);
        if (am == null) return;
        Intent intent = new Intent(this, AlarmReceiver.class);
        intent.setAction("com.qingzhou.app.ALARM_TICK");
        PendingIntent pi = PendingIntent.getBroadcast(this, 4201, intent, PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE);
        long now = System.currentTimeMillis();
        long at = Math.max(now + 1000L, atMs);
        // Periodic watchdog keeps missed reminders discoverable if a device delays exact alarms.
        long cap = now + 15L * 60L * 1000L;
        if (at > cap) at = cap;
        try {
            if (Build.VERSION.SDK_INT >= 31 && !am.canScheduleExactAlarms()) {
                am.setAndAllowWhileIdle(AlarmManager.RTC_WAKEUP, at, pi);
            } else {
                am.setExactAndAllowWhileIdle(AlarmManager.RTC_WAKEUP, at, pi);
            }
        } catch (SecurityException e) {
            try { am.setAndAllowWhileIdle(AlarmManager.RTC_WAKEUP, at, pi); } catch (Exception ignored) {}
        } catch (Exception ignored) {}
    }

    private void cancelAlarm() {
        AlarmManager am = (AlarmManager) getSystemService(Context.ALARM_SERVICE);
        if (am == null) return;
        Intent intent = new Intent(this, AlarmReceiver.class);
        intent.setAction("com.qingzhou.app.ALARM_TICK");
        PendingIntent pi = PendingIntent.getBroadcast(this, 4201, intent, PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE);
        try { am.cancel(pi); } catch (Exception ignored) {}
    }

    private void deliverAndAck(String pendingJson) {
        try {
            JSONArray arr = new JSONObject(pendingJson).optJSONArray("notifications");
            if (arr == null || arr.length() == 0) return;
            NotificationManager nm = (NotificationManager) getSystemService(Context.NOTIFICATION_SERVICE);
            if (nm == null) return;
            JSONArray ack = new JSONArray();
            for (int i = 0; i < arr.length(); i++) {
                JSONObject n = arr.getJSONObject(i);
                String id = n.optString("id", "");
                if (id.isEmpty()) continue;
                String title = n.optString("title", "轻舟提醒");
                String body = n.optString("body", "");
                String sessionId = n.optString("session_id", "");
                String ws = n.optString("workspace_id", "");
                Intent open = new Intent(this, MainActivity.class);
                open.setFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP | Intent.FLAG_ACTIVITY_CLEAR_TOP);
                if (!sessionId.isEmpty()) open.putExtra("qz_session_id", sessionId);
                if (!ws.isEmpty()) open.putExtra("qz_workspace_id", ws);
                int nid = 2000 + Math.abs(id.hashCode() % 100000);
                PendingIntent pi = PendingIntent.getActivity(this, nid, open, PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE);
                Notification notif = new Notification.Builder(this, CHANNEL_REMINDERS)
                        .setSmallIcon(notificationSmallIcon())
                        .setContentTitle(title)
                        .setContentText(body)
                        .setStyle(new Notification.BigTextStyle().bigText(body))
                        .setContentIntent(pi)
                        .setAutoCancel(true)
                        .setCategory(Notification.CATEGORY_REMINDER)
                        .build();
                nm.notify(nid, notif);
                ack.put(id);
            }
            if (ack.length() > 0) {
                JSONObject body = new JSONObject(); body.put("ids", ack);
                http("POST", "/api/notifications/ack", body.toString(), 10000);
            }
        } catch (Exception e) { Log.w(TAG, "deliver: " + e); }
    }
}
