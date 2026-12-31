package com.qingzhou.app;

import android.app.Activity;
import android.app.AlertDialog;
import android.content.Context;
import android.content.DialogInterface;
import android.content.Intent;
import android.content.res.Configuration;
import android.graphics.Color;
import android.net.Uri;
import android.os.Bundle;
import android.text.InputType;
import android.view.Gravity;
import android.view.KeyEvent;
import android.view.View;
import android.view.ViewGroup;
import android.view.inputmethod.EditorInfo;
import android.view.inputmethod.InputMethodManager;
import android.widget.Button;
import android.widget.EditText;
import android.widget.FrameLayout;
import android.widget.LinearLayout;
import android.widget.ProgressBar;
import android.widget.TextView;
import android.widget.Toast;

import org.json.JSONArray;
import org.json.JSONObject;

import java.net.InetAddress;
import java.util.Locale;

/**
 * v36 browser panel UI: editable address bar (https/domain/search), go/back/forward/
 * refresh/stop, progress/title, history list, clear data, close; WebView lives in
 * BrowserSession and survives background via BrowserForegroundService notification.
 * Security settings/validation stay in BrowserSession (no JS interface, https-only).
 */
public class BrowserActivity extends Activity {
    private EditText addressBar;
    private Button btnBack, btnForward, btnReload, btnGo, btnHistory, btnClear, btnClose;
    private ProgressBar progressBar;
    private TextView titleText, percentText;
    private FrameLayout webContainer;
    private BrowserSession session;

