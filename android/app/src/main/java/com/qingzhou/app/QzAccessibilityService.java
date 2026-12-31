package com.qingzhou.app;

import android.accessibilityservice.AccessibilityService;
import android.accessibilityservice.AccessibilityServiceInfo;
import android.accessibilityservice.GestureDescription;
import android.content.Intent;
import android.graphics.Bitmap;
import android.graphics.Path;
import android.graphics.Rect;
import android.hardware.HardwareBuffer;
import android.os.Build;
import android.os.Bundle;
import android.text.InputType;
import android.view.Display;
import android.view.accessibility.AccessibilityEvent;
import android.view.accessibility.AccessibilityNodeInfo;
import android.view.accessibility.AccessibilityWindowInfo;

import org.json.JSONArray;
import org.json.JSONObject;

import java.util.ArrayDeque;
import java.util.HashSet;
import java.util.List;

/**
 * v30: Qingzhou accessibility service. Provides read-only UI snapshots and
 * gesture/text/global-action execution for the Rust core through QzPhoneBridge.
 * It never grants itself extra permissions and never runs shell commands.
 */
public class QzAccessibilityService extends AccessibilityService {
    private static volatile QzAccessibilityService instance;
    private static volatile String lastPackage = "";
    private static volatile String lastActivity = "";
    private static volatile String lastTitle = "";
    private static final int MAX_COLLECT = 260;
    private static final int MAX_VISIT = 900;

    static boolean isConnected() { return instance != null; }
    static QzAccessibilityService get() { return instance; }
    static String getLastPackage() { return lastPackage; }
    static String getLastActivity() { return lastActivity; }
    static String getLastTitle() { return lastTitle; }

    @Override
    protected void onServiceConnected() {
        super.onServiceConnected();
        instance = this;
        try {
            AccessibilityServiceInfo info = getServiceInfo();
            if (info != null) {
                info.flags |= AccessibilityServiceInfo.FLAG_REPORT_VIEW_IDS
                        | AccessibilityServiceInfo.FLAG_RETRIEVE_INTERACTIVE_WINDOWS
                        | AccessibilityServiceInfo.FLAG_INCLUDE_NOT_IMPORTANT_VIEWS;
                setServiceInfo(info);
            }
        } catch (Throwable ignored) {}
    }

    @Override
    public void onAccessibilityEvent(AccessibilityEvent event) {
        if (event == null) return;
        try {
            CharSequence pkg = event.getPackageName();
            if (pkg != null && pkg.length() > 0) lastPackage = pkg.toString();
            if (event.getEventType() == AccessibilityEvent.TYPE_WINDOW_STATE_CHANGED) {
                CharSequence cls = event.getClassName();
                if (cls != null) lastActivity = cls.toString();
                CharSequence txt = event.getText() != null && event.getText().size() > 0 ? event.getText().get(0) : null;
                if (txt != null && txt.length() > 0) lastTitle = txt.toString();
            }
        } catch (Throwable ignored) {}
    }

    @Override
    public void onInterrupt() {}

    @Override
    public void onDestroy() {
        if (instance == this) instance = null;
        super.onDestroy();
    }

    @Override
    public boolean onUnbind(Intent intent) {
        if (instance == this) instance = null;
        return super.onUnbind(intent);
    }

    private static String str(CharSequence cs) {
        return cs == null ? "" : cs.toString();
    }

    private static boolean looksSensitive(AccessibilityNodeInfo node, String viewId) {
        try {
            if (node.isPassword()) return true;
            int inputType = node.getInputType();
            int cls = inputType & InputType.TYPE_MASK_CLASS;
            int variation = inputType & InputType.TYPE_MASK_VARIATION;
            if (cls == InputType.TYPE_CLASS_TEXT
                    && (variation == InputType.TYPE_TEXT_VARIATION_PASSWORD
                        || variation == InputType.TYPE_TEXT_VARIATION_WEB_PASSWORD
                        || variation == InputType.TYPE_TEXT_VARIATION_VISIBLE_PASSWORD)) {
                return true;
            }
            if (cls == InputType.TYPE_CLASS_NUMBER && variation == InputType.TYPE_NUMBER_VARIATION_PASSWORD) return true;
            String id = viewId == null ? "" : viewId.toLowerCase();
            return id.contains("password") || id.contains("passwd") || id.contains("passcode")
                    || id.contains("pwd") || id.contains("pass") || id.contains("secret")
                    || id.contains("otp") || id.contains("captcha") || id.contains("cvv")
                    || id.endsWith("_pin") || id.equals("pin") || id.contains("verification_code");
        } catch (Throwable ignored) {
            // Conservative: if we cannot classify a field safely, treat it as sensitive.
            return true;
        }
    }

