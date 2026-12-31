package com.qingzhou.app;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.Service;
import android.content.Context;
import android.content.Intent;
import android.content.pm.ServiceInfo;
import android.net.Uri;
import android.os.Build;
import android.os.IBinder;

/**
 * v36: foreground keep-alive for the active browser session. Shows one ongoing
 * notification ("轻舟正在使用浏览器") with 查看 (re-open/attach BrowserActivity) and
 * 停止 (destroy the browser session + remove notification; normal chat unaffected).
 * Reuses existing FOREGROUND_SERVICE / FOREGROUND_SERVICE_SPECIAL_USE permissions;
 * no new permission/FGS type. Only runs while a browser session exists.
 */
public class BrowserForegroundService extends Service {
    static final String CHANNEL_ID = "qz_browser";
    static final int NOTIF_ID = 1002;
    static final String ACTION_STOP = "com.qingzhou.app.BROWSER_STOP";
    static final String ACTION_UPDATE = "com.qingzhou.app.BROWSER_UPDATE";
    static volatile boolean running = false;

    static void start(Context ctx) {
        try {
            Intent i = new Intent(ctx.getApplicationContext(), BrowserForegroundService.class);
            if (Build.VERSION.SDK_INT >= 26) ctx.getApplicationContext().startForegroundService(i);
            else ctx.getApplicationContext().startService(i);
        } catch (Throwable ignored) {}
    }

    static void stop(Context ctx) {
        try { ctx.getApplicationContext().stopService(new Intent(ctx.getApplicationContext(), BrowserForegroundService.class)); } catch (Throwable ignored) {}
        running = false;
    }

    static void update(Context ctx, String title, String url) {
        if (!running || ctx == null) return;
        try {
            Notification n = buildNotification(ctx.getApplicationContext(), title, url);
            NotificationManager nm = (NotificationManager) ctx.getApplicationContext().getSystemService(Context.NOTIFICATION_SERVICE);
            if (nm != null) nm.notify(NOTIF_ID, n);
        } catch (Throwable ignored) {}
    }

    private static void ensureChannel(Context ctx) {
        if (Build.VERSION.SDK_INT < 26) return;
        NotificationManager nm = (NotificationManager) ctx.getSystemService(Context.NOTIFICATION_SERVICE);
        if (nm == null) return;
        if (nm.getNotificationChannel(CHANNEL_ID) == null) {
            NotificationChannel ch = new NotificationChannel(CHANNEL_ID, "轻舟浏览器", NotificationManager.IMPORTANCE_LOW);
            ch.setDescription("浏览器会话后台保活与快速返回/停止");
            ch.setShowBadge(false);
            ch.setSound(null, null);
            nm.createNotificationChannel(ch);
        }
    }

    static Notification buildNotification(Context ctx, String title, String url) {
        ensureChannel(ctx);
        String safeTitle = title == null ? "" : title.trim();
        String host = "";
        try {
            String safe = BrowserHistory.safeUrl(url);
            if (safe != null) host = Uri.parse(safe).getHost();
        } catch (Throwable ignored) {}
        String text = safeTitle.isEmpty() ? (host.isEmpty() ? "正在后台保持浏览器会话" : host) : safeTitle + (host.isEmpty() ? "" : " · " + host);
        if (text.length() > 120) text = text.substring(0, 120) + "…";
        Intent view = new Intent(ctx, BrowserActivity.class);
        view.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK | Intent.FLAG_ACTIVITY_SINGLE_TOP | Intent.FLAG_ACTIVITY_REORDER_TO_FRONT);
        int piFlags = PendingIntent.FLAG_UPDATE_CURRENT | (Build.VERSION.SDK_INT >= 23 ? PendingIntent.FLAG_IMMUTABLE : 0);
        PendingIntent viewPi = PendingIntent.getActivity(ctx, 1, view, piFlags);
        Intent stop = new Intent(ctx, BrowserForegroundService.class).setAction(ACTION_STOP);
        PendingIntent stopPi = PendingIntent.getService(ctx, 2, stop, piFlags);
        Notification.Builder b = Build.VERSION.SDK_INT >= 26 ? new Notification.Builder(ctx, CHANNEL_ID) : new Notification.Builder(ctx);
        b.setContentTitle("轻舟正在使用浏览器")
                .setContentText(text)
                .setSmallIcon(R.mipmap.ic_launcher)
                .setOngoing(true)
                .setOnlyAlertOnce(true)
                .setContentIntent(viewPi)
                .setCategory(Notification.CATEGORY_SERVICE);
        b.addAction(new Notification.Action.Builder(R.mipmap.ic_launcher, "查看", viewPi).build());
        b.addAction(new Notification.Action.Builder(R.mipmap.ic_launcher, "停止", stopPi).build());
        return b.build();
    }

    @Override
    public void onCreate() {
        super.onCreate();
        ensureChannel(this);
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        String action = intent == null ? "" : (intent.getAction() == null ? "" : intent.getAction());
        if (ACTION_STOP.equals(action)) {
            try { BrowserSession.destroyFromService(getApplicationContext()); } catch (Throwable ignored) {}
            try { stopForeground(true); } catch (Throwable ignored) {}
            stopSelf();
            running = false;
            return START_NOT_STICKY;
        }
        running = true;
        Notification n = buildNotification(this, BrowserSession.currentTitleForNotification(), BrowserSession.currentUrlForNotification());
        try {
            if (Build.VERSION.SDK_INT >= 29) startForeground(NOTIF_ID, n, ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE);
            else startForeground(NOTIF_ID, n);
        } catch (Throwable t) {
            try { startForeground(NOTIF_ID, n); } catch (Throwable ignored) {}
        }
        return START_NOT_STICKY;
    }

    @Override
    public void onDestroy() {
        running = false;
        super.onDestroy();
    }

    @Override
    public IBinder onBind(Intent intent) { return null; }
}