    static void launchFromMain(final Activity act) {
        if (act == null) return;
        try {
            Intent i = new Intent(act, BrowserActivity.class);
            i.addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP | Intent.FLAG_ACTIVITY_REORDER_TO_FRONT);
            act.startActivity(i);
        } catch (Throwable t) { Toast.makeText(act, "无法打开浏览面板", Toast.LENGTH_LONG).show(); }
    }

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        try { MainActivity.suppressPipForInternalNavigation(); } catch (Throwable ignored) {}
        buildUi();
    }

    private int dp(int v) { return Math.round(getResources().getDisplayMetrics().density * v); }

    private Button makeBtn(String label, View.OnClickListener l, int textColor, int bg) {
        Button b = new Button(this);
        b.setText(label);
        b.setAllCaps(false);
        b.setTextSize(12f);
        b.setTextColor(textColor);
        b.setBackgroundColor(bg);
        b.setMinHeight(dp(44));
        b.setMinWidth(dp(44));
        b.setMinimumHeight(dp(44));
        b.setMinimumWidth(dp(44));
        b.setPadding(dp(4), 0, dp(4), 0);
        b.setOnClickListener(l);
        return b;
    }

    private void buildUi() {
        boolean night = (getResources().getConfiguration().uiMode & Configuration.UI_MODE_NIGHT_MASK) == Configuration.UI_MODE_NIGHT_YES;
        int barBg = night ? 0xFF111A1F : 0xFFF6F7F9;
        int text = night ? 0xFFE8F7EF : 0xFF1F2937;
        int muted = night ? 0xFF9FB3BF : 0xFF4B5563;
        int inputBg = night ? 0xFF1C2A33 : 0xFFFFFFFF;
        int btnBg = night ? 0xFF1C2A33 : 0xFFE8EDF2;

        LinearLayout root = new LinearLayout(this);
        root.setOrientation(LinearLayout.VERTICAL);
        root.setBackgroundColor(barBg);
        LinearLayout bar = new LinearLayout(this);
        bar.setOrientation(LinearLayout.VERTICAL);
        bar.setBackgroundColor(barBg);
        bar.setPadding(dp(6), dp(6), dp(6), dp(4));

        LinearLayout row1 = new LinearLayout(this);
        row1.setOrientation(LinearLayout.HORIZONTAL);
        row1.setGravity(Gravity.CENTER_VERTICAL);
        btnBack = makeBtn("◀", new View.OnClickListener() { @Override public void onClick(View v) { backNav(); } }, text, btnBg);
        btnForward = makeBtn("▶", new View.OnClickListener() { @Override public void onClick(View v) { forwardNav(); } }, text, btnBg);
        btnReload = makeBtn("刷新", new View.OnClickListener() { @Override public void onClick(View v) { reloadOrStop(); } }, text, btnBg);
        addressBar = new EditText(this);
        addressBar.setSingleLine(true);
        addressBar.setTextSize(13f);
        addressBar.setTextColor(text);
        addressBar.setHintTextColor(muted);
        addressBar.setHint("输入 https 网址或搜索词");
        addressBar.setBackgroundColor(inputBg);
        addressBar.setPadding(dp(8), 0, dp(8), 0);
        addressBar.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_URI);
        addressBar.setImeOptions(EditorInfo.IME_ACTION_GO);
        addressBar.setSelectAllOnFocus(true);
        addressBar.setOnEditorActionListener(new TextView.OnEditorActionListener() {
            @Override public boolean onEditorAction(TextView v, int actionId, KeyEvent event) {
                if (actionId == EditorInfo.IME_ACTION_GO || actionId == EditorInfo.IME_ACTION_DONE || actionId == EditorInfo.IME_ACTION_SEND
                        || (event != null && event.getKeyCode() == KeyEvent.KEYCODE_ENTER && event.getAction() == KeyEvent.ACTION_DOWN)) {
                    navigateAddress();
                    return true;
                }
                return false;
            }
        });
        btnGo = makeBtn("前往", new View.OnClickListener() { @Override public void onClick(View v) { navigateAddress(); } }, text, btnBg);
        LinearLayout.LayoutParams addrLp = new LinearLayout.LayoutParams(0, dp(44), 1f);
        addrLp.setMargins(dp(2), 0, dp(2), 0);
        row1.addView(btnBack, new LinearLayout.LayoutParams(dp(44), dp(44)));
        row1.addView(btnForward, new LinearLayout.LayoutParams(dp(44), dp(44)));
        row1.addView(btnReload, new LinearLayout.LayoutParams(dp(48), dp(44)));
        row1.addView(addressBar, addrLp);
        row1.addView(btnGo, new LinearLayout.LayoutParams(dp(48), dp(44)));
        bar.addView(row1);

        LinearLayout row2 = new LinearLayout(this);
        row2.setOrientation(LinearLayout.HORIZONTAL);
        row2.setGravity(Gravity.CENTER_VERTICAL);
        row2.setPadding(0, dp(3), 0, 0);
        titleText = new TextView(this);
        titleText.setText("浏览面板");
        titleText.setTextSize(11.5f);
        titleText.setTextColor(muted);
        titleText.setSingleLine(true);
        titleText.setEllipsize(android.text.TextUtils.TruncateAt.END);
        progressBar = new ProgressBar(this, null, android.R.attr.progressBarStyleHorizontal);
        progressBar.setMax(100);
        progressBar.setProgress(0);
        progressBar.setVisibility(View.INVISIBLE);
        percentText = new TextView(this);
        percentText.setTextSize(10.5f);
        percentText.setTextColor(muted);
        percentText.setGravity(Gravity.CENTER);
        percentText.setSingleLine(true);
        btnHistory = makeBtn("历史", new View.OnClickListener() { @Override public void onClick(View v) { showHistory(); } }, text, btnBg);
        btnClear = makeBtn("清除", new View.OnClickListener() { @Override public void onClick(View v) { confirmClear(); } }, text, btnBg);
        btnClose = makeBtn("关闭", new View.OnClickListener() { @Override public void onClick(View v) { closeBrowser(); } }, text, btnBg);
        row2.addView(titleText, new LinearLayout.LayoutParams(0, dp(44), 1f));
        row2.addView(progressBar, new LinearLayout.LayoutParams(dp(48), dp(8)));
        row2.addView(percentText, new LinearLayout.LayoutParams(dp(34), dp(32)));
        row2.addView(btnHistory, new LinearLayout.LayoutParams(dp(48), dp(44)));
        row2.addView(btnClear, new LinearLayout.LayoutParams(dp(48), dp(44)));
        row2.addView(btnClose, new LinearLayout.LayoutParams(dp(48), dp(44)));
        bar.addView(row2);
        root.addView(bar, new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT));

        webContainer = new FrameLayout(this);
        root.addView(webContainer, new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, 0, 1f));
        setContentView(root);
    }

    @Override
    protected void onResume() {
        super.onResume();
        try { QzOverlay.onAppForeground(this); } catch (Throwable ignored) {}
        try {
            if (session == null) session = BrowserSession.ensure(this);
            else { BrowserSession cur = BrowserSession.get(); if (cur != null) session = cur; }
            if (session != null) {
                session.attach(this, webContainer);
                session.onUiResume(this);
                updateFromSession(session.currentTitle, session.currentUrl, session.loading, session.progress, session.lastLoadError, session.canGoBackUi(), session.canGoForwardUi());
            }
        } catch (Throwable t) {
            Toast.makeText(this, "无法打开浏览面板：" + QzAccessibilityService.safeMsg(t), Toast.LENGTH_LONG).show();
            finish();
        }
    }

    @Override
    protected void onPause() {
        if (session != null) session.onUiPause(this);
        try { QzOverlay.onAppBackground(this); } catch (Throwable ignored) {}
        super.onPause();
    }

    @Override
    protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        setIntent(intent);
        if (session != null) {
            session.attach(this, webContainer);
            session.onUiResume(this);
        }
    }

    @Override
    protected void onDestroy() {
        if (session != null) session.detach(this, webContainer);
        super.onDestroy();
    }

    @Override
    public void onBackPressed() {
        if (session != null && session.goBackFromUi()) return;
        finish();
    }

    void updateFromSession(String title, String url, boolean loading, int progress, String err, boolean canBack, boolean canForward) {
        try {
            if (addressBar != null && !addressBar.hasFocus()) {
                addressBar.setText(url == null || "about:blank".equals(url) ? "" : url);
            }
            if (titleText != null) {
                if (err != null && !err.isEmpty()) titleText.setText("提示：" + err);
                else if (title != null && !title.isEmpty()) titleText.setText(title);
                else if (url != null && !url.isEmpty() && !"about:blank".equals(url)) titleText.setText(Uri.parse(url).getHost());
                else titleText.setText("浏览面板");
            }
            if (progressBar != null) {
                progressBar.setProgress(Math.max(0, Math.min(100, progress)));
                progressBar.setVisibility(loading ? View.VISIBLE : View.INVISIBLE);
            }
            if (percentText != null) percentText.setText(loading ? (progress + "%") : (err != null && !err.isEmpty() ? "!" : ""));
            if (btnReload != null) btnReload.setText(loading ? "停止" : "刷新");
            if (btnBack != null) btnBack.setEnabled(canBack);
            if (btnForward != null) btnForward.setEnabled(canForward);
        } catch (Throwable ignored) {}
    }

    private void hideKeyboard() {
        try { ((InputMethodManager) getSystemService(Context.INPUT_METHOD_SERVICE)).hideSoftInputFromWindow(addressBar.getWindowToken(), 0); } catch (Throwable ignored) {}
    }

    private void navigateAddress() {
        if (session == null) return;
        try {
            String url = BrowserSession.normalizeAddressInput(addressBar.getText() == null ? "" : addressBar.getText().toString());
            addressBar.clearFocus();
            hideKeyboard();
            if (!session.loadFromUi(url)) return;
            Toast.makeText(this, "正在打开：" + Uri.parse(url).getHost(), Toast.LENGTH_SHORT).show();
        } catch (IllegalArgumentException e) {
            String msg = e.getMessage() == null ? "网址无效" : e.getMessage();
            if (titleText != null) titleText.setText("提示：" + msg);
            Toast.makeText(this, msg, Toast.LENGTH_LONG).show();
        } catch (Throwable t) {
            Toast.makeText(this, "打开失败：" + QzAccessibilityService.safeMsg(t), Toast.LENGTH_LONG).show();
        }
    }

    private void backNav() {
        if (session == null) return;
        if (!session.goBackFromUi()) Toast.makeText(this, "没有可后退的历史记录", Toast.LENGTH_SHORT).show();
    }

    private void forwardNav() {
        if (session == null) return;
        if (!session.goForwardFromUi()) Toast.makeText(this, "没有可前进的历史记录", Toast.LENGTH_SHORT).show();
    }

    private void reloadOrStop() {
        if (session == null) return;
        if (session.isLoading()) session.stopLoadingFromUi(); else session.reloadFromUi();
    }

    private void showHistory() {
        try {
            JSONArray arr = BrowserHistory.list(this);
            if (arr.length() == 0) { Toast.makeText(this, "暂无最近浏览记录", Toast.LENGTH_SHORT).show(); return; }
            final String[] urls = new String[arr.length()];
            String[] labels = new String[arr.length()];
            for (int i = 0; i < arr.length(); i++) {
                JSONObject o = arr.optJSONObject(i);
                String u = o == null ? "" : o.optString("url", "");
                String t = o == null ? "" : o.optString("title", "");
                urls[i] = u.length() > 200 ? u.substring(0, 200) : u;
                String host = "";
                try { host = Uri.parse(u).getHost(); } catch (Throwable ignored) {}
                labels[i] = (t.isEmpty() ? (host == null ? "" : host) : t) + "\n" + u;
            }
            new AlertDialog.Builder(this).setTitle("最近浏览（最多 20 条）").setItems(labels, new DialogInterface.OnClickListener() {
                @Override public void onClick(DialogInterface d, int which) {
                    if (session != null && urls[which] != null && !urls[which].isEmpty()) {
                        session.loadFromUi(urls[which]);
                    }
                }
            }).setNegativeButton("关闭", null).show();
        } catch (Throwable t) { Toast.makeText(this, "读取历史失败", Toast.LENGTH_SHORT).show(); }
    }

    private void confirmClear() {
        new AlertDialog.Builder(this).setTitle("清除浏览数据？")
                .setMessage("将清除浏览面板的 Cookie、缓存、历史、表单、站点存储以及最近浏览记录；之后需要重新登录网站。")
                .setNegativeButton("取消", null)
                .setPositiveButton("清除", new DialogInterface.OnClickListener() {
                    @Override public void onClick(DialogInterface d, int which) {
                        if (session != null) session.clearDataOnUi();
                        if (titleText != null) titleText.setText("浏览面板");
                    }
                }).show();
    }

    private void closeBrowser() {
        session = null;
        BrowserSession.destroyFromUi();
        finish();
    }

    static JSONObject bridgeRoute(Context ctx, String path, JSONObject body) {
        return BrowserSession.bridgeRoute(ctx, path, body);
    }

    // ---------------- URL safety (defense in depth; also used by QzDownload/BrowserSession) ----------------
    static boolean isAllowedTopLevel(Uri u) {
        if (u == null) return false;
        String scheme = u.getScheme() == null ? "" : u.getScheme().toLowerCase(Locale.ROOT);
        if (!"https".equals(scheme)) return false;
        String raw = u.toString();
        if (raw.length() > 2000 || raw.indexOf('\n') >= 0 || raw.indexOf('\r') >= 0) return false;
        if (u.getUserInfo() != null) return false;
        String host = u.getHost();
        if (host == null) return false;
        host = host.trim().toLowerCase(Locale.ROOT);
        while (host.endsWith(".")) host = host.substring(0, host.length() - 1);
        if (host.isEmpty()) return false;
        if ("localhost".equals(host) || host.endsWith(".localhost") || host.endsWith(".local") || host.endsWith(".internal")
                || host.endsWith(".home.arpa") || host.endsWith(".lan") || "metadata.google.internal".equals(host)
                || "metadata".equals(host) || "instance-data".equals(host)) return false;
        String bare = host;
        if (bare.startsWith("[") && bare.endsWith("]")) bare = bare.substring(1, bare.length() - 1);
        boolean literal = bare.indexOf(':') >= 0 || bare.matches("^[0-9.]+$");
        if (literal) {
            try {
                InetAddress addr = InetAddress.getByName(bare);
                if (isBlockedIp(addr.getAddress())) return false;
            } catch (Throwable t) { return false; }
        }
        return true;
    }

    private static boolean isBlockedIp(byte[] a) {
        if (a == null) return true;
        if (a.length == 4) return isBlockedV4(a, 0);
        if (a.length == 16) {
            boolean allZero = true;
            for (int i = 0; i < 16; i++) if (a[i] != 0) { allZero = false; break; }
            if (allZero) return true;
            boolean loopback = true;
            for (int i = 0; i < 15; i++) if (a[i] != 0) { loopback = false; break; }
            if (loopback && a[15] == 1) return true;
            int b0 = a[0] & 0xff;
            if (b0 == 0xff) return true;
            if (b0 == 0xfe && (a[1] & 0xc0) == 0x80) return true;
            if ((b0 & 0xfe) == 0xfc) return true;
            if (b0 == 0x20 && (a[1] & 0xff) == 0x01 && (a[2] & 0xff) == 0x0d && (a[3] & 0xff) == 0xb8) return true;
            if (b0 == 0x20 && (a[1] & 0xff) == 0x02) return true;
            boolean mapped = true;
            for (int i = 0; i < 10; i++) if (a[i] != 0) { mapped = false; break; }
            if (mapped && (a[10] & 0xff) == 0xff && (a[11] & 0xff) == 0xff) return isBlockedV4(a, 12);
            return false;
        }
        return true;
    }

    private static boolean isBlockedV4(byte[] a, int o) {
        int b0 = a[o] & 0xff, b1 = a[o + 1] & 0xff, b2 = a[o + 2] & 0xff, b3 = a[o + 3] & 0xff;
        if (b0 == 0 || b0 == 10 || b0 == 127) return true;
        if (b0 == 169 && b1 == 254) return true;
        if (b0 == 172 && b1 >= 16 && b1 <= 31) return true;
        if (b0 == 192 && b1 == 168) return true;
        if (b0 == 100 && b1 >= 64 && b1 <= 127) return true;
        if (b0 == 192 && b1 == 0 && b2 == 0) return true;
        if (b0 == 192 && b1 == 0 && b2 == 2) return true;
        if (b0 == 198 && (b1 == 18 || b1 == 19)) return true;
        if (b0 == 198 && b1 == 51 && b2 == 100) return true;
        if (b0 == 203 && b1 == 0 && b2 == 113) return true;
        if (b0 >= 224) return true;
        return false;
    }
}
