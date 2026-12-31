package com.qingzhou.app;

import android.content.Context;
import android.content.pm.ProviderInfo;

import rikka.shizuku.ShizukuProvider;

/**
 * v38 fix: custom Shizuku provider that disables the SDK's automatic Sui
 * initialization BEFORE the framework/SDK attachInfo/onCreate runs. Without
 * this, ShizukuProvider's default enableSuiInitialization=true makes the
 * process touch Sui (and potentially privileged binder transact) at app
 * startup even when phone_shizuku_enabled=false. We still keep the required
 * provider exported/authority/permission so Shizuku can deliver its binder
 * only through the official client path; no Shizuku app/service is bundled.
 */
public class QzShizukuProvider extends ShizukuProvider {
    @Override
    public void attachInfo(Context context, ProviderInfo info) {
        // Static SDK switch: must be disabled before super.attachInfo()/onCreate().
        ShizukuProvider.disableAutomaticSuiInitialization();
        super.attachInfo(context, info);
    }

    @Override
    public boolean onCreate() {
        // Defense in depth: also disable before the SDK onCreate checks the flag.
        ShizukuProvider.disableAutomaticSuiInitialization();
        return super.onCreate();
    }
}