    private boolean isOwnOverlayPackage(String pkg) {
        try { return pkg != null && getPackageName().equals(pkg.trim()); } catch (Throwable t) { return false; }
    }

    private boolean isOverlayNode(AccessibilityNodeInfo node) {
        if (node == null) return false;
        try {
            String vid = node.getViewIdResourceName() == null ? "" : node.getViewIdResourceName();
            if (vid.contains(":id/")) {
                String name = vid.substring(vid.indexOf(":id/") + 4);
                if (name.startsWith("qz_overlay") || name.startsWith("qz_pip")) return true;
            }
            CharSequence p = node.getPackageName();
            if (p != null && getPackageName().equals(p.toString())) return true;
        } catch (Throwable ignored) {}
        return false;
    }

    private void putPipInfo(JSONObject out) {
        try {
            out.put("pip_supported", MainActivity.isPipSupported(this));
            out.put("pip_active", MainActivity.isPipActive());
            int[] b = MainActivity.refreshPipBounds(this);
            if (b != null) {
                JSONArray arr = new JSONArray(); arr.put(b[0]); arr.put(b[1]); arr.put(b[2]); arr.put(b[3]);
                out.put("pip_bounds", arr);
            }
        } catch (Throwable ignored) {}
    }

    private AccessibilityNodeInfo pickTargetRoot() {
        AccessibilityNodeInfo root = null;
        try { root = getRootInActiveWindow(); } catch (Throwable ignored) {}
        if (root != null && !isOverlayNode(root)) return root;
        // v37: skip ALL Qingzhou own windows (main UI, PiP or legacy overlay), preferring any non-own window.
        AccessibilityNodeInfo fallback = null;
        try {
            List<AccessibilityWindowInfo> windows = getWindows();
            if (windows != null) {
                for (AccessibilityWindowInfo w : windows) {
                    if (w == null) continue;
                    AccessibilityNodeInfo r = null;
                    try { r = w.getRoot(); } catch (Throwable ignored) {}
                    if (r == null || isOverlayNode(r)) continue;
                    if (w.isActive()) return r;
                    if (fallback == null) fallback = r;
                }
            }
        } catch (Throwable ignored) {}
        return fallback;
    }

    private boolean onlyOwnWindowsPresent() {
        try {
            List<AccessibilityWindowInfo> windows = getWindows();
            if (windows == null || windows.isEmpty()) return false;
            boolean sawOwn = false;
            for (AccessibilityWindowInfo w : windows) {
                if (w == null) continue;
                AccessibilityNodeInfo r = null;
                try { r = w.getRoot(); } catch (Throwable ignored) {}
                if (r == null) return false;
                if (!isOverlayNode(r)) return false;
                sawOwn = true;
            }
            return sawOwn;
        } catch (Throwable ignored) { return false; }
    }

