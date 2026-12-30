package com.qingzhou.app;

import android.app.Activity;
import android.content.Context;
import android.content.Intent;
import android.graphics.Bitmap;
import android.graphics.PixelFormat;
import android.hardware.display.DisplayManager;
import android.hardware.display.VirtualDisplay;
import android.media.Image;
import android.media.ImageReader;
import android.media.projection.MediaProjection;
import android.media.projection.MediaProjectionManager;
import android.os.Handler;
import android.os.Looper;
import android.util.DisplayMetrics;
import android.view.Display;
import android.view.WindowManager;

import java.nio.ByteBuffer;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;

/**
 * v30: on-demand MediaProjection screenshot capture.
 *
 * Android 14 (targetSdk 34) rules enforced here:
 *  - One user consent (system createScreenCaptureIntent) == one MediaProjection
 *    session == exactly one createVirtualDisplay() call. A fresh consent is
 *    requested for every MediaProjection capture.
 *  - Order: consent result -> synchronously bring CoreService up as a
 *    mediaProjection foreground service -> getMediaProjection() -> create one
 *    VirtualDisplay/ImageReader -> capture PNG -> release and restore normal FGS.
 *  - API 30+ callers (QzPhoneBridge) prefer AccessibilityService.takeScreenshot
 *    and only fall back to this MediaProjection flow when needed.
 */
public final class QzScreenCapture {
    public interface CaptureCallback { void onCapture(Bitmap bitmap, String error); }

    private static final Object lock = new Object();
    private static Context app;
    private static volatile MediaProjection projection;
    private static volatile boolean active = false;
    private static volatile boolean pending = false;
    private static volatile boolean testOnly = false;
    private static volatile String lastError = "";
    private static MediaProjection.Callback callback;
    private static volatile CaptureCallback pendingCallback;

    static void init(Context ctx) {
        if (ctx != null) app = ctx.getApplicationContext();
    }

    static boolean isActive() { return active || projection != null; }
    static boolean isWaitingConsent() { return pending; }
    static String lastError() { return lastError == null ? "" : lastError; }

