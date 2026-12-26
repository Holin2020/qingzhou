package com.qingzhou.app;

import android.app.NotificationManager;
import android.content.Context;
import android.content.pm.PackageInfo;
import android.content.pm.PackageManager;
import android.os.Build;
import android.os.PowerManager;

import org.json.JSONObject;

import java.io.File;
import java.io.FileOutputStream;
import java.nio.charset.StandardCharsets;

/** Writes the real Android permission/background status for the loopback UI to read. */
final class NativeStatus {
    private NativeStatus() {}

    static boolean notificationsGranted(Context ctx) {
        if (Build.VERSION.SDK_INT >= 33) {
            return ctx.checkSelfPermission("android.permission.POST_NOTIFICATIONS") == PackageManager.PERMISSION_GRANTED;
        }
        NotificationManager nm = (NotificationManager) ctx.getSystemService(Context.NOTIFICATION_SERVICE);
        return nm != null && nm.areNotificationsEnabled();
    }

    static boolean exactAlarmAllowed(Context ctx) {
        if (Build.VERSION.SDK_INT >= 31) {
            android.app.AlarmManager am = (android.app.AlarmManager) ctx.getSystemService(Context.ALARM_SERVICE);
            return am != null && am.canScheduleExactAlarms();
        }
        return true;
    }

    static boolean batteryUnrestricted(Context ctx) {
        PowerManager pm = (PowerManager) ctx.getSystemService(Context.POWER_SERVICE);
        return pm != null && pm.isIgnoringBatteryOptimizations(ctx.getPackageName());
    }

    static JSONObject build(Context ctx) {
        JSONObject o = new JSONObject();
        try {
            o.put("notification_granted", notificationsGranted(ctx));
            o.put("exact_alarm", exactAlarmAllowed(ctx));
            o.put("ignoring_battery", batteryUnrestricted(ctx));
            o.put("service_running", CoreService.isRunning());
            o.put("sdk_int", Build.VERSION.SDK_INT);
            // v21 update shell capability: UI only offers native verify/install when these fields are present.
            o.put("update_supported", true);
            try {
                PackageManager pm = ctx.getPackageManager();
                PackageInfo pi = pm.getPackageInfo(ctx.getPackageName(), 0);
                long appVc = Build.VERSION.SDK_INT >= 28 ? pi.getLongVersionCode() : (long) pi.versionCode;
                o.put("app_version_code", appVc);
                o.put("app_version_name", pi.versionName == null ? "" : pi.versionName);
                if (Build.VERSION.SDK_INT >= 26) o.put("can_request_install", pm.canRequestPackageInstalls());
                else o.put("can_request_install", true);
            } catch (Exception e) { o.put("can_request_install", false); }
            o.put("updated_at", System.currentTimeMillis());
        } catch (Exception ignored) {}
        return o;
    }

    static void write(Context ctx) {
        File dir = ctx.getFilesDir();
        File tmp = new File(dir, "native-status.json.tmp");
        File dst = new File(dir, "native-status.json");
        try {
            byte[] bytes = build(ctx).toString().getBytes(StandardCharsets.UTF_8);
            FileOutputStream out = new FileOutputStream(tmp);
            try { out.write(bytes); out.getFD().sync(); } finally { out.close(); }
            if (dst.exists()) dst.delete();
            tmp.renameTo(dst);
        } catch (Exception ignored) {}
    }
}
