package com.qingzhou.app;

import android.content.Context;
import android.content.pm.PackageInfo;
import android.content.pm.PackageManager;
import android.content.pm.Signature;
import android.content.pm.SigningInfo;
import android.os.Build;

import org.json.JSONObject;

import java.io.File;
import java.io.FileInputStream;
import java.io.IOException;
import java.security.MessageDigest;
import java.util.Locale;
import java.util.TreeSet;

/**
 * v21 update verification on Android. Runs in the app process, never in the Rust core and never with
 * a signing key. A downloaded APK is accepted only when: file name resolves inside filesDir/updates,
 * SHA-256 equals the checked update manifest, package name is com.qingzhou.app, versionCode matches the
 * manifest and is newer than the installed app, and its APK signing certificates exactly match the
 * currently installed app (PackageManager GET_SIGNING_CERTIFICATES on API 28+, GET_SIGNATURES on 26/27).
 */
final class UpdateNative {
    static final long MAX_UPDATE_APK_BYTES = 64L * 1024L * 1024L;
    static final String EXPECTED_PACKAGE = "com.qingzhou.app";
    private UpdateNative() {}

    static File safeUpdateFile(Context ctx, String fileName) throws IOException {
        if (fileName == null || fileName.length() < 1 || fileName.length() > 80
                || !fileName.matches("[A-Za-z0-9][A-Za-z0-9._-]*") || fileName.contains("..")) {
            throw new IOException("安装包文件名不安全");
        }
        File base = new File(ctx.getFilesDir(), "updates").getCanonicalFile();
        File target = new File(base, fileName).getCanonicalFile();
        if (!base.equals(target.getParentFile())) throw new IOException("安装包路径越界");
        if (!target.exists() || !target.isFile()) throw new IOException("找不到已下载的安装包，请重新下载");
        return target;
    }

    private static String hex(byte[] bytes) {
        StringBuilder sb = new StringBuilder(bytes.length * 2);
        for (byte b : bytes) sb.append(String.format(Locale.ROOT, "%02x", b & 0xff));
        return sb.toString();
    }

    private static String sha256File(File file) throws Exception {
        FileInputStream in = new FileInputStream(file);
        try {
            MessageDigest md = MessageDigest.getInstance("SHA-256");
            byte[] buf = new byte[65536];
            int n;
            while ((n = in.read(buf)) > 0) md.update(buf, 0, n);
            return hex(md.digest());
        } finally { in.close(); }
    }

    private static TreeSet<String> digestSignatures(Signature[] sigs) throws Exception {
        TreeSet<String> out = new TreeSet<>();
        if (sigs == null) return out;
        MessageDigest md = MessageDigest.getInstance("SHA-256");
        for (Signature s : sigs) {
            if (s == null) continue;
            out.add(hex(md.digest(s.toByteArray())));
        }
        return out;
    }

    private static long versionCodeOf(PackageInfo pi) {
        if (Build.VERSION.SDK_INT >= 28) return pi.getLongVersionCode();
        return (long) pi.versionCode;
    }

    /** Keeps all API 28+ signing-info references in a nested class loaded only when needed. */
    private static final class Api28 {
        static TreeSet<String> apkSigners(PackageInfo pi) throws Exception {
            SigningInfo info = pi.signingInfo;
            if (info == null) throw new Exception("无法读取签名信息");
            return digestSignatures(info.getApkContentsSigners());
        }
    }

    private static String errorText(Throwable t) {
        String m = t == null ? "" : t.getMessage();
        if (m == null || m.trim().isEmpty()) m = "安装包校验失败";
        m = m.replace('\n', ' ').replace('\r', ' ').trim();
        return m.length() > 240 ? m.substring(0, 240) : m;
    }

    /**
     * Re-verifies one downloaded APK from scratch. Never launches anything. On failure the invalid file is
     * deleted so a failed verification can never flow into installation.
     */
    static JSONObject verify(Context ctx, String fileName, long expectedVersionCode, long expectedSize, String expectedSha256) {
        JSONObject out = new JSONObject();
        try {
            String expectedSha = expectedSha256 == null ? "" : expectedSha256.trim().toLowerCase(Locale.ROOT);
            if (!expectedSha.matches("[0-9a-f]{64}")) throw new Exception("更新清单的 SHA-256 格式无效");
            if (expectedSize <= 0 || expectedSize > MAX_UPDATE_APK_BYTES) throw new Exception("更新清单的 APK 大小无效");
            if (expectedVersionCode <= 0) throw new Exception("更新清单的 versionCode 无效");
            File file = safeUpdateFile(ctx, fileName);
            long len = file.length();
            if (len <= 0 || len > MAX_UPDATE_APK_BYTES) throw new Exception("安装包大小超出允许范围");
            if (len != expectedSize) throw new Exception("安装包大小与更新清单不一致");
            String actualSha = sha256File(file);
            if (!actualSha.equals(expectedSha)) throw new Exception("SHA-256 校验失败");
            PackageManager pm = ctx.getPackageManager();
            if (!EXPECTED_PACKAGE.equals(ctx.getPackageName())) throw new Exception("当前应用包名异常，拒绝校验");
            int flags = Build.VERSION.SDK_INT >= 28 ? PackageManager.GET_SIGNING_CERTIFICATES : PackageManager.GET_SIGNATURES;
            PackageInfo current = pm.getPackageInfo(ctx.getPackageName(), flags);
            PackageInfo archive = pm.getPackageArchiveInfo(file.getAbsolutePath(), flags);
            if (archive == null) throw new Exception("无法解析安装包（文件不是有效 APK）");
            if (archive.applicationInfo != null) {
                archive.applicationInfo.sourceDir = file.getAbsolutePath();
                archive.applicationInfo.publicSourceDir = file.getAbsolutePath();
            }
            if (!EXPECTED_PACKAGE.equals(archive.packageName) || !ctx.getPackageName().equals(archive.packageName)) {
                throw new Exception("安装包包名不一致（需要 com.qingzhou.app）");
            }
            long currentCode = versionCodeOf(current);
            long newCode = versionCodeOf(archive);
            if (newCode != expectedVersionCode) throw new Exception("安装包 versionCode 与更新清单不一致");
            if (newCode <= currentCode) throw new Exception("安装包版本不高于当前已安装版本");
            TreeSet<String> currentSigners;
            TreeSet<String> archiveSigners;
            if (Build.VERSION.SDK_INT >= 28) {
                currentSigners = Api28.apkSigners(current);
                archiveSigners = Api28.apkSigners(archive);
            } else {
                currentSigners = digestSignatures(current.signatures);
                archiveSigners = digestSignatures(archive.signatures);
            }
            if (currentSigners.isEmpty() || archiveSigners.isEmpty()) throw new Exception("无法读取当前应用或安装包的签名证书");
            if (!currentSigners.equals(archiveSigners)) throw new Exception("安装包签名证书与当前应用不一致，已拒绝安装");
            out.put("ok", true);
            out.put("package", archive.packageName);
            out.put("version_code", newCode);
            out.put("version_name", archive.versionName == null ? "" : archive.versionName);
            out.put("sha256", actualSha);
            out.put("size", len);
            out.put("signer_sha256", currentSigners.first());
        } catch (Throwable t) {
            try { out.put("ok", false); out.put("error", errorText(t)); } catch (Throwable ignored) {}
            try {
                File bad = safeUpdateFile(ctx, fileName);
                if (bad.exists()) { bad.delete(); out.put("deleted", true); }
            } catch (Throwable ignored) {}
        }
        return out;
    }
}