    /** Request one consent + one capture. Must be followed by MainActivity.onActivityResult -> onConsentResult. */
    static void requestCapture(Context ctx, boolean forTest, CaptureCallback cb) {
        if (ctx != null) app = ctx.getApplicationContext();
        synchronized (lock) {
            if (pending || active || projection != null) {
                if (cb != null) cb.onCapture(null, "已有截屏授权或截图进行中，请稍候");
                return;
            }
            if (app == null) {
                if (cb != null) cb.onCapture(null, "应用上下文不可用");
                return;
            }
            pending = true;
            testOnly = forTest;
            pendingCallback = cb;
            lastError = "";
        }
        MainActivity ma = MainActivity.getCurrentActivity();
        if (ma != null) {
            ma.startScreenCaptureConsent();
            return;
        }
        try {
            Intent i = new Intent(app, MainActivity.class);
            i.setFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP | Intent.FLAG_ACTIVITY_CLEAR_TOP | Intent.FLAG_ACTIVITY_NEW_TASK);
            i.putExtra("qz_request_capture", true);
            app.startActivity(i);
        } catch (Throwable t) {
            failPending("无法打开截屏授权界面：" + QzAccessibilityService.safeMsg(t));
        }
    }

    /** Called by MainActivity when it is on the UI thread and ready to launch the consent dialog. */
    static void onActivityReady(MainActivity ma) {
        boolean need;
        synchronized (lock) { need = pending; }
        if (need && ma != null) ma.startScreenCaptureConsent();
    }

    static void failPending(String msg) {
        lastError = (msg == null || msg.length() == 0) ? "截屏授权失败" : msg;
        CaptureCallback cb;
        synchronized (lock) {
            cb = pendingCallback;
            pending = false;
            pendingCallback = null;
            testOnly = false;
            active = false;
            projection = null;
            callback = null;
        }
        CoreService.restoreNormalForeground(app);
        if (cb != null) cb.onCapture(null, lastError);
    }

    /**
     * Called on the UI thread from MainActivity.onActivityResult for REQ_SCREEN_CAPTURE.
     * Consumes the single-use consent exactly once.
     */
    static void onConsentResult(final int resultCode, final Intent data) {
        boolean wasPending;
        synchronized (lock) { wasPending = pending; }
        if (!wasPending) {
            lastError = "收到未预期的截屏授权结果（会话可能已取消）";
            return;
        }
        if (resultCode != Activity.RESULT_OK || data == null) {
            failPending("用户拒绝或取消了截屏授权（Android 14+ 每次 MediaProjection 截图都需要重新确认）");
            return;
        }
        // 1) Synchronously ensure the foreground service is running with the
        //    mediaProjection type BEFORE getMediaProjection() (no async post here).
        if (!CoreService.ensureProjectionForeground(app)) {
            failPending("无法将轻舟前台服务切换为 mediaProjection 类型，无法截屏（请检查 Android 14+ 前台服务权限/通知）");
            return;
        }
        final MediaProjection mp;
        try {
            MediaProjectionManager mpm = (MediaProjectionManager) app.getSystemService(Context.MEDIA_PROJECTION_SERVICE);
            if (mpm == null) { failPending("系统不支持 MediaProjection"); return; }
            mp = mpm.getMediaProjection(resultCode, data);
            if (mp == null) {
                failPending("获取 MediaProjection 失败（授权可能已过期；Android 14+ 每次会话需要重新授权）");
                return;
            }
        } catch (Throwable t) {
            failPending("获取 MediaProjection 失败：" + QzAccessibilityService.safeMsg(t));
            return;
        }
        synchronized (lock) { projection = mp; active = true; }
        try {
            callback = new MediaProjection.Callback() {
                @Override public void onStop() {
                    synchronized (lock) {
                        if (projection == mp) {
                            projection = null;
                            active = false;
                            lastError = "MediaProjection 已停止（系统撤销或用户停止）";
                        }
                    }
                }
            };
            mp.registerCallback(callback, new Handler(Looper.getMainLooper()));
        } catch (Throwable ignored) {}
        // 2) One VirtualDisplay/ImageReader for this consent session, on a worker thread.
        final boolean test = testOnly;
        Thread t = new Thread(new Runnable() {
            @Override public void run() {
                Bitmap bmp = null;
                String err = null;
                try {
                    bmp = captureOnce(mp);
                } catch (Throwable e) {
                    err = QzAccessibilityService.safeMsg(e);
                }
                releaseProjection(mp);
                deliver(bmp, err, test);
            }
        }, "qz-screen-capture");
        t.setDaemon(true);
        t.start();
    }

    private static void releaseProjection(MediaProjection mp) {
        MediaProjection.Callback cb;
        synchronized (lock) {
            cb = callback;
            callback = null;
            if (projection == mp) projection = null;
            active = false;
        }
        if (cb != null) { try { mp.unregisterCallback(cb); } catch (Throwable ignored) {} }
        try { mp.stop(); } catch (Throwable ignored) {}
        CoreService.restoreNormalForeground(app);
    }

    private static void deliver(Bitmap bmp, String err, boolean test) {
        CaptureCallback cb;
        synchronized (lock) {
            cb = pendingCallback;
            pending = false;
            pendingCallback = null;
            testOnly = false;
            active = false;
            if (err != null && err.length() > 0) lastError = err;
        }
        if (test && bmp != null) {
            try { bmp.recycle(); } catch (Throwable ignored) {}
            bmp = null;
        }
        if (cb != null) cb.onCapture(bmp, err);
    }

    /** One consent/session -> exactly one createVirtualDisplay/ImageReader capture. */
    private static Bitmap captureOnce(MediaProjection mp) throws Exception {
        if (app == null) throw new IllegalStateException("应用上下文不可用");
        WindowManager wm = (WindowManager) app.getSystemService(Context.WINDOW_SERVICE);
        if (wm == null) throw new IllegalStateException("无法获取窗口管理器");
        Display display = wm.getDefaultDisplay();
        DisplayMetrics dm = new DisplayMetrics();
        display.getRealMetrics(dm);
        int width = Math.max(1, dm.widthPixels);
        int height = Math.max(1, dm.heightPixels);
        int dpi = Math.max(1, dm.densityDpi);
        ImageReader reader = null;
        VirtualDisplay vd = null;
        Image image = null;
        try {
            reader = ImageReader.newInstance(width, height, PixelFormat.RGBA_8888, 2);
            final CountDownLatch latch = new CountDownLatch(1);
            reader.setOnImageAvailableListener(new ImageReader.OnImageAvailableListener() {
                @Override public void onImageAvailable(ImageReader r) { latch.countDown(); }
            }, null);
            vd = mp.createVirtualDisplay("qz-phone-shot", width, height, dpi,
                    DisplayManager.VIRTUAL_DISPLAY_FLAG_AUTO_MIRROR, reader.getSurface(), null, null);
            latch.await(3, TimeUnit.SECONDS);
            image = reader.acquireLatestImage();
            if (image == null) {
                throw new IllegalStateException("截屏失败：未获取到屏幕图像（可能被系统撤销或受 FLAG_SECURE 保护）");
            }
            Image.Plane plane = image.getPlanes()[0];
            ByteBuffer buffer = plane.getBuffer();
            int pixelStride = plane.getPixelStride();
            int rowStride = plane.getRowStride();
            int rowPadding = rowStride - pixelStride * width;
            Bitmap padded = Bitmap.createBitmap(width + rowPadding / Math.max(1, pixelStride), height, Bitmap.Config.ARGB_8888);
            padded.copyPixelsFromBuffer(buffer);
            return Bitmap.createBitmap(padded, 0, 0, width, height);
        } finally {
            if (image != null) { try { image.close(); } catch (Throwable ignored) {} }
            if (vd != null) { try { vd.release(); } catch (Throwable ignored) {} }
            if (reader != null) { try { reader.close(); } catch (Throwable ignored) {} }
        }
    }

    /** Bridge helper: request a fresh consent (if needed) and wait for one captured bitmap. */
    static Bitmap captureWithFreshConsent(Context ctx, long timeoutMs) throws Exception {
        final CountDownLatch latch = new CountDownLatch(1);
        final Bitmap[] out = new Bitmap[1];
        final String[] err = new String[1];
        requestCapture(ctx, false, new CaptureCallback() {
            @Override public void onCapture(Bitmap bitmap, String error) {
                out[0] = bitmap;
                err[0] = error;
                latch.countDown();
            }
        });
        if (!latch.await(timeoutMs, TimeUnit.MILLISECONDS)) {
            cancelPending("等待截屏授权超时（用户未确认或系统对话框未显示）");
            throw new IllegalStateException("等待截屏授权超时（用户未确认或系统对话框未显示；Android 14+ 每次截图需重新授权）");
        }
        if (out[0] == null) {
            throw new IllegalStateException(err[0] != null && err[0].length() > 0 ? err[0] : "截屏失败");
        }
        return out[0];
    }

    static void cancelPending(String reason) {
        CaptureCallback cb;
        boolean had;
        synchronized (lock) {
            had = pending;
            cb = pendingCallback;
            pending = false;
            pendingCallback = null;
            testOnly = false;
            if (reason != null) lastError = reason;
        }
        if (had && cb != null) cb.onCapture(null, lastError);
        MediaProjection mp;
        MediaProjection.Callback c;
        synchronized (lock) {
            mp = projection;
            c = callback;
            projection = null;
            callback = null;
            active = false;
        }
        if (mp != null) {
            try { if (c != null) mp.unregisterCallback(c); } catch (Throwable ignored) {}
            try { mp.stop(); } catch (Throwable ignored) {}
        }
        CoreService.restoreNormalForeground(app);
    }

    static void stop(Context ctx) {
        if (ctx != null) app = ctx.getApplicationContext();
        cancelPending("截屏已停止");
    }
}