    JSONObject buildSnapshot() throws Exception {
        JSONObject out = new JSONObject();
        out.put("ok", true);
        AccessibilityNodeInfo root = pickTargetRoot();
        String pkg = lastPackage == null ? "" : lastPackage;
        if (root != null) {
            try { if (root.getPackageName() != null) pkg = root.getPackageName().toString(); } catch (Throwable ignored) {}
        }
        // v37 fix: distinguish "only Qingzhou own windows" from "no readable root / unknown window".
        // Both are fail-closed in Rust; only the former is own_only, the latter root_unknown.
        if (root == null || isOverlayNode(root)) {
            boolean ownOnly = (root != null && isOverlayNode(root)) || onlyOwnWindowsPresent();
            out.put("package", "");
            out.put("activity", "");
            out.put("title", "");
            out.put("secure", true);
            out.put("own_only", ownOnly);
            out.put("root_unknown", !ownOnly);
            out.put("message", ownOnly
                    ? "当前仅检测到轻舟自身界面或画中画窗口，没有可读取的目标 App 界面；请先切换到要操作的应用"
                    : "当前窗口无法读取界面树：可能受 FLAG_SECURE 保护、处于系统安全界面、锁屏或当前没有活动窗口");
            out.put("nodes", new JSONArray());
            putPipInfo(out);
            return out;
        }
        JSONArray nodes = new JSONArray();
        ArrayDeque<AccessibilityNodeInfo> queue = new ArrayDeque<AccessibilityNodeInfo>();
        HashSet<Integer> seen = new HashSet<Integer>();
        queue.add(root);
        int visited = 0;
        int collected = 0;
        while (!queue.isEmpty() && visited < MAX_VISIT && collected < MAX_COLLECT) {
            AccessibilityNodeInfo node = queue.poll();
            if (node == null) continue;
            visited++;
            try {
                if (isOverlayNode(node)) continue;
                try {
                    CharSequence np = node.getPackageName();
                    if (np != null && getPackageName().equals(np.toString())) continue;
                } catch (Throwable ignored) {}
                String cls = str(node.getClassName());
                String viewId = "";
                try { viewId = node.getViewIdResourceName() == null ? "" : node.getViewIdResourceName(); } catch (Throwable ignored) {}
                // Never include any node from Qingzhou's own overlay subtree.
                if (viewId.contains(":id/qz_overlay") || viewId.contains(":id/qz_pip")) continue;
                boolean clickable = node.isClickable();
                boolean editable = node.isEditable();
                boolean scrollable = node.isScrollable();
                boolean checkable = node.isCheckable();
                boolean longClickable = node.isLongClickable();
                boolean password = looksSensitive(node, viewId);
                String text = password ? "" : str(node.getText());
                String desc = password ? "" : str(node.getContentDescription());
                String hint = password ? "" : str(node.getHintText());
                boolean visible = true;
                try { visible = node.isVisibleToUser(); } catch (Throwable ignored) {}
                Rect rect = new Rect();
                try { node.getBoundsInScreen(rect); } catch (Throwable ignored) {}
                boolean interesting = password || clickable || editable || scrollable || longClickable
                        || text.length() > 0 || desc.length() > 0 || hint.length() > 0;
                if (visible && interesting && rect.width() > 0 && rect.height() > 0) {
                    JSONObject o = new JSONObject();
                    String simple = cls;
                    int dot = simple.lastIndexOf('.');
                    if (dot >= 0) simple = simple.substring(dot + 1);
                    o.put("class", cls.length() > 120 ? cls.substring(0, 120) : cls);
                    o.put("role", simple);
                    o.put("text", text);
                    o.put("desc", desc);
                    o.put("hint", hint);
                    JSONArray b = new JSONArray();
                    b.put(rect.left); b.put(rect.top); b.put(rect.right); b.put(rect.bottom);
                    o.put("bounds", b);
                    o.put("clickable", clickable);
                    o.put("editable", editable);
                    o.put("scrollable", scrollable);
                    o.put("checked", node.isChecked());
                    o.put("enabled", node.isEnabled());
                    o.put("password", password);
                    o.put("view_id", viewId);
                    nodes.put(o);
                    collected++;
                }
                int n = node.getChildCount();
                for (int i = 0; i < n && i < 80; i++) {
                    AccessibilityNodeInfo child = null;
                    try { child = node.getChild(i); } catch (Throwable ignored) {}
                    if (child != null) {
                        if (collected >= MAX_COLLECT) break;
                        queue.add(child);
                    }
                }
            } catch (Throwable ignored) {}
        }
        boolean rootVisible = true;
        try { rootVisible = root.isVisibleToUser(); } catch (Throwable ignored) {}
        boolean noVisibleNodes = nodes.length() == 0;
        boolean secure = !rootVisible || noVisibleNodes;
        putPipInfo(out);
        out.put("package", pkg);
        out.put("activity", lastActivity == null ? "" : lastActivity);
        out.put("title", lastTitle == null ? "" : lastTitle);
        out.put("secure", secure);
        if (secure) {
            out.put("message", "当前窗口没有可读节点或界面不可见（可能受 FLAG_SECURE 保护、无活动窗口或系统限制）");
        }
        out.put("nodes", nodes);
        out.put("total_nodes", nodes.length());
        return out;
    }

    boolean tapAt(int x, int y, long durationMs) {
        if (Build.VERSION.SDK_INT < 24) return false;
        try {
            Path path = new Path();
            path.moveTo(Math.max(0, x), Math.max(0, y));
            GestureDescription.StrokeDescription stroke = new GestureDescription.StrokeDescription(path, 0, Math.max(20, durationMs));
            GestureDescription desc = new GestureDescription.Builder().addStroke(stroke).build();
            return dispatchGesture(desc, null, null);
        } catch (Throwable t) {
            return false;
        }
    }

    boolean swipe(int x1, int y1, int x2, int y2, long durationMs) {
        if (Build.VERSION.SDK_INT < 24) return false;
        try {
            Path path = new Path();
            path.moveTo(Math.max(0, x1), Math.max(0, y1));
            path.lineTo(Math.max(0, x2), Math.max(0, y2));
            GestureDescription.StrokeDescription stroke = new GestureDescription.StrokeDescription(path, 0, Math.max(50, durationMs));
            GestureDescription desc = new GestureDescription.Builder().addStroke(stroke).build();
            return dispatchGesture(desc, null, null);
        } catch (Throwable t) {
            return false;
        }
    }

