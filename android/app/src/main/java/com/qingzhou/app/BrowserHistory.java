package com.qingzhou.app;

import android.content.Context;
import android.content.SharedPreferences;
import android.net.Uri;

import org.json.JSONArray;
import org.json.JSONObject;

import java.util.ArrayList;
import java.util.List;
import java.util.Locale;

/**
 * v36: persistent recent-browser history (max 20 entries) in app-private
 * SharedPreferences. URLs are https-only; fragments are dropped and query
 * parameters with credential-like names are removed so tokens/keys never get
 * written. Never logged.
 */
public final class BrowserHistory {
    private static final String PREFS = "qz_browser_history";
    private static final String KEY = "entries";
    public static final int MAX_ENTRIES = 20;
    private BrowserHistory() {}

    private static SharedPreferences prefs(Context ctx) {
        return ctx.getApplicationContext().getSharedPreferences(PREFS, Context.MODE_PRIVATE);
    }

    private static boolean sensitiveParam(String name) {
        String n = name == null ? "" : name.toLowerCase(Locale.ROOT);
        return n.contains("token") || n.contains("key") || n.contains("pass") || n.contains("secret")
                || n.contains("auth") || n.contains("session") || n.contains("cookie") || n.contains("credential")
                || n.equals("code") || n.contains("sign");
    }

    /** Return a history-safe https URL (no fragment, no credential-like query params), or null. */
    public static String safeUrl(String raw) {
        try {
            String s = raw == null ? "" : raw.trim();
            if (s.length() == 0 || s.length() > 2000) return null;
            Uri u = Uri.parse(s);
            if (!"https".equalsIgnoreCase(u.getScheme()) || u.getHost() == null || u.getHost().isEmpty()) return null;
            StringBuilder sb = new StringBuilder();
            sb.append("https://").append(u.getHost());
            if (u.getPort() > 0) sb.append(":").append(u.getPort());
            String path = u.getEncodedPath();
            if (path != null && !path.isEmpty()) sb.append(path);
            String q = u.getEncodedQuery();
            if (q != null && !q.isEmpty()) {
                List<String> kept = new ArrayList<>();
                for (String part : q.split("&")) {
                    if (part.isEmpty()) continue;
                    int eq = part.indexOf('=');
                    String name = eq >= 0 ? part.substring(0, eq) : part;
                    String decoded;
                    try { decoded = Uri.decode(name); } catch (Throwable t) { decoded = name; }
                    if (!sensitiveParam(decoded)) kept.add(part);
                }
                if (!kept.isEmpty()) {
                    sb.append("?");
                    for (int i = 0; i < kept.size(); i++) {
                        if (i > 0) sb.append("&");
                        sb.append(kept.get(i));
                    }
                }
            }
            return sb.toString();
        } catch (Throwable t) { return null; }
    }

    public static void record(Context ctx, String rawUrl, String rawTitle) {
        String url = safeUrl(rawUrl);
        if (url == null) return;
        String title = rawTitle == null ? "" : rawTitle.trim();
        if (title.length() > 200) title = title.substring(0, 200);
        try {
            JSONArray arr = list(ctx);
            JSONArray next = new JSONArray();
            JSONObject item = new JSONObject();
            item.put("url", url);
            item.put("title", title);
            item.put("ts", System.currentTimeMillis());
            next.put(item);
            for (int i = 0; i < arr.length() && next.length() < MAX_ENTRIES; i++) {
                JSONObject o = arr.optJSONObject(i);
                if (o == null) continue;
                if (url.equals(o.optString("url", ""))) continue;
                next.put(o);
            }
            prefs(ctx).edit().putString(KEY, next.toString()).apply();
        } catch (Throwable ignored) {}
    }

    public static JSONArray list(Context ctx) {
        try {
            String s = prefs(ctx).getString(KEY, "[]");
            JSONArray arr = new JSONArray(s == null ? "[]" : s);
            JSONArray out = new JSONArray();
            for (int i = 0; i < arr.length() && out.length() < MAX_ENTRIES; i++) {
                JSONObject o = arr.optJSONObject(i);
                if (o == null) continue;
                String u = safeUrl(o.optString("url", ""));
                if (u == null) continue;
                JSONObject x = new JSONObject();
                x.put("url", u);
                String t = o.optString("title", "");
                if (t.length() > 200) t = t.substring(0, 200);
                x.put("title", t);
                x.put("ts", o.optLong("ts", 0));
                out.put(x);
            }
            return out;
        } catch (Throwable t) { return new JSONArray(); }
    }

    public static JSONObject last(Context ctx) {
        JSONArray arr = list(ctx);
        JSONObject o = arr.optJSONObject(0);
        return o == null ? null : o;
    }

    public static void clear(Context ctx) {
        try { prefs(ctx).edit().remove(KEY).apply(); } catch (Throwable ignored) {}
    }
}
