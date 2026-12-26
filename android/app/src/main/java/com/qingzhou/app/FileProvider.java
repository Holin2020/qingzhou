package com.qingzhou.app;

import android.content.ContentProvider;
import android.content.ContentValues;
import android.content.Context;
import android.database.Cursor;
import android.database.MatrixCursor;
import android.net.Uri;
import android.os.ParcelFileDescriptor;
import android.provider.OpenableColumns;

import java.io.File;
import java.io.FileNotFoundException;
import java.io.IOException;

/**
 * v21: minimal read-only FileProvider implementation (no AndroidX dependency in this Gradle-free build).
 * It exposes ONLY regular files directly inside the app private filesDir/updates/ directory through
 * time-limited content:// grants; never directories, arbitrary files, or write modes. The manifest
 * declares authorities "com.qingzhou.app.fileprovider" with grantUriPermissions=true and exported=false.
 */
public final class FileProvider extends ContentProvider {
    private static final String DIR = "updates";

    public static Uri getUriForFile(Context context, String authority, File file) {
        try {
            if (context == null || file == null || authority == null || authority.isEmpty()) throw new IllegalArgumentException("invalid content uri parameters");
            File base = new File(context.getFilesDir(), DIR).getCanonicalFile();
            File target = file.getCanonicalFile();
            if (!base.equals(target.getParentFile())) throw new IllegalArgumentException("file is outside updates directory");
            String name = target.getName();
            if (name.length() > 80 || !name.matches("[A-Za-z0-9][A-Za-z0-9._-]*") || name.contains("..")) throw new IllegalArgumentException("invalid file name");
            return new Uri.Builder().scheme("content").authority(authority).appendPath(DIR).appendPath(name).build();
        } catch (IOException e) { throw new IllegalArgumentException("invalid update file", e); }
    }

    private File resolve(Uri uri) throws FileNotFoundException {
        try {
            if (uri == null) throw new FileNotFoundException("missing uri");
            java.util.List<String> segs = uri.getPathSegments();
            if (segs == null || segs.size() != 2 || !DIR.equals(segs.get(0))) throw new FileNotFoundException("invalid path");
            String name = segs.get(1);
            if (name == null || name.length() < 1 || name.length() > 80 || !name.matches("[A-Za-z0-9][A-Za-z0-9._-]*") || name.contains("..")) throw new FileNotFoundException("invalid file name");
            Context ctx = getContext(); if (ctx == null) throw new FileNotFoundException("no context");
            File base = new File(ctx.getFilesDir(), DIR).getCanonicalFile();
            File target = new File(base, name).getCanonicalFile();
            if (!base.equals(target.getParentFile())) throw new FileNotFoundException("outside updates");
            if (!target.exists() || !target.isFile()) throw new FileNotFoundException("missing file");
            return target;
        } catch (FileNotFoundException e) { throw e; } catch (Exception e) { throw new FileNotFoundException("unreadable update file"); }
    }

    @Override public boolean onCreate() { return true; }

    @Override public ParcelFileDescriptor openFile(Uri uri, String mode) throws FileNotFoundException {
        if (mode != null && !"r".equals(mode)) throw new SecurityException("update provider is read-only");
        File f = resolve(uri);
        return ParcelFileDescriptor.open(f, ParcelFileDescriptor.MODE_READ_ONLY);
    }

    @Override public String getType(Uri uri) {
        try {
            File f = resolve(uri);
            String n = f.getName().toLowerCase(java.util.Locale.ROOT);
            if (n.endsWith(".apk")) return "application/vnd.android.package-archive";
            return "application/octet-stream";
        } catch (Exception e) { return null; }
    }

    @Override public Cursor query(Uri uri, String[] projection, String selection, String[] selectionArgs, String sortOrder) {
        try {
            File f = resolve(uri);
            MatrixCursor c = new MatrixCursor(new String[]{ OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE });
            c.addRow(new Object[]{ f.getName(), f.length() });
            return c;
        } catch (Exception e) { return null; }
    }

    @Override public Uri insert(Uri uri, ContentValues values) { throw new UnsupportedOperationException("read-only provider"); }
    @Override public int update(Uri uri, ContentValues values, String selection, String[] selectionArgs) { throw new UnsupportedOperationException("read-only provider"); }
    @Override public int delete(Uri uri, String selection, String[] selectionArgs) { throw new UnsupportedOperationException("read-only provider"); }
}