    boolean performKey(String key) {
        try {
            if ("back".equals(key)) return performGlobalAction(GLOBAL_ACTION_BACK);
            if ("home".equals(key)) return performGlobalAction(GLOBAL_ACTION_HOME);
            if ("recents".equals(key)) return performGlobalAction(GLOBAL_ACTION_RECENTS);
            if ("notifications".equals(key)) return performGlobalAction(GLOBAL_ACTION_NOTIFICATIONS);
            return false;
        } catch (Throwable t) {
            return false;
        }
    }

    private static AccessibilityNodeInfo findEditableAt(AccessibilityNodeInfo root, int x, int y) {
        if (root == null) return null;
        ArrayDeque<AccessibilityNodeInfo> queue = new ArrayDeque<AccessibilityNodeInfo>();
        queue.add(root);
        AccessibilityNodeInfo best = null;
        long bestArea = Long.MAX_VALUE;
        int visited = 0;
        while (!queue.isEmpty() && visited < 1800) {
            AccessibilityNodeInfo node = queue.poll();
            if (node == null) continue;
            visited++;
            try {
                Rect r = new Rect();
                node.getBoundsInScreen(r);
                if (node.isEditable() && r.contains(x, y)) {
                    long area = (long) r.width() * (long) r.height();
                    if (area > 0 && area < bestArea) { best = node; bestArea = area; }
                }
                int n = node.getChildCount();
                for (int i = 0; i < n && i < 80; i++) {
                    try {
                        AccessibilityNodeInfo c = node.getChild(i);
                        if (c != null) queue.add(c);
                    } catch (Throwable ignored) {}
                }
            } catch (Throwable ignored) {}
        }
        return best;
    }

    boolean inputAt(int x, int y, String text, boolean clear) {
        try {
            AccessibilityNodeInfo root = pickTargetRoot();
            if (root == null || isOverlayNode(root)) return false;
            AccessibilityNodeInfo target = findEditableAt(root, x, y);
            if (target == null && root != null) {
                try { target = root.findFocus(AccessibilityNodeInfo.FOCUS_INPUT); } catch (Throwable ignored) {}
            }
            if (target == null || !target.isEditable()) return false;
            String existing = "";
            if (!clear && !target.isPassword()) {
                try { existing = str(target.getText()); } catch (Throwable ignored) {}
            }
            String newText = existing + text;
            Bundle args = new Bundle();
            args.putCharSequence(AccessibilityNodeInfo.ACTION_ARGUMENT_SET_TEXT_CHARSEQUENCE, newText);
            boolean ok = false;
            try { ok = target.performAction(AccessibilityNodeInfo.ACTION_SET_TEXT, args); } catch (Throwable ignored) {}
            if (!ok) {
                try { target.performAction(AccessibilityNodeInfo.ACTION_FOCUS); } catch (Throwable ignored) {}
                try { target.performAction(AccessibilityNodeInfo.ACTION_CLICK); } catch (Throwable ignored) {}
                try { ok = target.performAction(AccessibilityNodeInfo.ACTION_SET_TEXT, args); } catch (Throwable ignored) {}
            }
            return ok;
        } catch (Throwable t) {
            return false;
        }
    }

    interface ShotCallback { void onShot(Bitmap bitmap, String error); }

    void takeShotAsync(final ShotCallback cb) {
        if (Build.VERSION.SDK_INT < 30) {
            cb.onShot(null, "Android 11 以下不使用无障碍截图，请授权 MediaProjection");
            return;
        }
        try {
            takeScreenshot(Display.DEFAULT_DISPLAY, getMainExecutor(), new TakeScreenshotCallback() {
                @Override public void onSuccess(ScreenshotResult result) {
                    HardwareBuffer buffer = null;
                    try {
                        buffer = result.getHardwareBuffer();
                        Bitmap hw = Bitmap.wrapHardwareBuffer(buffer, result.getColorSpace());
                        Bitmap soft = hw == null ? null : hw.copy(Bitmap.Config.ARGB_8888, false);
                        if (soft == null) cb.onShot(null, "无障碍截图失败：无法读取屏幕位图");
                        else cb.onShot(soft, null);
                    } catch (Throwable t) {
                        cb.onShot(null, "无障碍截图失败：" + safeMsg(t));
                    } finally {
                        try { if (buffer != null) buffer.close(); } catch (Throwable ignored) {}
                    }
                }
                @Override public void onFailure(int errorCode) {
                    cb.onShot(null, "无障碍截图失败（错误码 " + errorCode + "）；可能受 FLAG_SECURE 保护，请授权 MediaProjection 后重试");
                }
            });
        } catch (Throwable t) {
            cb.onShot(null, "无障碍截图不可用：" + safeMsg(t));
        }
    }

    static String safeMsg(Throwable t) {
        String m = t == null ? null : t.getMessage();
        if (m == null || m.length() == 0) return t == null ? "未知错误" : t.getClass().getSimpleName();
        return m.length() > 160 ? m.substring(0, 160) : m;
    }
}
