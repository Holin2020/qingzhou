package com.qingzhou.app;

import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.os.Build;
import android.util.Log;

/** BOOT_COMPLETED / package replaced: restore the hourly scheduler service and alarm schedule. */
public class BootReceiver extends BroadcastReceiver {
    @Override
    public void onReceive(Context context, Intent intent) {
        try {
            Intent svc = new Intent(context, CoreService.class);
            if (Build.VERSION.SDK_INT >= 26) context.startForegroundService(svc); else context.startService(svc);
        } catch (Throwable t) { Log.w("QingzhouAlarm", "start service: " + t); }
    }
}
